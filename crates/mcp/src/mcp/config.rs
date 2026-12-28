//! The `mcp` configuration section.

use crate::config::{__Builtin, Config, Section};

/// Who may call the application's MCP servers.
///
/// [`Mcp::from_env`] reads the section from the environment. Needs the `mcp` feature.
///
/// ```
/// use laravel::config::mcp::Mcp;
/// use laravel::config::{self, Env};
///
/// #[config::section]
/// fn mcp(env: &Env) -> Mcp {
///     Mcp {
///         allowed_origins: vec!["https://claude.ai".into()],
///         ..Mcp::from_env(env)
///     }
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Section)]
pub struct Mcp {
    /// The origins, separated by commas, that browsers may call the servers from, besides the
    /// application's own and localhost's. A `*` allows any origin.
    #[env("MCP_ALLOWED_ORIGINS", separator = ",")]
    pub allowed_origins: Vec<String>,
    /// The hosts, separated by commas, that requests may name in their `Host` header, besides the
    /// application's own and localhost's. The check stops DNS rebinding attacks on local servers.
    /// A `*` allows any host.
    #[env("MCP_ALLOWED_HOSTS", separator = ",")]
    pub allowed_hosts: Vec<String>,
}

impl __Builtin for Mcp {
    fn __assign(self, config: &mut Config) {
        config.set(self);
    }
}
