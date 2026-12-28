//! Bearer tokens that something other than Laravel's personal access tokens issues, such as an
//! OAuth server.

use std::any::Any;
use std::fmt;
use std::sync::Arc;

use futures_util::future::BoxFuture;

use super::tokens::{self, Bearer, PersonalAccessToken};
use super::{Authenticatable, Provider, Scopes};
use crate::error::Result;

/// What a request's bearer token must be for: the API, or a route outside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenResource {
    /// Every route in the `api` group.
    Api,
    /// The route at this path, which is in no group. When the route has a domain, the host comes
    /// before the path, as in `api.example.com/orders`.
    Route(String),
}

/// Another issuer of bearer tokens for the session guard's users, such as an OAuth server. The
/// guard tries personal access tokens first.
pub trait BearerTokens: Send + Sync {
    /// The token's user, or `None` when the token isn't valid for the resource.
    fn authenticate<'a>(
        &'a self,
        token: &'a str,
        resource: &'a TokenResource,
    ) -> BoxFuture<'a, Result<Option<IssuedToken>>>;

    /// A parameter to add to the resource's `Bearer` challenge, such as `realm="orders"`.
    fn challenge(&self, resource: &TokenResource, scopes: &[String]) -> Option<String>;
}

/// A token that a [`BearerTokens`] issuer accepted.
#[derive(Clone)]
pub struct IssuedToken {
    /// The user's ID, as [`id_string`](super::id_string) writes it.
    pub user_id: String,
    pub scopes: Scopes,
    /// The issuer's own record of the token, which [`issued_token`](super::issued_token) returns.
    pub token: Arc<dyn Any + Send + Sync>,
}

impl fmt::Debug for IssuedToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IssuedToken")
            .field("user_id", &self.user_id)
            .field("scopes", &self.scopes)
            .finish_non_exhaustive()
    }
}

/// The bearer token that a request presented, with what's needed to check it later.
pub(super) struct Presented {
    pub(super) personal: Option<Bearer>,
    pub(super) issuer: Option<(Arc<dyn BearerTokens>, String, TokenResource)>,
}

pub(super) enum Accepted {
    Personal(PersonalAccessToken),
    Issued(IssuedToken),
}

impl Presented {
    pub(super) async fn authenticate<U: Authenticatable>(
        &self,
        provider: &dyn Provider<U>,
    ) -> Result<Option<(U, Accepted)>> {
        if let Some(bearer) = &self.personal
            && let Some((user, token)) = tokens::authenticate(provider, bearer).await?
        {
            return Ok(Some((user, Accepted::Personal(token))));
        }
        let Some((issuer, token, resource)) = &self.issuer else {
            return Ok(None);
        };
        let Some(issued) = issuer.authenticate(token, resource).await? else {
            return Ok(None);
        };
        let user = provider.find(&parse_id::<U>(&issued.user_id)?).await?;

        Ok(user.map(|user| (user, Accepted::Issued(issued))))
    }
}

/// The user ID that [`id_string`](super::id_string) wrote.
///
/// # Errors
///
/// Fails when `id` isn't an ID of `U`.
pub fn parse_id<U: Authenticatable>(id: &str) -> Result<U::Id> {
    serde_json::from_value(id.into())
        .or_else(|_| serde_json::from_str(id))
        .map_err(|error| {
            crate::error::fail(format!(
                "`{id}` isn't the ID of a `{}`: {error}",
                std::any::type_name::<U>()
            ))
        })
}
