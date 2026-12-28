use std::collections::HashMap;
use std::fmt;
use std::sync::{Mutex, PoisonError};

use serde_json::Value;

use crate::context::{Context, Internals as _};
use crate::testing::fake_stack::{FakeGuard, FakeStack};

/// Replaces clients' metadata documents in tests, so that nothing is fetched. Everything else works
/// as it does for real clients.
///
/// ```no_run
/// use laravel::oauth;
/// use serde_json::json;
///
/// const CLAUDE: &str = "https://claude.ai/oauth/mcp-client.json";
///
/// let _oauth = oauth::fake().client(CLAUDE, json!({
///     "client_name": "Claude",
///     "redirect_uris": ["https://claude.ai/api/mcp/auth_callback"],
/// }));
/// ```
///
/// The fake stays active while you hold the handle.
///
/// # Panics
///
/// Panics outside an application context.
#[track_caller]
pub fn fake() -> OAuthFake {
    OAuthFake(Context::expect("laravel::oauth::fake()").part::<Fakes>().0.push())
}

/// An active OAuth fake. [`fake()`] returns one.
#[must_use = "bind the OAuth fake to a name, as in `let _oauth = oauth::fake();`, because dropping it fetches real documents again"]
pub struct OAuthFake(FakeGuard<Documents>);

impl OAuthFake {
    /// Serve this metadata document at `url`. A document without a `client_id` gets the URL.
    ///
    /// # Panics
    ///
    /// Panics when the document isn't a JSON object.
    #[track_caller]
    pub fn client(self, url: &str, mut document: Value) -> Self {
        document
            .as_object_mut()
            .expect("a client metadata document is a JSON object")
            .entry("client_id")
            .or_insert_with(|| url.into());
        self.0
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(url.to_owned(), document);
        self
    }
}

impl fmt::Debug for OAuthFake {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthFake").finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
pub(super) struct Documents(Mutex<HashMap<String, Value>>);

/// The application's active fakes.
#[doc(hidden)]
#[derive(Debug, Default)]
pub struct Fakes(FakeStack<Documents>);

impl Fakes {
    #[must_use]
    pub fn document(&self, url: &str) -> Option<Value> {
        self.0
            .active()?
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(url)
            .cloned()
    }
}
