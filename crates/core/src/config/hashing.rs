//! The `hashing` configuration section.

use std::str::FromStr;

use super::{Env, Section, UnknownValue};

/// The password hashing algorithm and cost settings.
///
/// [`Hashing::from_env`] reads the section from the environment:
///
/// ```
/// use laravel::config::Env;
/// use laravel::config::hashing::{Driver, Hashing};
///
/// let hashing = Hashing::from_env(&Env::from_iter([
///     ("HASH_DRIVER", "argon2id"),
///     ("ARGON_MEMORY", "32768"),
/// ]));
///
/// assert_eq!(hashing.driver, Driver::Argon2id);
/// assert_eq!(hashing.argon.memory, 32768);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Section)]
pub struct Hashing {
    /// The hashing driver, read from `HASH_DRIVER`: `bcrypt`, `argon`, or `argon2id`.
    #[env("HASH_DRIVER", default = Driver::Bcrypt)]
    pub driver: Driver,
    /// The bcrypt cost settings.
    #[env(with = bcrypt_from_env)]
    pub bcrypt: Bcrypt,
    /// The Argon2i and Argon2id cost settings.
    #[env(with = argon_from_env)]
    pub argon: Argon,
}

/// Which algorithm [`laravel::hash::make`](crate::hash::make) uses to hash passwords.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Driver {
    /// Hashes passwords with bcrypt (`$2y$`).
    #[default]
    Bcrypt,
    /// Hashes passwords with Argon2i (`$argon2i$`).
    Argon,
    /// Hashes passwords with Argon2id (`$argon2id$`).
    Argon2id,
}

impl FromStr for Driver {
    type Err = UnknownValue;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.to_ascii_lowercase().as_str() {
            "bcrypt" => Ok(Self::Bcrypt),
            "argon" => Ok(Self::Argon),
            "argon2id" => Ok(Self::Argon2id),
            _ => Err(UnknownValue::new(value, "bcrypt, argon, or argon2id")),
        }
    }
}

/// The bcrypt cost settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bcrypt {
    /// The bcrypt cost, read from `BCRYPT_ROUNDS`. Each extra round doubles the time a hash
    /// takes. The rounds must be between 4 and 31. A value outside that range stops the
    /// application from starting, whether it comes from `BCRYPT_ROUNDS` or from code.
    pub rounds: u32,
}

impl Default for Bcrypt {
    fn default() -> Self {
        Self { rounds: 12 }
    }
}

/// The Argon2 cost settings shared by the `argon` and `argon2id` drivers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Argon {
    /// The memory cost in kibibytes, read from `ARGON_MEMORY`. It must be between `8` and
    /// `524288` (512 MiB), and at least 8 times [`threads`](Self::threads).
    pub memory: u32,
    /// The parallelism factor, read from `ARGON_THREADS`, between `1` and `255`.
    pub threads: u32,
    /// The iteration count, read from `ARGON_TIME`, between `1` and `100`.
    pub time: u32,
}

impl Default for Argon {
    fn default() -> Self {
        Self {
            memory: 65_536,
            threads: 1,
            time: 4,
        }
    }
}

fn bcrypt_from_env(env: &Env) -> Option<Bcrypt> {
    env.get::<Rounds>("BCRYPT_ROUNDS")
        .map(|rounds| Bcrypt { rounds: rounds.0 })
}

fn argon_from_env(env: &Env) -> Option<Argon> {
    let memory = env.get::<ArgonMemory>("ARGON_MEMORY").map(|memory| memory.0);
    let threads = env.get::<ArgonThreads>("ARGON_THREADS").map(|threads| threads.0);
    let time = env.get::<ArgonTime>("ARGON_TIME").map(|time| time.0);

    if memory.is_none() && threads.is_none() && time.is_none() {
        return None;
    }

    let defaults = Argon::default();
    let mut memory = memory.unwrap_or(defaults.memory);
    let mut threads = threads.unwrap_or(defaults.threads);
    let time = time.unwrap_or(defaults.time);

    if memory < threads.saturating_mul(8) {
        env.record(
            "ARGON_MEMORY",
            format!("`ARGON_MEMORY` is set to `{memory}`, which must be at least 8 times `ARGON_THREADS` ({threads})"),
        );
        memory = defaults.memory;
        threads = defaults.threads;
    }

    Some(Argon { memory, threads, time })
}

struct Rounds(u32);

impl FromStr for Rounds {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let rounds: u32 = value.parse().map_err(|error| format!("{error}"))?;

        crate::hash::valid_rounds(rounds).map(Self)
    }
}

struct ArgonMemory(u32);

impl FromStr for ArgonMemory {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let memory: u32 = value.parse().map_err(|error| format!("{error}"))?;

        crate::hash::valid_argon_memory(memory).map(Self)
    }
}

struct ArgonThreads(u32);

impl FromStr for ArgonThreads {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let threads: u32 = value.parse().map_err(|error| format!("{error}"))?;

        crate::hash::valid_argon_threads(threads).map(Self)
    }
}

struct ArgonTime(u32);

impl FromStr for ArgonTime {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let time: u32 = value.parse().map_err(|error| format!("{error}"))?;

        crate::hash::valid_argon_time(time).map(Self)
    }
}
