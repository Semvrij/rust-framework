//! The application's OAuth server: its scopes, routes, and tokens.

use std::fmt;
use std::sync::{Arc, Once};

use futures_util::future::BoxFuture;
use url::Url;

use super::authorize::{self, Authorize};
use super::client::MAX_ID;
use super::config::OAuth as Settings;
use super::endpoints;
use super::token;
use crate::auth::{BearerTokens, IssuedToken, TokenResource};
use crate::config::app::{App, Environment};
use crate::context::{Context, Internals as _};
use crate::error::{Result, fail};
use crate::http::middleware::Throttle;
use crate::routing::table::{has_api, is_ungrouped};
use crate::routing::{Handler, RouteTable, Router};

/// The scopes that OpenID Connect defines, which this server may support later. Some clients ask for
/// them by default, so it ignores them until then.
const RESERVED: [&str; 6] = ["openid", "profile", "email", "address", "phone", "offline_access"];

type AddRoutes = Box<dyn FnOnce(&mut Router)>;

/// The OAuth server's scopes and consent page, from
/// [`Registrar::oauth`](crate::container::Registrar::oauth). The first call turns the server on, and
/// later calls, such as a package's, add to it.
///
/// ```no_run
/// use laravel::Application;
/// use laravel::oauth::Consent;
/// use laravel::view::{View, data, view};
///
/// async fn consent(consent: Consent) -> View {
///     view("oauth.consent", data! { consent })
/// }
///
/// Application::configure().with_services(|app| {
///     app.oauth()
///         .scope("orders:read", "View your orders")
///         .scope("orders:create", "Place orders for you")
///         .consent(consent);
/// });
/// ```
#[derive(Default)]
pub struct OAuthConfig {
    scopes: Vec<(String, String)>,
    consent: Option<AddRoutes>,
}

impl OAuthConfig {
    /// Offer a scope, with the description that users read when a client asks for it. Offering a
    /// scope again replaces its description.
    ///
    /// # Panics
    ///
    /// Panics when the name is `*`, belongs to OpenID Connect, such as `openid`, or has characters
    /// that OAuth doesn't allow in a scope, such as a space.
    #[track_caller]
    pub fn scope(&mut self, name: impl Into<String>, description: impl Into<String>) -> &mut Self {
        let (name, description) = (name.into(), description.into());
        assert!(
            !RESERVED.contains(&name.as_str()),
            "`{name}` is an OpenID Connect scope, so an application can't define it: choose another name"
        );
        assert!(
            name != "*"
                && !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_graphic() && !b"\"\\".contains(&byte)),
            "`{name}` isn't an OAuth scope: use visible ASCII characters without spaces, as in `orders:read`"
        );
        match self.scopes.iter_mut().find(|(existing, _)| *existing == name) {
            Some(scope) => scope.1 = description,
            None => self.scopes.push((name, description)),
        }
        self
    }

    /// Show this handler's page when a client asks a user for approval, instead of the built-in
    /// one. The handler takes a [`Consent`](super::Consent), and any other extractor.
    pub fn consent<H, T>(&mut self, handler: H) -> &mut Self
    where
        H: Handler<T>,
        T: 'static,
    {
        self.consent = Some(Box::new(move |route| {
            route
                .get(authorize::PATH, handler)
                .middleware(authorize::throttle())
                .middleware(Authorize);
        }));
        self
    }

    /// The server, and the routes of its `web` pages.
    #[doc(hidden)]
    pub fn __build(
        self,
        settings: Settings,
        app: &App,
        api_prefix: &str,
    ) -> (Installed, impl FnOnce(&mut Router) + use<>) {
        let server = Server {
            issuer: app.url.trim_end_matches('/').to_owned(),
            production: app.env == Environment::Production,
            api_prefix: format!("/{}", api_prefix.trim_matches('/')),
            scopes: self.scopes,
            has_consent_page: self.consent.is_some() || cfg!(feature = "minijinja"),
            settings,
            origin_warning: Once::new(),
        };
        let consent = self.consent;
        let pages = move |route: &mut Router| {
            match consent {
                Some(consent) => consent(route),
                #[cfg(feature = "minijinja")]
                None => {
                    route
                        .get(authorize::PATH, authorize::page)
                        .middleware(authorize::throttle())
                        .middleware(Authorize);
                }
                #[cfg(not(feature = "minijinja"))]
                None => {}
            }
            route
                .post(authorize::APPROVE, authorize::approve)
                .middleware(authorize::throttle());
            route
                .post(authorize::DENY, authorize::deny)
                .middleware(authorize::throttle());
        };

        (Installed(Arc::new(server)), pages)
    }
}

impl fmt::Debug for OAuthConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthConfig")
            .field("scopes", &self.scopes)
            .finish_non_exhaustive()
    }
}

/// The routes that clients call, which use no session.
#[doc(hidden)]
pub fn __routes(route: &mut Router) {
    route.middleware(endpoints::AllowAnyOrigin).group(|route| {
        route.on(&endpoints::GET, endpoints::SERVER_METADATA, endpoints::server_metadata);
        route.on(
            &endpoints::GET,
            endpoints::RESOURCE_METADATA,
            endpoints::resource_metadata,
        );
        route.on(
            &endpoints::GET,
            endpoints::RESOURCE_METADATA_PREFIX,
            endpoints::resource_metadata,
        );
        // Hosted clients, such as Claude, call these for all their users from a few addresses...
        route
            .on(&endpoints::POST, "/oauth/token", endpoints::token)
            .middleware(Throttle::per_minute(600).bucket("oauth:token"));
        route
            .on(&endpoints::POST, "/oauth/revoke", endpoints::revoke)
            .middleware(Throttle::per_minute(600).bucket("oauth:revoke"));
        route
            .on(&endpoints::POST, "/oauth/register", endpoints::register)
            .middleware(Throttle::per_minute(60).bucket("oauth:register"));
    });
}

/// The server, as the application keeps it.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct Installed(Arc<Server>);

impl Installed {
    #[must_use]
    pub fn __tokens(&self) -> Arc<dyn BearerTokens> {
        Arc::clone(&self.0) as _
    }

    /// The problems that keep users from logging in, which stop the application from serving.
    #[must_use]
    pub fn __problems(&self, has_login_page: bool) -> Vec<String> {
        let server = &self.0;
        let mut problems = Vec::new();
        if !has_login_page {
            problems.push(
                "OAuth sends guests to the login page, but there isn't one: mark its handler \
                 `#[laravel::auth::page(login)]`"
                    .to_owned(),
            );
        }
        if !server.has_consent_page {
            problems.push(
                "OAuth needs a page where users approve apps: add one with `app.oauth().consent(..)`, or turn on \
                 the `minijinja` feature for the built-in page"
                    .to_owned(),
            );
        }
        if Url::parse(&server.issuer).is_ok_and(|url| url.path() != "/") {
            problems.push(format!(
                "OAuth clients look for the server at the root of its domain, but `APP_URL` is `{}`: remove the path",
                server.issuer
            ));
        }
        if server.production && !server.issuer.starts_with("https://") {
            problems.push(format!(
                "OAuth clients only log in over https in production, but `APP_URL` is `{}`",
                server.issuer
            ));
        }

        problems
    }
}

#[derive(Debug)]
pub(super) struct Server {
    /// `APP_URL`. Clients compare the issuer with the URL they started from, so it can't depend on
    /// the request's host.
    pub(super) issuer: String,
    production: bool,
    api_prefix: String,
    pub(super) scopes: Vec<(String, String)>,
    has_consent_page: bool,
    pub(super) settings: Settings,
    origin_warning: Once,
}

impl Server {
    pub(super) fn current() -> Result<Arc<Self>> {
        Context::current()
            .and_then(|context| {
                context
                    .try_part::<Installed>()
                    .map(|installed| Arc::clone(&installed.0))
            })
            .ok_or_else(|| fail("OAuth is off: call `app.oauth()` in `with_services`"))
    }

    pub(super) fn url(&self, path: &str) -> String {
        format!("{}{path}", self.issuer)
    }

    pub(super) fn path_of<'a>(&'a self, resource: &'a TokenResource) -> &'a str {
        match resource {
            TokenResource::Api => &self.api_prefix,
            TokenResource::Route(path) => path,
        }
    }

    /// The resource at this path: the API, or a route in no group.
    pub(super) fn resource_at(&self, path: &str) -> Option<TokenResource> {
        if path == self.api_prefix && Self::has_api() {
            return Some(TokenResource::Api);
        }
        if path.len() > MAX_ID {
            return None;
        }

        Context::with_current(|context| is_ungrouped(context.part::<RouteTable>(), path))
            .unwrap_or_default()
            .then(|| TokenResource::Route(path.to_owned()))
    }

    pub(super) fn has_api() -> bool {
        Context::with_current(|context| has_api(context.part::<RouteTable>())).unwrap_or_default()
    }

    /// The resource that a client names by its URL.
    pub(super) fn resource(&self, url: &str) -> Option<TokenResource> {
        let (url, issuer) = (Url::parse(url).ok()?, Url::parse(&self.issuer).ok()?);
        if url.origin() != issuer.origin() || url.query().is_some() || url.fragment().is_some() {
            return None;
        }
        let path = url.path().strip_prefix(issuer.path().trim_end_matches('/'))?;

        self.resource_at(match path.trim_end_matches('/') {
            "" => "/",
            path => path,
        })
    }

    pub(super) fn offers(&self, scope: &str) -> bool {
        self.scopes.iter().any(|(name, _)| name == scope)
    }

    /// The scopes that a client asks for, or the first one that this server doesn't offer.
    pub(super) fn requested(&self, scopes: &str) -> std::result::Result<Vec<String>, String> {
        let mut requested: Vec<String> = Vec::new();
        for scope in scopes
            .split(' ')
            .filter(|scope| !scope.is_empty() && !RESERVED.contains(scope))
        {
            if !self.offers(scope) {
                return Err(scope.to_owned());
            }
            if !requested.iter().any(|existing| existing == scope) {
                requested.push(scope.to_owned());
            }
        }

        Ok(requested)
    }

    /// Clients refuse to log in when the issuer isn't on the origin they called, which is hard to
    /// tell from their error messages. Logs it once, since anyone can call these URLs on another host.
    pub(super) fn warn_about_origin(&self) {
        let origin = crate::url::to("/");
        if !self.issuer.starts_with(&origin) {
            self.origin_warning.call_once(|| {
                tracing::warn!(
                    "OAuth's issuer is APP_URL ({}), but this request came to {origin}. Set APP_URL, or clients can't log in.",
                    self.issuer
                );
            });
        }
    }
}

impl BearerTokens for Server {
    fn authenticate<'a>(
        &'a self,
        token: &'a str,
        resource: &'a TokenResource,
    ) -> BoxFuture<'a, Result<Option<IssuedToken>>> {
        Box::pin(token::authenticate(token, resource))
    }

    /// The API's challenge names no metadata. Its resource is the prefix, and a client must reject
    /// metadata whose resource isn't the URL that it called (RFC 9728 §3.3).
    fn challenge(&self, resource: &TokenResource, scopes: &[String]) -> Option<String> {
        for scope in scopes.iter().filter(|scope| !self.offers(scope)) {
            tracing::warn!("a route needs the scope `{scope}`, which `app.oauth()` doesn't offer to clients");
        }
        let TokenResource::Route(path) = resource else {
            return None;
        };
        // The metadata of a route with a domain would have to be on that domain...
        if !path.starts_with('/') {
            return None;
        }
        let path = if path == "/" { "" } else { path };
        let metadata = self.url(&format!("{}{path}", endpoints::RESOURCE_METADATA_PREFIX));

        Some(format!(
            r#"resource_metadata="{}""#,
            metadata.replace('\\', "%5C").replace('"', "%22")
        ))
    }
}
