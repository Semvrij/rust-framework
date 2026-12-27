//! Browser tests, which drive a real Chrome. `cargo test` skips them;
//! run them with `cargo test --test browser`.

mod support;

mod browser_acting_as;
#[cfg(feature = "database-sqlite")]
mod browser_application;
mod browser_assertions;
mod browser_attribute;
mod browser_crashes;
mod browser_hosts;
mod browser_inertia;
mod browser_interactions;
mod browser_urls;
mod browser_visits;
