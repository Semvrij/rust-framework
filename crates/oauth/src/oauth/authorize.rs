//! The page where a user approves a client, and what happens around it.

use axum::extract::FromRequestParts;
use http::request::Parts;
use http::{HeaderValue, header};
use serde::Serialize;
use url::{Url, form_urlencoded};

use super::client::{self, Client, Registration};
use super::events::{ClientRegistered, GrantCreated};
use super::grant::Record;
use super::server::Server;
use super::token::{self, Challenge, Refusal};
use crate::auth::{TokenResource, session_user_id, unauthenticated};
use crate::db;
use crate::error::{Error, Result, abort_with, fail};
use crate::event::emit;
use crate::http::middleware::Throttle;
use crate::http::{Middleware, Next, Redirect, Request, Response};
use crate::lang;

pub(super) const PATH: &str = "/oauth/authorize";
pub(super) const APPROVE: &str = "/oauth/authorize/approve";
pub(super) const DENY: &str = "/oauth/authorize/deny";

/// What a client asks a user to approve, for the page that
/// [`OAuthConfig::consent`](super::OAuthConfig::consent) registers.
///
/// It serializes to everything the page has to show. The page posts a form to `approve_url` or
/// `deny_url`, with the CSRF token as in any other form:
///
/// ```no_run
/// use laravel::oauth::Consent;
/// use laravel::view::{View, data, view};
///
/// async fn consent(consent: Consent) -> View {
///     view("oauth.consent", data! { consent })
/// }
/// ```
///
/// ```html
/// <h1>{{ consent.client.name }} wants to use your account</h1>
/// {% for warning in consent.warnings %}<p>{{ warning }}</p>{% endfor %}
/// {% for scope in consent.scopes %}<li>{{ scope.description }}</li>{% endfor %}
/// <p>You will return to {{ consent.client.redirect_host }}</p>
///
/// <form method="POST" action="{{ consent.approve_url }}">{{ csrf_field() }} <button>Approve</button></form>
/// <form method="POST" action="{{ consent.deny_url }}">{{ csrf_field() }} <button>Deny</button></form>
/// ```
#[derive(Debug, Clone, Serialize)]
pub struct Consent {
    /// The app that asks.
    pub client: ConsentClient,
    /// What the app wants to do. It's empty when the app asked for nothing.
    pub scopes: Vec<ConsentScope>,
    /// What the app wants to use, such as `/api` or `/mcp/orders`.
    pub resource: String,
    /// What the user should know before they approve the app, in the current language. Always show
    /// these.
    pub warnings: Vec<String>,
    /// Where the page posts to approve the app.
    pub approve_url: String,
    /// Where the page posts to refuse the app.
    pub deny_url: String,
}

/// The app on a [`Consent`] page.
#[derive(Debug, Clone, Serialize)]
pub struct ConsentClient {
    /// The `client_id`.
    pub id: String,
    /// The name that the app gave itself. Only the name of an
    /// [`App`](Registration::App) client is one that you chose.
    pub name: String,
    /// The app's logo, when it gave an `https` URL.
    pub logo_uri: Option<String>,
    /// How the app became a client.
    pub registration: Registration,
    /// Where the user goes after the page, such as `claude.ai`, or `acme://` for an app that opens
    /// from a link. The app can't fake it, so show it.
    pub redirect_host: String,
}

/// A scope on a [`Consent`] page.
#[derive(Debug, Clone, Serialize)]
pub struct ConsentScope {
    /// The scope, such as `orders:read`.
    pub name: String,
    /// The description from [`OAuthConfig::scope`](super::OAuthConfig::scope), in the current
    /// language.
    pub description: String,
}

impl<S: Send + Sync> FromRequestParts<S> for Consent {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self> {
        parts
            .extensions
            .get::<Self>()
            .cloned()
            .ok_or_else(|| fail("`Consent` works only in the handler that `app.oauth().consent(..)` registers"))
    }
}

#[cfg(feature = "minijinja")]
pub(super) async fn page(consent: Consent) -> crate::view::View {
    let mut data = crate::view::ViewData::new();
    data.insert("consent", &consent);

    crate::view::view("laravel::oauth.consent", data)
}

/// A valid request for a user's approval.
struct Authorization {
    client: Client,
    redirect_uri: String,
    state: Option<String>,
    scopes: Vec<String>,
    resource: TokenResource,
    code_challenge: String,
}

/// Why a client can't ask for approval.
enum Problem {
    /// Users can't be sent to the client, because it or its redirect URI isn't known to be valid.
    Page(String),
    /// The client learns about it at its redirect URI. Anyone can register a client, so users go there
    /// without a click only when you created the client (RFC 9700 §4.11.2).
    Redirect(String),
}

impl From<Problem> for Result<Redirect> {
    fn from(problem: Problem) -> Self {
        match problem {
            Problem::Page(message) => Err(abort_with(400, message)),
            Problem::Redirect(url) => Ok(Redirect::to(url)),
        }
    }
}

/// The parameter's value, or an error when the request has it more than once.
fn single<'a>(query: &'a [(String, String)], name: &str) -> std::result::Result<Option<&'a str>, String> {
    let mut values = query
        .iter()
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value.as_str());
    let first = values.next().filter(|value| !value.is_empty());
    match values.next() {
        Some(_) => Err(format!("The request has more than one `{name}`.")),
        None => Ok(first),
    }
}

impl Authorization {
    async fn parse(server: &Server, query: &str) -> Result<std::result::Result<Self, Problem>> {
        let query: Vec<(String, String)> = form_urlencoded::parse(query.as_bytes()).into_owned().collect();
        let (id, redirect_uri) = match (single(&query, "client_id"), single(&query, "redirect_uri")) {
            (Ok(Some(id)), Ok(redirect_uri)) => (id, redirect_uri),
            (Ok(None), _) => return Ok(Err(Problem::Page("The request has no `client_id`.".to_owned()))),
            (Err(problem), _) | (_, Err(problem)) => return Ok(Err(Problem::Page(problem))),
        };
        let client = match Client::resolve(server, id).await? {
            Ok(client) => client,
            Err(problem) => return Ok(Err(Problem::Page(problem))),
        };
        let redirect_uri = match (redirect_uri, client.redirect_uris.as_slice()) {
            (Some(uri), _) if client.redirects_to(uri) => uri.to_owned(),
            (None, [only]) => only.clone(),
            _ => {
                return Ok(Err(Problem::Page(
                    "The `redirect_uri` isn't one that the client registered.".to_owned(),
                )));
            }
        };

        let state = single(&query, "state").ok().flatten().map(str::to_owned);
        Ok(match Self::requested(server, &query) {
            Ok((scopes, resource, code_challenge)) => Ok(Self {
                client,
                redirect_uri,
                state,
                scopes,
                resource,
                code_challenge,
            }),
            Err(refusal) if client.registration != Registration::App => Err(Problem::Page(refusal.description)),
            Err(refusal) => Err(Problem::Redirect(return_to(
                server,
                &redirect_uri,
                state.as_deref(),
                &[("error", refusal.error), ("error_description", &refusal.description)],
            ))),
        })
    }

    fn requested(
        server: &Server,
        query: &[(String, String)],
    ) -> std::result::Result<(Vec<String>, TokenResource, String), Refusal> {
        let single = |name| single(query, name).map_err(|problem| Refusal::new("invalid_request", problem));
        single("state")?;
        match single("response_type")? {
            Some("code") => {}
            Some(_) => {
                return Err(Refusal::new(
                    "unsupported_response_type",
                    "The `response_type` must be `code`.",
                ));
            }
            None => return Err(Refusal::new("invalid_request", "The request has no `response_type`.")),
        }
        let code_challenge = single("code_challenge")?
            .filter(|challenge| {
                challenge.len() == 43
                    && challenge
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
            })
            .filter(|_| single("code_challenge_method").ok().flatten() == Some("S256"))
            .ok_or_else(|| {
                Refusal::new(
                    "invalid_request",
                    "The request needs a `code_challenge` with the `code_challenge_method` `S256`.",
                )
            })?;
        let resource = match single("resource").map_err(|refusal| Refusal {
            error: "invalid_target",
            ..refusal
        })? {
            Some(url) => server
                .resource(url)
                .ok_or_else(|| Refusal::new("invalid_target", format!("`{url}` isn't a resource of this server.")))?,
            None if Server::has_api() => TokenResource::Api,
            None => {
                return Err(Refusal::new(
                    "invalid_target",
                    "This server has no API, so the request needs a `resource`: the URL to use.",
                ));
            }
        };
        let scopes = server
            .requested(single("scope")?.unwrap_or_default())
            .map_err(|scope| Refusal::new("invalid_scope", format!("This server has no scope `{scope}`.")))?;

        Ok((scopes, resource, code_challenge.to_owned()))
    }

    /// Whether you chose where the code goes, and only this client can receive it there. A client that
    /// registered itself also chose its redirect URIs, so the user has to see each one. Any program on
    /// the user's computer can listen on a loopback address or register a URI scheme, so a client
    /// without a secret can be another program that uses its ID (RFC 8252 §8.6).
    fn proves_identity(&self) -> bool {
        self.client.registration == Registration::App
            && (!self.client.is_public()
                || Url::parse(&self.redirect_uri)
                    .is_ok_and(|uri| uri.scheme() == "https" && !client::is_loopback(&uri)))
    }

    async fn is_approved(&self, user_id: &str) -> Result<bool> {
        if !self.proves_identity() {
            return Ok(false);
        }
        let grant = Record::of(user_id, &self.client.id, &self.resource).await?;

        Ok(grant.is_some_and(|grant| self.scopes.iter().all(|scope| grant.scopes.contains(scope))))
    }

    /// Record the user's approval, and return where to send the user with the code.
    async fn approve(self, server: &Server, user_id: &str) -> Result<String> {
        let registers = self.client.registration == Registration::MetadataDocument
            && Client::find(&self.client.id).await?.is_none();
        let challenge = Challenge {
            redirect_uri: self.redirect_uri,
            code_challenge: self.code_challenge,
        };
        let (grant, created, code) = db::transaction(async |_| {
            if self.client.registration == Registration::MetadataDocument {
                self.client.store().await?;
            } else {
                // `oauth:prune` can run now, and must see that the client has a user again...
                self.client.touch().await?;
            }
            let (grant, created) = Record::approve(user_id, &self.client.id, &self.resource, &self.scopes).await?;
            let code = token::issue_code(&grant, &self.scopes, &challenge).await?;

            Ok((grant, created, code))
        })
        .await?;

        let url = return_to(
            server,
            &challenge.redirect_uri,
            self.state.as_deref(),
            &[("code", &code)],
        );
        if registers {
            emit(ClientRegistered {
                client: self.client.clone(),
            })
            .await;
        }
        if created {
            emit(GrantCreated {
                grant: grant.into_grant(self.client, server),
            })
            .await;
        }

        Ok(url)
    }

    fn consent(&self, server: &Server, query: &str) -> Consent {
        let url = Url::parse(&self.redirect_uri).ok();
        let loopback = url.as_ref().is_some_and(client::is_loopback);
        let redirect_host = match &url {
            Some(url) if matches!(url.scheme(), "http" | "https") => url.host_str().unwrap_or_default().to_owned(),
            Some(url) => format!("{}://", url.scheme()),
            None => self.redirect_uri.clone(),
        };

        // The client's metadata document can change while the user reads the page, so the form names
        // the redirect URI that the page shows...
        let query = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form_urlencoded::parse(query.as_bytes()).filter(|(name, _)| name != "redirect_uri"))
            .append_pair("redirect_uri", &self.redirect_uri)
            .finish();

        let mut warnings = Vec::new();
        if self.client.registration != Registration::App {
            warnings.push(match document_host(&self.client) {
                Some(host) => lang::get!("This app comes from :host. Its name isn't verified.", host = host),
                None => lang::get!("This app registered itself. Its name isn't verified."),
            });
        }
        if loopback {
            warnings.push(lang::get!(
                "This app runs on your computer. Approve it only if you just started connecting it yourself."
            ));
        }

        Consent {
            client: ConsentClient {
                id: self.client.id.clone(),
                name: self.client.name.clone(),
                logo_uri: self
                    .client
                    .metadata
                    .get("logo_uri")
                    .and_then(serde_json::Value::as_str)
                    .filter(|uri| uri.starts_with("https://"))
                    .map(str::to_owned),
                registration: self.client.registration,
                redirect_host,
            },
            scopes: server
                .scopes
                .iter()
                .filter(|(name, _)| self.scopes.contains(name))
                .map(|(name, description)| ConsentScope {
                    name: name.clone(),
                    description: lang::translate(description).into_owned(),
                })
                .collect(),
            resource: server.path_of(&self.resource).to_owned(),
            warnings,
            approve_url: format!("{APPROVE}?{query}"),
            deny_url: format!("{DENY}?{query}"),
        }
    }
}

fn document_host(client: &Client) -> Option<String> {
    (client.registration == Registration::MetadataDocument)
        .then(|| Url::parse(&client.id).ok()?.host_str().map(str::to_owned))
        .flatten()
}

/// The client's redirect URI with the response. It keeps the registered text, which parsing the
/// URI could change.
fn return_to(server: &Server, redirect_uri: &str, state: Option<&str>, parameters: &[(&str, &str)]) -> String {
    let mut query = form_urlencoded::Serializer::new(String::new());
    query.extend_pairs(parameters);
    if let Some(state) = state {
        query.append_pair("state", state);
    }
    // The issuer tells a client that uses several servers which one answered (RFC 9207)...
    query.append_pair("iss", &server.issuer);
    let separator = if redirect_uri.contains('?') { '&' } else { '?' };

    format!("{redirect_uri}{separator}{}", query.finish())
}

/// Limits how many metadata documents a user can make the server fetch from other sites.
pub(super) fn throttle() -> Throttle {
    Throttle::per_minute(60).bucket("oauth:authorize")
}

/// The ID of the logged-in user, or the error that sends a guest to the login page.
async fn logged_in(request: &Request) -> Result<String> {
    match session_user_id(request).await? {
        Some(id) => crate::auth::id_string(&id),
        None => Err(unauthenticated()),
    }
}

/// Runs before the consent page. It logs the user in, checks the client's request, and answers for
/// a user who already approved it.
pub(super) struct Authorize;

impl Middleware for Authorize {
    async fn handle(&self, mut request: Request, next: Next) -> Result<Response> {
        // An Inertia login returns here in the background, which can't show another page or site...
        if request.header("x-inertia").is_some() {
            return Ok(leave_for(&request, request.full_url()));
        }
        let server = Server::current()?;
        server.warn_about_origin();
        // Log in first, so that guests can't make the server fetch metadata documents...
        let user_id = logged_in(&request).await?;
        let query = request.uri().query().unwrap_or_default().to_owned();
        let authorization = match Authorization::parse(&server, &query).await? {
            Ok(authorization) => authorization,
            Err(problem) => return Result::<Redirect>::from(problem).map(Response::new),
        };
        if authorization.is_approved(&user_id).await? {
            return Ok(Response::new(Redirect::to(
                authorization.approve(&server, &user_id).await?,
            )));
        }

        let consent = authorization.consent(&server, &query);
        request.extensions_mut().insert(consent);
        let mut response = next.run(request).await;
        let headers = response.headers_mut();
        headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
        headers.append(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("frame-ancestors 'none'"),
        );
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));

        Ok(response)
    }
}

/// A redirect to another site. An Inertia visit can't follow one, so it gets a `409` that makes
/// Inertia load the page in full.
fn leave_for(request: &Request, url: String) -> Response {
    Response::new(if request.header("x-inertia").is_some() {
        Redirect::to(url.clone())
            .status(409)
            .with_header("x-inertia-location", url)
    } else {
        Redirect::to(url).status(303)
    })
}

pub(super) async fn approve(request: Request) -> Result<Response> {
    let server = Server::current()?;
    let user_id = logged_in(&request).await?;
    let url = match Authorization::parse(&server, request.uri().query().unwrap_or_default()).await? {
        Ok(authorization) => authorization.approve(&server, &user_id).await?,
        Err(Problem::Redirect(url)) => url,
        Err(Problem::Page(message)) => return Err(abort_with(400, message)),
    };

    Ok(leave_for(&request, url))
}

pub(super) async fn deny(request: Request) -> Result<Response> {
    let server = Server::current()?;
    logged_in(&request).await?;
    let url = match Authorization::parse(&server, request.uri().query().unwrap_or_default()).await? {
        Ok(authorization) => return_to(
            &server,
            &authorization.redirect_uri,
            authorization.state.as_deref(),
            &[
                ("error", "access_denied"),
                ("error_description", "The user denied the request."),
            ],
        ),
        Err(Problem::Redirect(url)) => url,
        Err(Problem::Page(message)) => return Err(abort_with(400, message)),
    };

    Ok(leave_for(&request, url))
}
