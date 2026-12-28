//! Codes, access tokens, and refresh tokens. Clients see random text, and the table holds its hash.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{FromRequestParts, OptionalFromRequestParts};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::future::BoxFuture;
use http::request::Parts;
use jiff::SignedDuration;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use super::client::{Client, hash};
use super::events::AccessTokenIssued;
use super::grant::{self, Record};
use super::server::Server;
use crate::auth::{Authenticatable, IssuedToken, Scopes, TokenResource, issued_token};
use crate::db::{self, Builder, FromRow, Row, col, values};
use crate::error::{Error, Result, fail};
use crate::event::emit;
use crate::str::try_random;
use crate::time::Timestamp;

pub(super) const TABLE: &str = "oauth_tokens";

/// How long a client has to exchange a code. OAuth 2.1 allows at most ten minutes.
const CODE_TTL: Duration = Duration::from_secs(5 * 60);

/// How many random letters and digits a token has.
const LENGTH: usize = 64;

/// Why a client doesn't get a token, as the error code and description of its response.
#[derive(Debug)]
pub(super) struct Refusal {
    pub(super) error: &'static str,
    pub(super) description: String,
}

impl Refusal {
    pub(super) fn new(error: &'static str, description: impl Into<String>) -> Self {
        Self {
            error,
            description: description.into(),
        }
    }

    fn invalid_grant(description: &str) -> Self {
        Self::new("invalid_grant", description)
    }
}

/// The access token that authenticated the request, for a handler that needs to know which app is
/// calling. It's a `401` when a session or a personal access token authenticated the request, so
/// take an `Option` on routes that accept those too.
///
/// ```no_run
/// use laravel::oauth::AccessToken;
///
/// async fn index(token: Option<AccessToken>) -> String {
///     match token {
///         Some(token) => format!("Called by {}", token.client_id),
///         None => "Called by you".to_owned(),
///     }
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessToken {
    /// The client that the token was issued to.
    pub client_id: String,
    /// The [`Grant`](super::Grant) that the token belongs to.
    pub grant_id: String,
    /// What the token may do.
    pub scopes: Scopes,
    /// When the token stops working.
    pub expires_at: Timestamp,
    id: i64,
}

impl AccessToken {
    /// Whether the token has the scope, such as `orders:create`.
    pub fn can(&self, scope: impl AsRef<str>) -> bool {
        self.scopes.allows(scope.as_ref())
    }

    /// The client that the token was issued to.
    ///
    /// # Errors
    ///
    /// Fails when the client can't be read.
    pub async fn client(&self) -> Result<Client> {
        Client::find(&self.client_id)
            .await?
            .ok_or_else(|| fail(format!("the OAuth client `{}` was deleted", self.client_id)))
    }

    /// Revoke this token. The client can still refresh it, so revoke the
    /// [`Grant`](super::Grant::revoke) to log the client out.
    ///
    /// # Errors
    ///
    /// Fails when the token can't be deleted.
    pub async fn revoke(&self) -> Result<()> {
        tokens().filter(col("id").eq(self.id)).delete().await?;

        Ok(())
    }
}

impl<S: Send + Sync> FromRequestParts<S> for AccessToken {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self> {
        issued_token::<Self>(parts)
            .await?
            .map(|token| (*token).clone())
            .ok_or_else(crate::auth::unauthenticated)
    }
}

impl<S: Send + Sync> OptionalFromRequestParts<S> for AccessToken {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Option<Self>> {
        Ok(issued_token::<Self>(parts).await?.map(|token| (*token).clone()))
    }
}

/// An access token with its refresh token, as a client receives them.
pub struct IssuedTokens {
    access: String,
    refresh: String,
    pub(super) scopes: Vec<String>,
    pub(super) expires_in: Duration,
}

impl IssuedTokens {
    /// The access token, which the client sends in its `Authorization` header.
    #[must_use]
    pub fn plain_text(&self) -> &str {
        &self.access
    }

    /// The refresh token, which the client exchanges once for new tokens.
    #[must_use]
    pub fn refresh_token(&self) -> &str {
        &self.refresh
    }

    /// The tokens in a token endpoint's response, for tests that go through the endpoint.
    #[doc(hidden)]
    #[must_use]
    pub fn __new(access: String, refresh: String) -> Self {
        Self {
            access,
            refresh,
            scopes: Vec::new(),
            expires_in: Duration::ZERO,
        }
    }
}

impl fmt::Debug for IssuedTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IssuedTokens").finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Code,
    Access,
    Refresh,
}

impl Kind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Code => "code",
            Self::Access => "access",
            Self::Refresh => "refresh",
        }
    }
}

/// What a code's exchange must match.
#[derive(Serialize, Deserialize)]
pub(super) struct Challenge {
    pub(super) redirect_uri: String,
    pub(super) code_challenge: String,
}

struct Stored {
    id: i64,
    grant_id: String,
    family: String,
    scopes: Vec<String>,
    data: Option<String>,
    expires_at: Timestamp,
    used_at: Option<Timestamp>,
}

impl FromRow for Stored {
    fn from_row(row: &Row) -> Result<Self> {
        Ok(Self {
            id: row.try_get("id")?,
            grant_id: row.try_get("grant_id")?,
            family: row.try_get("family")?,
            scopes: serde_json::from_str(&row.try_get::<String>("scopes")?)?,
            data: row.try_get("data")?,
            expires_at: row.try_get("expires_at")?,
            used_at: row.try_get("used_at")?,
        })
    }
}

fn tokens() -> Builder {
    // A replica may still have a token that was just used or revoked...
    db::table(TABLE).use_write_connection()
}

async fn lookup(kind: Kind, plain_text: &str) -> Result<Option<Stored>> {
    tokens()
        .filter(col("hash").eq(hash(plain_text)))
        .filter(col("kind").eq(kind.as_str()))
        .first::<Stored>()
        .await
}

async fn insert(
    kind: Kind,
    grant_id: &str,
    family: &str,
    scopes: &[String],
    ttl: Duration,
    data: Option<String>,
) -> Result<String> {
    let plain_text = try_random(LENGTH)?;
    let now = crate::now().timestamp();
    tokens()
        .insert(values! {
            grant_id: grant_id,
            kind: kind.as_str(),
            hash: hash(&plain_text),
            family: family,
            scopes: serde_json::to_string(scopes)?,
            data: data,
            expires_at: now.checked_add(SignedDuration::try_from(ttl).map_err(|error| fail(error.to_string()))?)
                .map_err(|error| fail(format!("the OAuth token's expiry is out of range: {error}")))?,
            created_at: now,
        })
        .await?;

    Ok(plain_text)
}

/// A code for the user's approval, which works once.
pub(super) async fn issue_code(grant: &Record, scopes: &[String], challenge: &Challenge) -> Result<String> {
    let family = crate::str::ulid().to_string();
    let data = serde_json::to_string(challenge)?;

    insert(Kind::Code, &grant.id, &family, scopes, CODE_TTL, Some(data)).await
}

/// Issue an access token with `scopes` and a refresh token that keeps `refreshable`.
async fn issue(
    server: &Server,
    grant_id: &str,
    family: &str,
    scopes: Vec<String>,
    refreshable: &[String],
) -> Result<IssuedTokens> {
    let expires_in = *server.settings.access_token_ttl;

    Ok(IssuedTokens {
        access: insert(Kind::Access, grant_id, family, &scopes, expires_in, None).await?,
        refresh: insert(
            Kind::Refresh,
            grant_id,
            family,
            refreshable,
            *server.settings.refresh_token_ttl,
            None,
        )
        .await?,
        scopes,
        expires_in,
    })
}

/// What a client presents for tokens.
pub(super) enum Presented<'a> {
    Code {
        code: &'a str,
        redirect_uri: Option<&'a str>,
        verifier: &'a str,
    },
    Refresh {
        token: &'a str,
        scopes: Option<Vec<String>>,
    },
}

/// Exchange a code or refresh token for new tokens. Each works once. Presenting one again means
/// that someone copied it, so every token that came from it stops working.
pub(super) async fn exchange(
    server: &Server,
    client: &Client,
    presented: Presented<'_>,
    resource: Option<&TokenResource>,
) -> Result<std::result::Result<IssuedTokens, Refusal>> {
    let (kind, plain_text) = match &presented {
        Presented::Code { code, .. } => (Kind::Code, *code),
        Presented::Refresh { token, .. } => (Kind::Refresh, *token),
    };
    let unknown = || Refusal::invalid_grant("The code or refresh token is invalid or expired.");

    let Some(Stored { grant_id, .. }) = lookup(kind, plain_text).await? else {
        return Ok(Err(unknown()));
    };
    let exchanged = db::transaction(async |_| {
        let grant = Record::lock(&grant_id)
            .await?
            .filter(|grant| grant.client_id == client.id);
        let Some(grant) = grant else {
            return Ok(Err(unknown()));
        };
        // Another request may have used it before the lock...
        let Some(stored) = lookup(kind, plain_text).await? else {
            return Ok(Err(unknown()));
        };
        let now = crate::now().timestamp();
        if stored.used_at.is_none() {
            if stored.expires_at <= now {
                return Ok(Err(unknown()));
            }
            if resource.is_some_and(|resource| *resource != grant.resource) {
                return Ok(Err(Refusal::new(
                    "invalid_target",
                    "The user approved another resource.",
                )));
            }
        }
        let checked = check(&presented, &stored)?;
        // Whoever copied a code still needs its verifier to log the client out, but a refresh token is
        // enough, whatever scopes come with it...
        if stored.used_at.is_some() && (checked.is_ok() || kind == Kind::Refresh) {
            tokens()
                .filter(col("family").eq(&stored.family))
                .filter(col("used_at").is_null())
                .delete()
                .await?;
            tracing::warn!(client = %client.id, grant = %grant.id, "An OAuth code or refresh token was used twice");
            return Ok(Err(unknown()));
        }
        let scopes = match checked {
            Ok(scopes) => scopes,
            Err(refusal) => return Ok(Err(refusal)),
        };
        tokens()
            .filter(col("id").eq(stored.id))
            .update(values! { used_at: now })
            .await?;

        let tokens = issue(server, &grant.id, &stored.family, scopes, &stored.scopes).await?;
        Ok(Ok((grant, tokens)))
    })
    .await?;

    let (grant, tokens) = match exchanged {
        Ok(issued) => issued,
        Err(refusal) => return Ok(Err(refusal)),
    };
    emit(AccessTokenIssued {
        grant: grant.into_grant(client.clone(), server),
        scopes: tokens.scopes.iter().cloned().collect(),
    })
    .await;

    Ok(Ok(tokens))
}

/// The scopes of the new access token, when the client proved that it may exchange `stored`.
fn check(presented: &Presented<'_>, stored: &Stored) -> Result<std::result::Result<Vec<String>, Refusal>> {
    match presented {
        Presented::Code {
            redirect_uri, verifier, ..
        } => {
            let challenge: Challenge = serde_json::from_str(stored.data.as_deref().unwrap_or_default())?;
            if redirect_uri.is_some_and(|uri| uri != challenge.redirect_uri) {
                return Ok(Err(Refusal::invalid_grant(
                    "The `redirect_uri` doesn't match the code's.",
                )));
            }
            let computed = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
            if !bool::from(computed.as_bytes().ct_eq(challenge.code_challenge.as_bytes())) {
                return Ok(Err(Refusal::invalid_grant(
                    "The `code_verifier` doesn't match the code.",
                )));
            }
            Ok(Ok(stored.scopes.clone()))
        }
        Presented::Refresh { scopes: None, .. } => Ok(Ok(stored.scopes.clone())),
        Presented::Refresh {
            scopes: Some(scopes), ..
        } => Ok(match scopes.iter().find(|scope| !stored.scopes.contains(scope)) {
            Some(scope) => Err(Refusal::new(
                "invalid_scope",
                format!("The user didn't approve `{scope}` for this token."),
            )),
            None => Ok(scopes.clone()),
        }),
    }
}

/// The user and scopes of an access token for `resource`.
pub(super) async fn authenticate(plain_text: &str, resource: &TokenResource) -> Result<Option<IssuedToken>> {
    let now = crate::now().timestamp();
    let Some(stored) = lookup(Kind::Access, plain_text)
        .await?
        .filter(|token| token.expires_at > now)
    else {
        return Ok(None);
    };
    let Some(grant) = Record::find(&stored.grant_id)
        .await?
        .filter(|grant| grant.resource == *resource)
    else {
        return Ok(None);
    };
    if let Err(error) = grant.touch(now).await {
        crate::report(error);
    }

    // A scope that the application stored as `*` would allow everything, so read the list as it is...
    let scopes = Scopes::Only(stored.scopes.into_iter().collect());
    Ok(Some(IssuedToken {
        user_id: grant.user_id,
        scopes: scopes.clone(),
        token: Arc::new(AccessToken {
            client_id: grant.client_id,
            grant_id: grant.id,
            scopes,
            expires_at: stored.expires_at,
            id: stored.id,
        }),
    }))
}

/// Revoke an access token, or a refresh token with every token of the same login.
pub(super) async fn revoke(client: &Client, plain_text: &str) -> Result<()> {
    let (stored, refresh) = match lookup(Kind::Refresh, plain_text).await? {
        Some(stored) => (stored, true),
        None => match lookup(Kind::Access, plain_text).await? {
            Some(stored) => (stored, false),
            None => return Ok(()),
        },
    };

    db::transaction(async |_| {
        let owned = Record::lock(&stored.grant_id)
            .await?
            .is_some_and(|grant| grant.client_id == client.id);
        if !owned {
            return Ok(());
        }

        let revoked = if refresh {
            tokens().filter(col("family").eq(&stored.family))
        } else {
            tokens().filter(col("id").eq(stored.id))
        };
        revoked.delete().await?;

        Ok(())
    })
    .await
}

/// Issue tokens to a client in a test, as if the user had approved it. Await the result to store
/// them. The token is for the API, unless [`resource`](PendingToken::resource) says otherwise.
///
/// ```no_run
/// use laravel::oauth::{self, Client};
/// use laravel::testing::prelude::*;
/// # use laravel::auth::Authenticatable;
///
/// # async fn example<U: Authenticatable>(app: Application, user: U) -> laravel::Result<()> {
/// let client = Client::create("Acme iOS").redirect_uri("acme://callback").public().await?;
/// let token = oauth::token(&user, client.client()).scopes(["orders:read"]).await?;
///
/// app.get("/api/orders").token(token.plain_text()).await.assert_ok();
/// # Ok(()) }
/// ```
pub fn token<'a, U: Authenticatable>(user: &'a U, client: &'a Client) -> PendingToken<'a, U> {
    PendingToken {
        user,
        client,
        scopes: Vec::new(),
        resource: TokenResource::Api,
    }
}

/// Tokens to issue in a test, from [`token`].
#[derive(Debug)]
#[must_use = "a token is issued only when awaited"]
pub struct PendingToken<'a, U> {
    user: &'a U,
    client: &'a Client,
    scopes: Vec<String>,
    resource: TokenResource,
}

impl<U> PendingToken<'_, U> {
    /// Give the token these scopes. Without them, it has none.
    pub fn scopes(mut self, scopes: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.scopes = scopes.into_iter().map(Into::into).collect();
        self
    }

    /// Issue the token for a route outside the API, such as `/mcp/orders`.
    pub fn resource(mut self, path: impl Into<String>) -> Self {
        self.resource = TokenResource::Route(path.into());
        self
    }
}

impl<'a, U: Authenticatable> IntoFuture for PendingToken<'a, U> {
    type Output = Result<IssuedTokens>;
    type IntoFuture = BoxFuture<'a, Result<IssuedTokens>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let server = Server::current()?;
            let user_id = grant::user_id(self.user).await?;
            let (grant, _) = Record::approve(&user_id, &self.client.id, &self.resource, &self.scopes).await?;
            let family = crate::str::ulid().to_string();

            issue(&server, &grant.id, &family, self.scopes.clone(), &self.scopes).await
        })
    }
}
