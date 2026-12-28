//! The apps that users let act for them, and how they register.

use std::fmt;

use futures_util::future::BoxFuture;
use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use url::{Host, Url};

use super::config::Registration as Policy;
use super::document;
use super::events::ClientRegistered;
use super::server::Server;
use crate::db::{self, Builder, FromRow, Row, Values, col, values};
use crate::error::{Result, fail};
use crate::event::emit;
use crate::str::try_random;
use crate::time::Timestamp;

pub(super) const TABLE: &str = "oauth_clients";

/// The longest client ID the tables hold.
pub(super) const MAX_ID: usize = 255;

/// How an app became a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Registration {
    /// You created it, with [`Client::create`] or `oauth:client`.
    App,
    /// It registered itself at `/oauth/register`.
    Dynamic,
    /// Its ID is the URL of a metadata document that it publishes.
    MetadataDocument,
}

impl Registration {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Dynamic => "dynamic",
            Self::MetadataDocument => "metadata_document",
        }
    }

    fn parse(value: &str) -> Result<Self> {
        match value {
            "app" => Ok(Self::App),
            "dynamic" => Ok(Self::Dynamic),
            "metadata_document" => Ok(Self::MetadataDocument),
            _ => Err(fail(format!("`{value}` isn't a way to register an OAuth client"))),
        }
    }
}

/// An app that can ask users to let it act for them. It serializes without its secret.
///
/// Apps such as Claude register themselves. Create a client for an app you know, such as your own
/// mobile app or a partner's server:
///
/// ```no_run
/// use laravel::oauth::Client;
///
/// # async fn example() -> laravel::Result<()> {
/// let ios = Client::create("Acme iOS").redirect_uri("acme://callback").public().await?;
///
/// let billing = Client::create("Billing sync")
///     .redirect_uri("https://billing.example.com/callback")
///     .await?;
/// let secret = billing.plain_secret();
/// # Ok(()) }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Client {
    /// The `client_id`. It's a URL for a client with a metadata document.
    pub id: String,
    /// The name that users see when they approve the client. Anyone can register any name.
    pub name: String,
    /// How the app became a client.
    pub registration: Registration,
    /// Where users can return to with a code.
    pub redirect_uris: Vec<String>,
    /// Everything else the app said about itself, with the names of RFC 7591, such as `logo_uri`.
    pub metadata: Map<String, Value>,
    /// When the client was revoked. A revoked client can't ask for approval or tokens.
    pub revoked_at: Option<Timestamp>,
    /// When the client registered.
    pub created_at: Timestamp,
    #[serde(skip)]
    pub(super) secret: Option<String>,
}

impl FromRow for Client {
    fn from_row(row: &Row) -> Result<Self> {
        Ok(Self {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            registration: Registration::parse(&row.try_get::<String>("registration")?)?,
            redirect_uris: serde_json::from_str(&row.try_get::<String>("redirect_uris")?)?,
            metadata: serde_json::from_str(&row.try_get::<String>("metadata")?)?,
            revoked_at: row.try_get("revoked_at")?,
            created_at: row.try_get("created_at")?,
            secret: row.try_get("secret")?,
        })
    }
}

impl Client {
    /// Create a client for an app you know. Await the result to store it.
    pub fn create(name: impl Into<String>) -> PendingClient {
        PendingClient {
            name: name.into(),
            redirect_uris: Vec::new(),
            public: false,
        }
    }

    /// The client with this `client_id`, even when it's revoked.
    ///
    /// # Errors
    ///
    /// Fails when the client can't be read.
    pub async fn find(id: &str) -> Result<Option<Self>> {
        // PostgreSQL fails on a NUL byte...
        if id.contains('\0') {
            return Ok(None);
        }
        Self::query().filter(col("id").eq(id)).first::<Self>().await
    }

    /// A query over the clients, such as for an admin page.
    ///
    /// ```no_run
    /// use laravel::db::col;
    /// use laravel::oauth::Client;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// let clients = Client::query()
    ///     .filter(col("registration").eq("app"))
    ///     .order_by("name")
    ///     .paginate::<Client>(20)
    ///     .await?;
    /// # Ok(()) }
    /// ```
    pub fn query() -> Builder {
        // A replica may still have a client that was just revoked...
        db::table(TABLE).use_write_connection()
    }

    /// Whether the client has no secret, as an app on the user's device doesn't.
    #[must_use]
    pub const fn is_public(&self) -> bool {
        self.secret.is_none()
    }

    /// Change the client's name or redirect URIs. Await the result to store the change.
    pub fn update(&self) -> PendingUpdate<'_> {
        PendingUpdate {
            client: self,
            name: None,
            redirect_uris: None,
        }
    }

    /// Give the client a new secret. The old one stops working.
    ///
    /// # Errors
    ///
    /// Fails for a public client, or when the secret can't be stored.
    pub async fn rotate_secret(&self) -> Result<NewClient> {
        if self.is_public() {
            return Err(fail(format!(
                "`{}` is a public OAuth client, so it has no secret",
                self.id
            )));
        }
        let secret = try_random(SECRET)?;
        let client = Self {
            secret: Some(hash(&secret)),
            ..self.clone()
        };
        Self::query()
            .filter(col("id").eq(&self.id))
            .update(values! { secret: &client.secret, updated_at: crate::now().timestamp() })
            .await?;

        Ok(NewClient {
            client,
            plain_secret: Some(secret),
        })
    }

    /// Revoke the client, with every grant and token that users gave it.
    ///
    /// # Errors
    ///
    /// Fails when the client can't be changed.
    pub async fn revoke(&self) -> Result<()> {
        db::transaction(async |_| {
            Self::query()
                .filter(col("id").eq(&self.id))
                .update(values! { revoked_at: crate::now().timestamp() })
                .await?;
            // Grants before their tokens, in the order that a refresh locks them...
            let grants = super::grant::table().filter(col("client_id").eq(&self.id));
            let ids: Vec<String> = grants.clone().lock_for_update().pluck("id").await?;
            db::table(super::token::TABLE)
                .filter(col("grant_id").is_in(ids))
                .delete()
                .await?;
            grants.delete().await?;

            Ok(())
        })
        .await
    }

    /// The client that may use this `client_id` now. An app with a metadata document isn't stored
    /// until a user approves it.
    pub(super) async fn resolve(server: &Server, id: &str) -> Result<std::result::Result<Self, String>> {
        let stored = Self::find(id).await?;
        if stored.as_ref().is_some_and(|client| client.revoked_at.is_some()) {
            return Ok(Err("The client was revoked.".to_owned()));
        }
        let fetches = id.starts_with("https://") && server.settings.registration != Policy::Closed;
        if fetches {
            return document::client(id).await;
        }

        Ok(stored.ok_or_else(|| "The client isn't registered.".to_owned()))
    }

    /// Store a client that registered itself, or what its metadata document says now.
    pub(super) async fn store(&self) -> Result<()> {
        let now = crate::now().timestamp();
        db::table(TABLE)
            .upsert(
                [values! {
                    id: &self.id,
                    name: &self.name,
                    registration: self.registration.as_str(),
                    secret: &self.secret,
                    redirect_uris: serde_json::to_string(&self.redirect_uris)?,
                    metadata: serde_json::to_string(&self.metadata)?,
                    created_at: self.created_at,
                    updated_at: now,
                }],
                ["id"],
                ["name", "redirect_uris", "metadata", "updated_at"],
            )
            .await?;

        Ok(())
    }

    /// Restart the time that the client may go without users before `oauth:prune` deletes it.
    pub(super) async fn touch(&self) -> Result<()> {
        Self::query()
            .filter(col("id").eq(&self.id))
            .update(values! { updated_at: crate::now().timestamp() })
            .await?;

        Ok(())
    }

    /// Whether users can return to `uri`. The port of a loopback URI doesn't matter, because an app
    /// on the user's computer listens on any free port (RFC 8252 §7.3).
    pub(super) fn redirects_to(&self, uri: &str) -> bool {
        self.redirect_uris.iter().any(|registered| {
            registered == uri
                || redirect_problem(uri).is_none()
                    && loopback_without_port(registered)
                        .is_some_and(|registered| loopback_without_port(uri).as_ref() == Some(&registered))
        })
    }

    pub(super) fn has_secret(&self, secret: &str) -> bool {
        self.secret
            .as_ref()
            .is_some_and(|stored| bool::from(stored.as_bytes().ct_eq(hash(secret).as_bytes())))
    }
}

const SECRET: usize = 64;

/// The SHA-256 that the tables hold of a secret or token.
pub(super) fn hash(plain_text: &str) -> String {
    hex::encode(Sha256::digest(plain_text.as_bytes()))
}

pub(super) fn is_loopback(uri: &Url) -> bool {
    match uri.host() {
        Some(Host::Domain(domain)) => domain == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

fn loopback_without_port(uri: &str) -> Option<Url> {
    let mut uri = Url::parse(uri)
        .ok()
        .filter(|uri| uri.scheme() == "http" && is_loopback(uri))?;
    uri.set_port(None).ok()?;

    Some(uri)
}

/// Why users can't be sent to `uri` with a code, or `None` when they can.
pub(super) fn redirect_problem(uri: &str) -> Option<String> {
    // Parsing drops or rewrites these, so users would go somewhere else than the text says...
    if !uri.bytes().all(|byte| byte.is_ascii_graphic() && byte != b'\\') {
        return Some(format!(
            "`{}` has characters that a URI can't have.",
            uri.escape_debug()
        ));
    }
    let Ok(url) = Url::parse(uri) else {
        return Some(format!("`{uri}` isn't an absolute URI."));
    };
    if url.fragment().is_some() {
        return Some(format!("`{uri}` has a fragment."));
    }
    match url.scheme() {
        // A browser reads `https:partner.example` as a path of the current site...
        "http" | "https" if !uri[url.scheme().len()..].starts_with("://") => {
            Some(format!("`{uri}` isn't an absolute URI."))
        }
        "https" => None,
        "http" if is_loopback(&url) => None,
        "http" => Some(format!("`{uri}` must use https.")),
        // Browsers run or open these instead of handing them to an app...
        "javascript" | "data" | "vbscript" | "file" | "blob" | "about" | "view-source" | "filesystem" | "ws"
        | "wss" | "ftp" => Some(format!("`{uri}` can't receive a code.")),
        _ => None,
    }
}

/// The name that a client gave itself, without the characters that could make it read as other text.
pub(super) fn shown_name(name: &str) -> Option<String> {
    let name: String = name
        .chars()
        .filter(|character| {
            !character.is_control()
                && !matches!(character, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect();
    let name = name.trim();

    (!name.is_empty()).then(|| name.to_owned())
}

fn check_redirects(uris: &[String]) -> Result<()> {
    if uris.is_empty() {
        return Err(fail(
            "an OAuth client needs a redirect URI: add one with `redirect_uri(..)`",
        ));
    }
    match uris.iter().find_map(|uri| redirect_problem(uri)) {
        Some(problem) => Err(fail(format!("an OAuth client can't use this redirect URI: {problem}"))),
        None => Ok(()),
    }
}

/// A client that was just created, with its secret. Show the secret once: only its hash is stored.
///
/// It doesn't implement `Serialize`, so the secret reaches a response only through
/// [`plain_secret`](Self::plain_secret).
pub struct NewClient {
    client: Client,
    plain_secret: Option<String>,
}

impl NewClient {
    /// The secret, or `None` for a public client.
    #[must_use]
    pub fn plain_secret(&self) -> Option<&str> {
        self.plain_secret.as_deref()
    }

    /// The stored client.
    #[must_use]
    pub const fn client(&self) -> &Client {
        &self.client
    }

    /// The stored client, without the secret.
    #[must_use]
    pub fn into_client(self) -> Client {
        self.client
    }
}

impl fmt::Debug for NewClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewClient")
            .field("client", &self.client)
            .finish_non_exhaustive()
    }
}

/// A client to create, from [`Client::create`]. Await it to store the client.
#[derive(Debug, Clone)]
#[must_use = "a client is created only when awaited"]
pub struct PendingClient {
    name: String,
    redirect_uris: Vec<String>,
    public: bool,
}

impl PendingClient {
    /// Let users return to this URI with a code. It's an `https` URL, a loopback `http` URL, or a
    /// URI that opens an app, such as `acme://callback`.
    pub fn redirect_uri(mut self, uri: impl Into<String>) -> Self {
        self.redirect_uris.push(uri.into());
        self
    }

    /// Create the client without a secret, for an app that can't keep one, such as a mobile app.
    pub const fn public(mut self) -> Self {
        self.public = true;
        self
    }

    /// Store a client whose metadata another app sent.
    pub(super) async fn register(self, registration: Registration, metadata: Map<String, Value>) -> Result<NewClient> {
        check_redirects(&self.redirect_uris)?;
        let plain_secret = (!self.public).then(|| try_random(SECRET)).transpose()?;
        let client = Client {
            id: crate::str::ulid().to_string(),
            name: self.name,
            registration,
            redirect_uris: self.redirect_uris,
            metadata,
            revoked_at: None,
            created_at: super::stored_now()?,
            secret: plain_secret.as_deref().map(hash),
        };
        client.store().await?;
        emit(ClientRegistered { client: client.clone() }).await;

        Ok(NewClient { client, plain_secret })
    }
}

impl IntoFuture for PendingClient {
    type Output = Result<NewClient>;
    type IntoFuture = BoxFuture<'static, Result<NewClient>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.register(Registration::App, Map::new()))
    }
}

/// A change to a client, from [`Client::update`]. Await it to store the change.
#[derive(Debug, Clone)]
#[must_use = "a client is updated only when awaited"]
pub struct PendingUpdate<'a> {
    client: &'a Client,
    name: Option<String>,
    redirect_uris: Option<Vec<String>>,
}

impl PendingUpdate<'_> {
    /// Change the name that users see.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Replace the redirect URIs.
    pub fn redirect_uris(mut self, uris: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.redirect_uris = Some(uris.into_iter().map(Into::into).collect());
        self
    }

    async fn store(self) -> Result<Client> {
        let mut changes = Values::new().set("updated_at", crate::now().timestamp());
        if let Some(name) = self.name {
            changes = changes.set("name", name);
        }
        if let Some(uris) = self.redirect_uris {
            check_redirects(&uris)?;
            changes = changes.set("redirect_uris", serde_json::to_string(&uris)?);
        }
        let id = &self.client.id;
        Client::query().filter(col("id").eq(id)).update(changes).await?;

        Client::find(id)
            .await?
            .ok_or_else(|| fail(format!("the OAuth client `{id}` was deleted")))
    }
}

impl<'a> IntoFuture for PendingUpdate<'a> {
    type Output = Result<Client>;
    type IntoFuture = BoxFuture<'a, Result<Client>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.store())
    }
}
