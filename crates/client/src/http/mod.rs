//! The `laravel::http` module as this crate sees it: the HTTP client, and the HTTP types that the
//! core crate defines.

pub mod client;

pub use client::pending::provider_request;
pub use laravel_core::http::*;
