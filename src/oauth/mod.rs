//! An OAuth 2.1 server, so that other apps, such as Claude or a partner's service, can act for your
//! users with their approval.
//!
//! Enable the `oauth` feature, with a database driver feature, in `Cargo.toml`:
//!
//! ```toml
//! laravel-rust = { version = "0.5", features = ["oauth", "database-sqlite"] }
//! ```
//!
//! Create the tables with [`tables!`], and turn the server on in `src/app.rs` with the scopes that
//! apps can ask for:
//!
//! ```no_run
//! use laravel::Application;
//!
//! Application::configure().with_services(|app| {
//!     app.oauth()
//!         .scope("orders:read", "View your orders")
//!         .scope("orders:create", "Place orders for you");
//! });
//! ```
//!
//! [`Authenticate`](crate::auth::Authenticate) and [`RequireScopes`](crate::auth::RequireScopes)
//! then accept OAuth access tokens wherever they accept
//! [personal access tokens](crate::auth::PersonalAccessToken): on `api` routes, and on routes in no
//! group, such as MCP servers.
//!
//! The [OAuth guide](https://github.com/laravel/rust-framework/blob/0.x/docs/oauth.md) covers
//! clients, the approval page, connected apps, and testing.

mod testing;

use laravel_oauth::oauth::{__register_commands, __routes, Fakes, Installed};
#[doc(inline)]
pub use laravel_oauth::oauth::{
    AccessToken, Client, Consent, ConsentClient, ConsentScope, Grant, IssuedTokens, NewClient, OAuthConfig, OAuthFake,
    PendingClient, PendingToken, PendingUpdate, Registration, events, fake, token,
};
/// Define a migration's `migrate` function to create the `oauth_clients`, `oauth_grants`, and
/// `oauth_tokens` tables.
///
/// Put the macro alone in a migration file:
///
/// ```
/// // database/migrations/0001_01_01_000005_create_oauth_tables.rs
/// laravel::oauth::tables!();
/// ```
pub use laravel_rust_database_macros::oauth_tables as tables;

pub use self::testing::{AuthorizingClient, PendingAuthorization, authorize};
use crate::auth::AuthConfigInternals as _;
use crate::config::oauth::OAuth;
use crate::container::Registrar;
use crate::foundation::ServiceProvider;

pub(crate) struct OAuthServiceProvider;

impl ServiceProvider for OAuthServiceProvider {
    fn config(&self, config: &mut crate::config::Config, env: &crate::config::Env) {
        config.set(OAuth::from_env(env));
    }

    fn register(&self, app: &mut Registrar) {
        app.part(Fakes::default());
        __register_commands(app.commands());
    }
}

/// Adds the server's routes and tokens, when the application turned it on.
pub(crate) fn install(registrar: &mut Registrar) -> Option<Installed> {
    let oauth = registrar.oauth.take()?;
    let settings = registrar.config().section::<OAuth>().clone();
    let app = registrar.config().app.clone();
    let (server, pages) = oauth.__build(settings, &app, laravel_http::routing::api_prefix_of(&registrar.routing));
    registrar.auth.accept_tokens_from(server.__tokens());
    registrar.routing.web(pages).routes(__routes);

    Some(server)
}
