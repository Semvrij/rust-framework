//! The `oauth` configuration section, which says how long tokens last and who can become a client.

use std::str::FromStr;

use crate::config::{__Builtin, Config, Section, UnknownValue, unknown_value};
use crate::time::ExactDuration;

/// How long OAuth tokens last, and which apps can become clients without your approval.
///
/// ```
/// use laravel::config::oauth::{OAuth, Registration};
/// use laravel::config::{self, Env};
///
/// #[config::section]
/// fn oauth(env: &Env) -> OAuth {
///     OAuth {
///         registration: Registration::Closed,
///         ..OAuth::from_env(env)
///     }
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Section)]
pub struct OAuth {
    /// How long an access token works, read from `OAUTH_ACCESS_TOKEN_TTL` in minutes. The default
    /// is an hour.
    #[env("OAUTH_ACCESS_TOKEN_TTL", minutes, default = 60)]
    pub access_token_ttl: ExactDuration,
    /// How long a client can go without refreshing its access token before the user has to log in
    /// again, read from `OAUTH_REFRESH_TOKEN_TTL` in minutes. The default is 30 days.
    #[env("OAUTH_REFRESH_TOKEN_TTL", minutes, default = 43_200)]
    pub refresh_token_ttl: ExactDuration,
    /// Which apps can become clients on their own, read from `OAUTH_REGISTRATION`.
    #[env("OAUTH_REGISTRATION", default = Registration::Open)]
    pub registration: Registration,
}

impl __Builtin for OAuth {
    fn __assign(self, config: &mut Config) {
        config.set(self);
    }
}

/// Which apps can become clients on their own. Apps that are already clients stay clients when this
/// changes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Registration {
    /// Any app, with a client ID metadata document or dynamic client registration.
    #[default]
    Open,
    /// Any app that publishes a client ID metadata document.
    Documents,
    /// Only the clients that you create.
    Closed,
}

impl FromStr for Registration {
    type Err = UnknownValue;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.to_ascii_lowercase().as_str() {
            "open" => Ok(Self::Open),
            "documents" => Ok(Self::Documents),
            "closed" => Ok(Self::Closed),
            _ => Err(unknown_value(value, "open, documents, closed")),
        }
    }
}
