//! Code that runs around every tool call of a server.

use std::fmt;

use axum::extract::FromRequestParts;
use futures_util::future::BoxFuture;
use http::request::Parts;
use rmcp::model::CallToolResult;
use serde_json::Value;

use crate::errors::panic;
use crate::{Error, Result};

/// The tool call that [middleware](super::Server::tool_middleware) wraps. Take it as an argument.
#[derive(Debug, Clone)]
pub struct ToolCall {
    pub(crate) name: String,
    pub(crate) arguments: Value,
    pub(crate) read_only: bool,
}

impl ToolCall {
    /// The tool's name, such as `current-weather`.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The arguments as the client sent them, which the tool hasn't validated yet.
    #[must_use]
    pub fn arguments(&self) -> &Value {
        &self.arguments
    }

    /// Whether the tool is marked `read_only`.
    #[must_use]
    pub fn read_only(&self) -> bool {
        self.read_only
    }
}

impl<S: Send + Sync> FromRequestParts<S> for ToolCall {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self> {
        parts
            .extensions
            .get::<Self>()
            .cloned()
            .ok_or_else(|| crate::error::fail("`mcp::ToolCall` only works in tool middleware"))
    }
}

/// The rest of a tool call's middleware, and the tool.
pub struct Next(pub(crate) BoxFuture<'static, Result<ToolResult>>);

impl Next {
    /// Runs the rest of the call.
    ///
    /// Code after this call runs however the tool ends, unless the client cancels.
    ///
    /// # Errors
    ///
    /// Returns the error from the remaining middleware or from the tool, before it becomes an
    /// `isError` result. Invalid input and a panic are errors too.
    pub async fn run(self) -> Result<ToolResult> {
        panic::catch(self.0).await
    }
}

impl fmt::Debug for Next {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Next")
    }
}

/// What a tool returned, as [`Next::run`] gives it to middleware.
#[derive(Debug, Clone)]
pub struct ToolResult(pub(crate) CallToolResult);

impl ToolResult {
    /// Whether the tool returned a [`Response::error`](super::Response::error).
    #[must_use]
    pub fn failed(&self) -> bool {
        self.0.is_error == Some(true)
    }

    /// Turns a [`Response::error`](super::Response::error) into an `Err`, so that a transaction
    /// around the call rolls back. The client still gets the tool's own result.
    ///
    /// # Errors
    ///
    /// Fails when the tool returned a [`Response::error`](super::Response::error).
    pub fn ensure_successful(self) -> Result<Self> {
        if self.failed() {
            return Err(ToolFailed(self.0).into());
        }

        Ok(self)
    }
}

/// A tool's `isError` result as an error, which becomes that result again.
#[derive(Debug)]
pub(crate) struct ToolFailed(pub(crate) CallToolResult);

impl fmt::Display for ToolFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the tool returned an error result")
    }
}

impl std::error::Error for ToolFailed {}
