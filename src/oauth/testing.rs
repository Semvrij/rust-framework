use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use url::Url;

use super::{Client, Fakes, IssuedTokens};
use crate::auth::Authenticatable;
use crate::context::{Context, Internals as _};
use crate::error::{Result, fail};
use crate::foundation::Application;
use crate::testing::MakesHttpRequests as _;

/// Ask a user for approval in a test, as a client does. Pass a [`Client`], or the `client_id` of a
/// client from [`fake`](super::fake).
///
/// Open the approval page at [`url`](PendingAuthorization::url), or skip to the client's tokens with
/// [`approve`](PendingAuthorization::approve):
///
/// ```no_run
/// use laravel::oauth;
/// use laravel::testing::prelude::*;
/// # use laravel::auth::Authenticatable;
///
/// # async fn example<U: Authenticatable>(app: Application, user: U) -> laravel::Result<()> {
/// let request = oauth::authorize("https://claude.ai/oauth/mcp-client.json")
///     .scopes(["orders:read"])
///     .resource("/mcp/orders");
///
/// app.get(request.url()).acting_as(&user).await.assert_see("View your orders");
///
/// let token = request.approve(&app, &user).await?;
/// app.get("/api/orders").token(token.plain_text()).await.assert_unauthorized();
/// # Ok(()) }
/// ```
pub fn authorize<'a>(client: impl Into<AuthorizingClient<'a>>) -> PendingAuthorization {
    let AuthorizingClient { id, redirect_uri } = client.into();

    PendingAuthorization {
        client_id: id.to_owned(),
        redirect_uri,
        secret: None,
        scopes: Vec::new(),
        resource: None,
        verifier: crate::str::random(64),
    }
}

/// The client that [`authorize`] acts as: a [`Client`], or a `client_id`.
#[derive(Debug, Clone)]
pub struct AuthorizingClient<'a> {
    id: &'a str,
    redirect_uri: Option<String>,
}

impl<'a> From<&'a Client> for AuthorizingClient<'a> {
    fn from(client: &'a Client) -> Self {
        Self {
            id: &client.id,
            redirect_uri: client.redirect_uris.first().cloned(),
        }
    }
}

impl<'a> From<&'a str> for AuthorizingClient<'a> {
    fn from(id: &'a str) -> Self {
        let document = Context::current().and_then(|context| context.part::<Fakes>().document(id));

        Self {
            id,
            redirect_uri: document.and_then(|document| Some(document["redirect_uris"][0].as_str()?.to_owned())),
        }
    }
}

/// A client's request for approval in a test, from [`authorize`].
#[derive(Debug, Clone)]
#[must_use = "an authorization request does nothing until a test opens or approves it"]
pub struct PendingAuthorization {
    client_id: String,
    redirect_uri: Option<String>,
    secret: Option<String>,
    scopes: Vec<String>,
    resource: Option<String>,
    verifier: String,
}

impl PendingAuthorization {
    /// Ask for these scopes. Without them, the client asks for none.
    pub fn scopes(mut self, scopes: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.scopes = scopes.into_iter().map(Into::into).collect();
        self
    }

    /// Ask for a route outside the API, such as `/mcp/orders`. Without it, the client asks for the
    /// API.
    pub fn resource(mut self, path: impl AsRef<str>) -> Self {
        self.resource = Some(path.as_ref().to_owned());
        self
    }

    /// Return the user to this URI instead of the client's first one.
    pub fn redirect_uri(mut self, uri: impl Into<String>) -> Self {
        self.redirect_uri = Some(uri.into());
        self
    }

    /// Exchange the code with the client's secret, for a client that has one.
    pub fn secret(mut self, secret: impl Into<String>) -> Self {
        self.secret = Some(secret.into());
        self
    }

    /// The path of the approval page, with the request in its query string.
    #[must_use]
    pub fn url(&self) -> String {
        self.at("/oauth/authorize")
    }

    fn at(&self, path: &str) -> String {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", &self.client_id)
            .append_pair(
                "code_challenge",
                &URL_SAFE_NO_PAD.encode(Sha256::digest(self.verifier.as_bytes())),
            )
            .append_pair("code_challenge_method", "S256")
            .append_pair("scope", &self.scopes.join(" "));
        if let Some(uri) = &self.redirect_uri {
            query.append_pair("redirect_uri", uri);
        }
        if let Some(path) = &self.resource {
            query.append_pair("resource", &resource_url(path));
        }

        format!("{path}?{}", query.finish())
    }

    /// Approve the request as `user`, and exchange the code for tokens.
    ///
    /// # Errors
    ///
    /// Fails with the server's response when it refuses the request or the exchange.
    pub async fn approve<U: Authenticatable>(&self, app: &Application, user: &U) -> Result<IssuedTokens> {
        let response = app.post(self.at("/oauth/authorize/approve")).acting_as(user).await;
        let code = response
            .header("location")
            .and_then(|location| Url::parse(location).ok())
            .and_then(|url| {
                let (_, code) = url.query_pairs().find(|(name, _)| name == "code")?;
                Some(code.into_owned())
            })
            .ok_or_else(|| {
                fail(format!(
                    "the OAuth server refused the request: {}",
                    response
                        .header("location")
                        .map_or_else(|| response.text(), str::to_owned)
                ))
            })?;

        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("client_id", self.client_id.as_str()),
            ("code", code.as_str()),
            ("code_verifier", self.verifier.as_str()),
        ];
        if let Some(secret) = &self.secret {
            form.push(("client_secret", secret));
        }
        let response = app.post("/oauth/token").form(form).await;
        let body: serde_json::Value = serde_json::from_str(&response.text())?;
        match (body["access_token"].as_str(), body["refresh_token"].as_str()) {
            (Some(access), Some(refresh)) => Ok(IssuedTokens::__new(access.to_owned(), refresh.to_owned())),
            _ => Err(fail(format!("the OAuth server refused the exchange: {body}"))),
        }
    }
}

fn resource_url(path: &str) -> String {
    let issuer = Context::current().map_or_else(String::new, |context| context.config().app.url.clone());

    format!("{issuer}/{}", path.trim_start_matches('/'))
}
