//! Argon2i and Argon2id hashing and PHC verification.

use std::ops::RangeInclusive;

use argon2::password_hash::phc::PasswordHash as PhcHash;
use argon2::{Algorithm, Argon2, Params, PasswordHasher, PasswordVerifier, Version};

use crate::config::hashing::{Argon, Driver};

/// The Argon2 memory cost in kibibytes accepted for hashing and verification (up to 512 MiB).
const ARGON_MEMORY: RangeInclusive<u32> = 8..=524_288;

/// The Argon2 iteration count accepted for hashing and verification.
const ARGON_TIME: RangeInclusive<u32> = 1..=100;

/// The Argon2 parallelism factor accepted for hashing and verification.
const ARGON_THREADS: RangeInclusive<u32> = 1..=255;

/// The Argon2 memory cost in kibibytes, if it falls within the accepted range.
///
/// # Errors
///
/// Fails with a message that gives the accepted range.
pub fn valid_argon_memory(memory: u32) -> Result<u32, String> {
    if ARGON_MEMORY.contains(&memory) {
        Ok(memory)
    } else {
        Err(format!(
            "argon memory must be between {} and {} KiB, not {memory}",
            ARGON_MEMORY.start(),
            ARGON_MEMORY.end()
        ))
    }
}

/// The Argon2 iteration count, if it falls within the accepted range.
///
/// # Errors
///
/// Fails with a message that gives the accepted range.
pub fn valid_argon_time(time: u32) -> Result<u32, String> {
    if ARGON_TIME.contains(&time) {
        Ok(time)
    } else {
        Err(format!(
            "argon time must be between {} and {}, not {time}",
            ARGON_TIME.start(),
            ARGON_TIME.end()
        ))
    }
}

/// The Argon2 parallelism factor, if it falls within the accepted range.
///
/// # Errors
///
/// Fails with a message that gives the accepted range.
pub fn valid_argon_threads(threads: u32) -> Result<u32, String> {
    if ARGON_THREADS.contains(&threads) {
        Ok(threads)
    } else {
        Err(format!(
            "argon threads must be between {} and {}, not {threads}",
            ARGON_THREADS.start(),
            ARGON_THREADS.end()
        ))
    }
}

/// Validates a full set of Argon2 cost parameters.
///
/// # Errors
///
/// Fails with a message describing the invalid parameter or the memory-to-threads constraint.
pub fn valid_argon(argon: &Argon) -> Result<(), String> {
    valid_argon_threads(argon.threads)?;
    valid_argon_time(argon.time)?;
    valid_argon_memory(argon.memory)?;

    if argon.memory < argon.threads.saturating_mul(8) {
        return Err(format!(
            "argon memory ({} KiB) must be at least 8 times threads ({})",
            argon.memory, argon.threads
        ));
    }

    Ok(())
}

pub(super) fn hash_password(driver: Driver, password: &[u8], argon: &Argon) -> Result<String, String> {
    valid_argon(argon)?;

    let algorithm = match driver {
        Driver::Argon => Algorithm::Argon2i,
        Driver::Argon2id => Algorithm::Argon2id,
        Driver::Bcrypt => return Err("bcrypt is not an Argon2 driver".to_owned()),
    };
    let params = Params::new(argon.memory, argon.time, argon.threads, None)
        .map_err(|error| format!("invalid argon2 parameters: {error}"))?;
    let hasher = Argon2::new(algorithm, Version::V0x13, params);

    hasher
        .hash_password(password)
        .map(|hash| hash.to_string())
        .map_err(|error| format!("argon2 hashing failed: {error}"))
}

pub(super) fn is_argon_prefix(hash: &str) -> bool {
    hash.starts_with("$argon2id$") || hash.starts_with("$argon2i$")
}

pub(super) fn parse(hash: &str) -> Option<(Driver, Argon, PhcHash)> {
    if !is_argon_prefix(hash) {
        return None;
    }

    let parsed = PhcHash::new(hash).ok()?;
    let driver = match parsed.algorithm.as_str() {
        "argon2i" => Driver::Argon,
        "argon2id" => Driver::Argon2id,
        _ => return None,
    };

    if parsed.version != Some(u32::from(Version::V0x13)) {
        return None;
    }

    // Reject missing salt or output before parsing parameters or allocating memory...
    let salt = parsed.salt.as_ref()?;
    let output = parsed.hash.as_ref()?;
    if !(8..=64).contains(&salt.len()) || !(4..=128).contains(&output.len()) {
        return None;
    }

    let params = Params::try_from(&parsed).ok()?;
    if !params.keyid().is_empty() || !params.data().is_empty() {
        return None;
    }

    let argon = Argon {
        memory: params.m_cost(),
        threads: params.p_cost(),
        time: params.t_cost(),
    };
    valid_argon(&argon).ok()?;

    Some((driver, argon, parsed))
}

pub(super) fn verify(password: &[u8], hash: &str) -> bool {
    let Some((_, _, parsed)) = parse(hash) else {
        return false;
    };

    Argon2::default().verify_password(password, &parsed).is_ok()
}
