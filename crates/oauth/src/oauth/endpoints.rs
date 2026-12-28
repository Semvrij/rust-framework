//! The endpoints that clients call: metadata, tokens, registration, and revocation.

use std::collections::HashMap;

use axum::body::Bytes;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use http::{HeaderValue, Method, StatusCode, header};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use url::form_urlencoded;

use super::client::{self, Client, PendingClient, Registration};
use super::config::Registration as Policy;
use super::server::Server;
use super::token::{self, Presented, Refusal};
use crate::error::{Result, abort};
use crate::http::{IntoResponse, Json, Middleware, Next, NoContent, Request, Response};

pub(super) const SERVER_METADATA: &str = "/.well-known/oauth-authorization-server";
pub(super) const RESOURCE_METADATA_PREFIX: &str = "/.well-known/oauth-protected-resource";
pub(super) const RESOURCE_METADATA: &str = "/.well-known/oauth-protected-resource/{*path}";

/// How large a registration may be. Anyone can send one, and the database keeps it.
const MAX_REGISTRATION: usize = 16 * 1024;

pub(super) const GET: [Method; 2] = [Method::GET, Method::OPTIONS];
pub(super) const POST: [Method; 2] = [Method::POST, Method::OPTIONS];

/// Lets browser-based clients call an endpoint from any origin. The endpoints use no cookies.
pub(super) struct AllowAnyOrigin;

impl Middleware for AllowAnyOrigin {
    async fn handle(&self, request: Request, next: Next) -> Result<Response> {
        let mut response = if *request.method() == Method::OPTIONS {
            let mut response = Response::new(NoContent);
            let headers = response.headers_mut();
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("GET, POST, OPTIONS"),
            );
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static("Authorization, Content-Type, MCP-Protocol-Version"),
            );
            response
        } else {
            next.run(request).await
        };
        response
            .headers_mut()
            .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));

        Ok(response)
    }
}

/// RFC 8414 metadata, which tells clients what this server supports.
pub(super) async fn server_metadata() -> Result<Json<Value>> {
    let server = Server::current()?;
    server.warn_about_origin();
    let mut metadata = json!({
        "issuer": server.issuer,
        "authorization_endpoint": server.url(super::authorize::PATH),
        "token_endpoint": server.url("/oauth/token"),
        "revocation_endpoint": server.url("/oauth/revoke"),
        "scopes_supported": scopes(&server),
        "response_types_supported": ["code"],
        "response_modes_supported": ["query"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "token_endpoint_auth_methods_supported": ["none", "client_secret_basic", "client_secret_post"],
        "revocation_endpoint_auth_methods_supported": ["none", "client_secret_basic", "client_secret_post"],
        "code_challenge_methods_supported": ["S256"],
        "authorization_response_iss_parameter_supported": true,
        "client_id_metadata_document_supported": server.settings.registration != Policy::Closed,
    });
    if server.settings.registration == Policy::Open {
        metadata["registration_endpoint"] = server.url("/oauth/register").into();
    }

    Ok(Json(metadata))
}

/// RFC 9728 metadata, which tells clients that this server issues the resource's tokens.
pub(super) async fn resource_metadata(request: Request) -> Result<Json<Value>> {
    let server = Server::current()?;
    server.warn_about_origin();
    let path = request
        .uri()
        .path()
        .strip_prefix(RESOURCE_METADATA_PREFIX)
        .filter(|path| !path.is_empty())
        .unwrap_or("/");
    let resource = server.resource_at(path).ok_or_else(|| abort(404))?;

    Ok(Json(json!({
        "resource": server.url(server.path_of(&resource)),
        "authorization_servers": [server.issuer],
        "scopes_supported": scopes(&server),
        "bearer_methods_supported": ["header"],
    })))
}

fn scopes(server: &Server) -> Vec<&str> {
    server.scopes.iter().map(|(name, _)| name.as_str()).collect()
}

fn refuse(refusal: &Refusal) -> Response {
    let status = match refusal.error {
        "invalid_client" => StatusCode::UNAUTHORIZED,
        _ => StatusCode::BAD_REQUEST,
    };
    let mut response = Json(json!({
        "error": refusal.error,
        "error_description": refusal.description,
    }))
    .with_status(status);
    if status == StatusCode::UNAUTHORIZED {
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static(r#"Basic realm="oauth""#),
        );
    }

    uncached(response)
}

fn uncached(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));

    response
}

/// A form's fields, and the client that sent them.
struct Form {
    fields: HashMap<String, String>,
    client: Client,
}

impl Form {
    async fn read(request: &http::HeaderMap, body: &[u8]) -> Result<std::result::Result<Self, Refusal>> {
        let mut fields = HashMap::new();
        for (name, value) in form_urlencoded::parse(body).into_owned() {
            if fields.contains_key(&name) {
                return Ok(Err(Refusal::new(
                    "invalid_request",
                    format!("The request has more than one `{name}`."),
                )));
            }
            if !value.is_empty() {
                fields.insert(name, value);
            }
        }

        let basic = request
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(basic_credentials);
        let (id, secret) = match basic {
            // A client without a secret may send an empty one (RFC 6749 §2.3.1)...
            Some((id, secret)) => (id, Some(secret).filter(|secret| !secret.is_empty())),
            None => match fields.get("client_id") {
                Some(id) => (id.clone(), fields.get("client_secret").cloned()),
                None => return Ok(Err(Refusal::new("invalid_client", "The request names no client."))),
            },
        };
        let client = Client::find(&id).await?.filter(|client| {
            client.revoked_at.is_none()
                && match secret {
                    Some(secret) => client.has_secret(&secret),
                    None => client.is_public(),
                }
        });

        Ok(match client {
            Some(client) => Ok(Self { fields, client }),
            None => Err(Refusal::new(
                "invalid_client",
                "The client is unknown or revoked, or its secret is wrong.",
            )),
        })
    }

    fn get(&self, name: &'static str) -> std::result::Result<&str, Refusal> {
        self.fields
            .get(name)
            .map(String::as_str)
            .ok_or_else(|| Refusal::new("invalid_request", format!("The request has no `{name}`.")))
    }
}

/// The client ID and secret of a `Basic` header, which form-encodes both (RFC 6749 §2.3.1).
fn basic_credentials(header: &str) -> Option<(String, String)> {
    let (scheme, credentials) = header.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let decoded = String::from_utf8(STANDARD.decode(credentials.trim()).ok()?).ok()?;
    let (id, secret) = decoded.split_once(':')?;
    let decode = |value: &str| {
        form_urlencoded::parse(format!("value={value}").as_bytes())
            .next()
            .map(|(_, value)| value.into_owned())
    };

    Some((decode(id)?, decode(secret)?))
}

pub(super) async fn token(headers: http::HeaderMap, body: Bytes) -> Result<Response> {
    let server = Server::current()?;
    let form = match Form::read(&headers, &body).await? {
        Ok(form) => form,
        Err(refusal) => return Ok(refuse(&refusal)),
    };

    Ok(match exchange(&server, &form).await? {
        Ok(response) => response,
        Err(refusal) => refuse(&refusal),
    })
}

async fn exchange(server: &Server, form: &Form) -> Result<std::result::Result<Response, Refusal>> {
    let resource = match form.fields.get("resource") {
        Some(url) => match server.resource(url) {
            Some(resource) => Some(resource),
            None => {
                return Ok(Err(Refusal::new(
                    "invalid_target",
                    format!("`{url}` isn't a resource of this server."),
                )));
            }
        },
        None => None,
    };
    let presented = match presented(server, form) {
        Ok(presented) => presented,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let tokens = match token::exchange(server, &form.client, presented, resource.as_ref()).await? {
        Ok(tokens) => tokens,
        Err(refusal) => return Ok(Err(refusal)),
    };

    let mut body = json!({
        "access_token": tokens.plain_text(),
        "token_type": "Bearer",
        "expires_in": tokens.expires_in.as_secs(),
        "refresh_token": tokens.refresh_token(),
    });
    if !tokens.scopes.is_empty() {
        body["scope"] = tokens.scopes.join(" ").into();
    }

    Ok(Ok(uncached(Response::new(Json(body)))))
}

fn presented<'a>(server: &Server, form: &'a Form) -> std::result::Result<Presented<'a>, Refusal> {
    match form.get("grant_type")? {
        "authorization_code" => Ok(Presented::Code {
            code: form.get("code")?,
            redirect_uri: form.fields.get("redirect_uri").map(String::as_str),
            verifier: form.get("code_verifier")?,
        }),
        "refresh_token" => Ok(Presented::Refresh {
            token: form.get("refresh_token")?,
            scopes: form
                .fields
                .get("scope")
                .map(|scopes| server.requested(scopes))
                .transpose()
                .map_err(|scope| Refusal::new("invalid_scope", format!("This server has no scope `{scope}`.")))?,
        }),
        other => Err(Refusal::new(
            "unsupported_grant_type",
            format!("This server doesn't support the grant type `{other}`."),
        )),
    }
}

/// Revokes a token (RFC 7009). An unknown token gets the same response as a revoked one.
pub(super) async fn revoke(headers: http::HeaderMap, body: Bytes) -> Result<Response> {
    let form = match Form::read(&headers, &body).await? {
        Ok(form) => form,
        Err(refusal) => return Ok(refuse(&refusal)),
    };
    let token = match form.get("token") {
        Ok(token) => token,
        Err(refusal) => return Ok(refuse(&refusal)),
    };
    token::revoke(&form.client, token).await?;

    Ok(uncached(Response::new(StatusCode::OK)))
}

/// The fields of a registration that decide how the client works.
#[derive(Deserialize)]
struct Registering {
    #[serde(default)]
    redirect_uris: Vec<String>,
    client_name: Option<String>,
    token_endpoint_auth_method: Option<String>,
}

/// Registers a client that asks for it (RFC 7591).
pub(super) async fn register(body: Bytes) -> Result<Response> {
    let server = Server::current()?;
    if server.settings.registration != Policy::Open {
        return Err(abort(404));
    }

    Ok(match registration(&body) {
        Ok((pending, method, metadata)) => {
            let created = pending.register(Registration::Dynamic, metadata).await?;
            let client = created.client();
            let mut response = client.metadata.clone();
            response.insert("client_id".into(), client.id.clone().into());
            response.insert("client_id_issued_at".into(), client.created_at.as_second().into());
            response.insert("client_name".into(), client.name.clone().into());
            response.insert("redirect_uris".into(), client.redirect_uris.clone().into());
            response.insert("token_endpoint_auth_method".into(), method.into());
            response.insert("grant_types".into(), json!(["authorization_code", "refresh_token"]));
            response.insert("response_types".into(), json!(["code"]));
            if let Some(secret) = created.plain_secret() {
                response.insert("client_secret".into(), secret.into());
                response.insert("client_secret_expires_at".into(), 0.into());
            }

            uncached(Json(response).with_status(StatusCode::CREATED))
        }
        Err(refusal) => refuse(&refusal),
    })
}

type Registered = (PendingClient, String, Map<String, Value>);

fn registration(body: &[u8]) -> std::result::Result<Registered, Refusal> {
    let invalid = |problem: String| Refusal::new("invalid_client_metadata", problem);
    if body.len() > MAX_REGISTRATION {
        return Err(invalid("The metadata is larger than 16 KB.".to_owned()));
    }
    let metadata: Map<String, Value> =
        serde_json::from_slice(body).map_err(|error| invalid(format!("The body isn't a JSON object: {error}.")))?;
    let registering: Registering = serde_json::from_value(Value::Object(metadata.clone()))
        .map_err(|error| invalid(format!("The metadata is invalid: {error}.")))?;

    if registering.redirect_uris.is_empty() {
        return Err(Refusal::new("invalid_redirect_uri", "The client needs a redirect URI."));
    }
    if let Some(problem) = registering
        .redirect_uris
        .iter()
        .find_map(|uri| client::redirect_problem(uri))
    {
        return Err(Refusal::new("invalid_redirect_uri", problem));
    }
    // RFC 7591 gives a client that doesn't say otherwise a secret...
    let method = registering
        .token_endpoint_auth_method
        .unwrap_or_else(|| "client_secret_basic".to_owned());
    if !["none", "client_secret_basic", "client_secret_post"].contains(&method.as_str()) {
        return Err(invalid(format!("This server doesn't support `{method}`.")));
    }
    let name = registering
        .client_name
        .and_then(|name| client::shown_name(&name))
        .unwrap_or_else(|| "Unnamed app".to_owned());
    if name.chars().count() > client::MAX_ID {
        return Err(invalid("The `client_name` is too long.".to_owned()));
    }

    let mut pending = Client::create(name);
    for uri in registering.redirect_uris {
        pending = pending.redirect_uri(uri);
    }
    if method == "none" {
        pending = pending.public();
    }

    Ok((pending, method, described(metadata)))
}

/// What a client says about itself, without the fields that have columns or that it can't set.
pub(super) fn described(mut metadata: Map<String, Value>) -> Map<String, Value> {
    for field in [
        "client_id",
        "client_name",
        "client_secret",
        "client_secret_expires_at",
        "client_id_issued_at",
        "redirect_uris",
    ] {
        metadata.shift_remove(field);
    }

    metadata
}
