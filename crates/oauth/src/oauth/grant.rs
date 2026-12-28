//! What users let clients do.

use std::collections::HashMap;

use jiff::SignedDuration;
use serde::Serialize;

use super::client::Client;
use super::events::GrantRevoked;
use super::server::Server;
use super::token;
use crate::auth::{Authenticatable, Registry, Scopes, TokenResource, id_string, parse_id};
use crate::db::{self, Builder, FromRow, Row, col, values};
use crate::error::{Result, fail};
use crate::event::emit;
use crate::time::Timestamp;

pub(super) const TABLE: &str = "oauth_grants";

/// How old `last_used_at` may get before a request updates it, so a busy client doesn't write
/// on every request.
const LAST_USED_RESOLUTION: SignedDuration = SignedDuration::from_mins(1);

/// A user's approval of a client. Every token of the client for this user and resource belongs to
/// it, so revoking the grant logs the client out.
///
/// ```no_run
/// use laravel::OrAbort;
/// use laravel::oauth::Grant;
/// # use laravel::auth::Authenticatable;
///
/// # async fn example<U: Authenticatable>(user: U, id: &str) -> laravel::Result<()> {
/// for grant in Grant::of(&user).await? {
///     println!("{} can use {}", grant.client.name, grant.resource);
/// }
///
/// Grant::find(&user, id).await?.or_abort(404)?.revoke().await?;
/// # Ok(()) }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Grant {
    /// The grant's ID.
    pub id: String,
    /// The app that the user approved.
    pub client: Client,
    /// What the client may use: the API's prefix, such as `/api`, or the path of a route outside
    /// it, such as `/mcp/orders`.
    pub resource: String,
    /// What the user has let the client do. A token may have fewer scopes.
    pub scopes: Scopes,
    /// When a token of this grant last authenticated a request, to the minute.
    pub last_used_at: Option<Timestamp>,
    /// When the user first approved the client.
    pub created_at: Timestamp,
    #[serde(skip)]
    pub(super) user_id: String,
}

impl Grant {
    /// The user's grants, newest first.
    ///
    /// # Errors
    ///
    /// Fails when the grants can't be read, or with a server error when `U` isn't the session
    /// guard's user type.
    pub async fn of<U: Authenticatable>(user: &U) -> Result<Vec<Self>> {
        let records = owned(user).await?.order_by(col("id").desc()).get::<Record>().await?;
        let ids: Vec<&str> = records.iter().map(|record| record.client_id.as_str()).collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let clients: HashMap<String, Client> = Client::query()
            .filter(col("id").is_in(ids))
            .get::<Client>()
            .await?
            .into_iter()
            .map(|client| (client.id.clone(), client))
            .collect();
        let server = Server::current()?;

        Ok(records
            .into_iter()
            .filter_map(|record| {
                let client = clients.get(&record.client_id)?.clone();
                Some(record.into_grant(client, &server))
            })
            .collect())
    }

    /// The user's grant with this ID, or `None` when the user has no such grant, such as when it
    /// belongs to another user.
    ///
    /// # Errors
    ///
    /// Fails as [`of`](Self::of) does.
    pub async fn find<U: Authenticatable>(user: &U, id: &str) -> Result<Option<Self>> {
        let record = owned(user).await?.filter(col("id").eq(id)).first::<Record>().await?;
        let Some(record) = record else {
            return Ok(None);
        };

        record.load().await
    }

    /// The user who approved the client, or `None` when the user was deleted. `U` is the session
    /// guard's user type.
    ///
    /// # Errors
    ///
    /// Fails when the user can't be loaded, or `U` isn't the session guard's user type.
    pub async fn user<U: Authenticatable>(&self) -> Result<Option<U>> {
        let definition = crate::resolve::<Registry>().await?.definition::<U>()?;
        let provider = (definition.provider)(super::services()?).await?;

        provider.find(&parse_id::<U>(&self.user_id)?).await
    }

    /// Revoke the grant and all its tokens. The client has to ask the user again.
    ///
    /// # Errors
    ///
    /// Fails when the grant can't be deleted.
    pub async fn revoke(&self) -> Result<()> {
        db::transaction(async |_| {
            // The client comes first, as in an approval, so the two can't deadlock...
            self.client.touch().await?;
            table().filter(col("id").eq(&self.id)).delete().await?;
            db::table(token::TABLE)
                .filter(col("grant_id").eq(&self.id))
                .delete()
                .await?;

            Ok(())
        })
        .await?;
        emit(GrantRevoked { grant: self.clone() }).await;

        Ok(())
    }
}

pub(super) fn table() -> Builder {
    // A replica may still have a grant its user just revoked...
    db::table(TABLE).use_write_connection()
}

async fn owned<U: Authenticatable>(user: &U) -> Result<Builder> {
    Ok(table().filter(col("user_id").eq(user_id(user).await?)))
}

/// The ID that the tables hold for the session guard's user.
pub(super) async fn user_id<U: Authenticatable>(user: &U) -> Result<String> {
    crate::resolve::<Registry>().await?.definition::<U>()?;

    id_string(&user.auth_id())
}

pub(super) struct Record {
    pub(super) id: String,
    pub(super) user_id: String,
    pub(super) client_id: String,
    pub(super) resource: TokenResource,
    pub(super) scopes: Vec<String>,
    last_used_at: Option<Timestamp>,
    created_at: Timestamp,
}

impl FromRow for Record {
    fn from_row(row: &Row) -> Result<Self> {
        Ok(Self {
            id: row.try_get("id")?,
            user_id: row.try_get("user_id")?,
            client_id: row.try_get("client_id")?,
            resource: parse_resource(&row.try_get::<String>("resource")?),
            scopes: serde_json::from_str(&row.try_get::<String>("scopes")?)?,
            last_used_at: row.try_get("last_used_at")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

impl Record {
    pub(super) async fn find(id: &str) -> Result<Option<Self>> {
        table().filter(col("id").eq(id)).first::<Self>().await
    }

    /// The grant, locked until the transaction ends. Its tokens change only while it's locked, so that
    /// revoking a login finds the tokens that another request is issuing to it.
    pub(super) async fn lock(id: &str) -> Result<Option<Self>> {
        table().filter(col("id").eq(id)).lock_for_update().first::<Self>().await
    }

    pub(super) async fn of(user_id: &str, client_id: &str, resource: &TokenResource) -> Result<Option<Self>> {
        Self::matching(user_id, client_id, resource).first::<Self>().await
    }

    fn matching(user_id: &str, client_id: &str, resource: &TokenResource) -> Builder {
        table()
            .filter(col("user_id").eq(user_id))
            .filter(col("client_id").eq(client_id))
            .filter(col("resource").eq(stored_resource(resource)))
    }

    /// Record that the user approved these scopes, in addition to the ones they approved before,
    /// and return whether this is their first approval.
    pub(super) async fn approve(
        user_id: &str,
        client_id: &str,
        resource: &TokenResource,
        scopes: &[String],
    ) -> Result<(Self, bool)> {
        let id = crate::str::ulid().to_string();
        let now = super::stored_now()?;
        // An upsert also locks a grant that exists, so nothing can delete it before the code is stored...
        table()
            .upsert(
                [values! {
                    id: &id,
                    user_id: user_id,
                    client_id: client_id,
                    resource: stored_resource(resource),
                    scopes: "[]",
                    created_at: now,
                    updated_at: now,
                }],
                ["user_id", "client_id", "resource"],
                ["updated_at"],
            )
            .await?;
        let mut grant = Self::matching(user_id, client_id, resource)
            .lock_for_update()
            .first::<Self>()
            .await?
            .ok_or_else(|| fail("the OAuth grant wasn't stored"))?;
        for scope in scopes {
            if !grant.scopes.contains(scope) {
                grant.scopes.push(scope.clone());
            }
        }
        table()
            .filter(col("id").eq(&grant.id))
            .update(values! { scopes: serde_json::to_string(&grant.scopes)? })
            .await?;

        let created = grant.id == id;

        Ok((grant, created))
    }

    pub(super) async fn load(self) -> Result<Option<Grant>> {
        let Some(client) = Client::find(&self.client_id).await? else {
            return Ok(None);
        };

        Ok(Some(self.into_grant(client, &*Server::current()?)))
    }

    pub(super) fn into_grant(self, client: Client, server: &Server) -> Grant {
        Grant {
            id: self.id,
            client,
            resource: server.path_of(&self.resource).to_owned(),
            scopes: self.scopes.into_iter().collect(),
            last_used_at: self.last_used_at,
            created_at: self.created_at,
            user_id: self.user_id,
        }
    }

    pub(super) async fn touch(&self, now: Timestamp) -> Result<()> {
        if self.last_used_at.is_some_and(|used| used + LAST_USED_RESOLUTION > now) {
            return Ok(());
        }
        table()
            .filter(col("id").eq(&self.id))
            .update(values! { last_used_at: now })
            .await?;

        Ok(())
    }
}

/// The API's prefix can change, so the table says `api` instead. A route's path starts with `/`.
fn stored_resource(resource: &TokenResource) -> &str {
    match resource {
        TokenResource::Api => "api",
        TokenResource::Route(path) => path,
    }
}

fn parse_resource(stored: &str) -> TokenResource {
    match stored {
        "api" => TokenResource::Api,
        path => TokenResource::Route(path.to_owned()),
    }
}
