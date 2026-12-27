//! Password hashing with bcrypt, Argon2i, or Argon2id.
//!
//! Store a hash of each user's password, never the password itself. [`make`] hashes a password
//! with the configured [driver](crate::config::hashing::Hashing::driver) and cost settings,
//! [`check`] verifies a password against a stored hash, and [`needs_rehash`] says when to replace
//! a stored hash. Password hashing is slow on purpose, so `make` and `check` run on Tokio's
//! blocking pool, and the runtime's worker threads keep serving other requests.
//!
//! ```no_run
//! # async fn example() -> laravel::Result<()> {
//! let hash = laravel::hash::make("correct horse battery staple").await?;
//!
//! assert!(laravel::hash::check("correct horse battery staple", &hash).await);
//! assert!(!laravel::hash::check("wrong password", &hash).await);
//! # Ok(()) }
//! ```
//!
//! Bcrypt hashes use `$2y$`, Argon2i hashes use `$argon2i$`, and Argon2id hashes use `$argon2id$`.
//! `check` verifies `$2y$`, `$2a$`, `$2b$`, `$argon2i$`, and `$argon2id$` hashes regardless of the
//! configured driver. To learn more, check out the [hashing guide](https://github.com/laravel/rust-framework/blob/0.x/docs/hashing.md).

pub(crate) use laravel_core::hash::*;
#[doc(inline)]
pub use laravel_core::hash::{MAX_PASSWORD_BYTES, Password, PasswordHash, PasswordTooLong, check, make, needs_rehash};
