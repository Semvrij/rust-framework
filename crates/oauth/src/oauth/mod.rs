//! The items behind `laravel::oauth`. The `laravel-rust` package re-exports them and documents the module.

mod authorize;
mod client;
mod commands;
pub mod config;
mod document;
mod endpoints;
pub mod events;
mod fake;
mod grant;
mod server;
mod token;

pub use self::authorize::{Consent, ConsentClient, ConsentScope};
pub use self::client::{Client, NewClient, PendingClient, PendingUpdate, Registration};
pub use self::commands::__register_commands;
pub use self::fake::{Fakes, OAuthFake, fake};
pub use self::grant::Grant;
pub use self::server::{__routes, Installed, OAuthConfig};
pub use self::token::{AccessToken, IssuedTokens, PendingToken, token};
use crate::container::Services;
use crate::context::{Context, Internals as _};
use crate::error::{Result, fail};
use crate::time::Timestamp;

fn services() -> Result<Services> {
    Context::current()
        .map(|context| context.services().clone())
        .ok_or_else(|| fail("OAuth needs an application"))
}

/// The current time as the database stores it, so a new record equals the one read back.
fn stored_now() -> Result<Timestamp> {
    let precision = crate::db::default_connection()?.configuration().time_precision;

    Ok(crate::db::truncate_timestamp(crate::now().timestamp(), precision))
}
