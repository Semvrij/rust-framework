//! Events for clients, approvals, and tokens.
//!
//! ```
//! # use laravel::auth::Authenticatable;
//! # use laravel::hash::PasswordHash;
//! # #[derive(Clone)] pub struct User { pub email: String }
//! # impl Authenticatable for User {
//! #     type Id = u64;
//! #     fn auth_id(&self) -> u64 { 1 }
//! #     fn auth_password(&self) -> Option<&PasswordHash> { None }
//! #     fn remember_token(&self) -> Option<&str> { None }
//! # }
//! use laravel::Application;
//! use laravel::event::Event;
//! use laravel::oauth::events::GrantCreated;
//!
//! Application::configure().with_events(|events, _| {
//!     events.listen(|event: Event<GrantCreated>| async move {
//!         if let Some(user) = event.grant.user::<User>().await? {
//!             tracing::info!(email = %user.email, app = %event.grant.client.name, "An app was connected");
//!         }
//!         laravel::Result::Ok(())
//!     });
//! });
//! ```

use super::client::Client;
use super::grant::Grant;
use crate::auth::Scopes;

/// Dispatched when a client is created or registers itself. A client with a metadata document
/// registers when a user first approves it.
#[derive(Debug, Clone)]
pub struct ClientRegistered {
    /// The new client.
    pub client: Client,
}

/// Dispatched when a user approves a client for a resource for the first time.
#[derive(Debug, Clone)]
pub struct GrantCreated {
    /// The new grant.
    pub grant: Grant,
}

/// Dispatched when a [`Grant`] is revoked with [`Grant::revoke`]. [`Client::revoke`] removes a client's
/// grants without it.
#[derive(Debug, Clone)]
pub struct GrantRevoked {
    /// The grant, which no longer exists.
    pub grant: Grant,
}

/// Dispatched when a client exchanges a code or refresh token for an access token.
#[derive(Debug, Clone)]
pub struct AccessTokenIssued {
    /// The grant that the token belongs to.
    pub grant: Grant,
    /// What the token may do.
    pub scopes: Scopes,
}
