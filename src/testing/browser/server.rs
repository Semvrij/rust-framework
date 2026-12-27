use std::collections::HashMap;
use std::convert::Infallible;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axum::body::Body;
use axum::response::Response;
use http::header;
use serde_json::{Map, Value};
use tokio::net::TcpListener;
use tokio::task::AbortHandle;
use tower::ServiceExt;

use super::action::Action;
use super::assets::Assets;
use super::chrome::Failure;
use super::driver::Driver;
use super::proxy::Proxy;
use super::report::remove_last_screenshot;
use super::site::Site;
use super::slot::{Slot, TestSlot};
use crate::Error;
use crate::cookie::PlaintextCookies;
use crate::errors::{Handled, HideErrorDetails, RecordReports};
use crate::foundation::Application;
use crate::session::SessionSeed;

#[derive(Debug)]
pub(super) struct Browser {
    slot: Arc<TestSlot>,
    /// The contexts of the open pages. The next visit closes those whose page the test dropped.
    contexts: Mutex<Vec<Arc<BrowserContext>>>,
}

impl Browser {
    pub(super) async fn new_context(application: &Application, site: Site) -> Arc<BrowserContext> {
        let browser = Self::of(application);
        let slot = browser
            .slot
            .get_or_init(|| async {
                remove_last_screenshot(&application.config().app.base_path);

                Arc::new(Slot::lease().await)
            })
            .await;
        drop(browser.take_unused());

        let context = Arc::new(BrowserContext::start(application, site, Arc::clone(slot)).await);
        browser.contexts().push(Arc::clone(&context));

        context
    }

    fn of(application: &Application) -> Arc<Self> {
        static ADDING: Mutex<()> = Mutex::new(());

        let _adding = ADDING.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(browser) = application.services().built::<Self>() {
            return browser;
        }

        let browser = Arc::new(Self {
            slot: Slot::of_test(),
            contexts: Mutex::default(),
        });
        application.services().insert(Arc::clone(&browser));

        browser
    }

    fn take_unused(&self) -> Vec<Arc<BrowserContext>> {
        self.contexts()
            .extract_if(.., |context| Arc::strong_count(context) == 1)
            .collect()
    }

    fn contexts(&self) -> MutexGuard<'_, Vec<Arc<BrowserContext>>> {
        self.contexts.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Debug)]
pub(super) struct Interrupted {
    pub(super) title: String,
    pub(super) selector: String,
    pub(super) action: Action,
}

#[derive(Debug)]
pub(super) struct BrowserContext {
    pub(super) driver: Arc<Driver>,
    pub(super) site: Site,
    interrupted: Mutex<HashMap<String, Interrupted>>,
    served: Arc<Served>,
    proxy: AbortHandle,
    _slot: Arc<Slot>,
}

impl BrowserContext {
    async fn start(application: &Application, site: Site, slot: Arc<Slot>) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap_or_else(|error| panic!("the browser test server couldn't bind a port: {error}"));
        let address = listener.local_addr().expect("a bound listener has an address");
        let driver = Driver::launch(slot.number, slot.executable, address)
            .await
            .map(Arc::new)
            .unwrap_or_else(|failure| panic!("the browser couldn't start: {failure}"));

        let served = Arc::new(Served::default());
        let proxy = Proxy::new(
            site.clone(),
            router(application, Arc::clone(&served)),
            Arc::downgrade(&driver),
        );
        let proxy = tokio::spawn(proxy.run(listener)).abort_handle();

        Self {
            driver,
            site,
            interrupted: Mutex::default(),
            served,
            proxy,
            _slot: slot,
        }
    }

    pub(super) fn interrupted(&self) -> MutexGuard<'_, HashMap<String, Interrupted>> {
        self.interrupted.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn login(&self, session: Map<String, Value>) {
        *self.served.login() = Some(session);
    }

    pub(super) async fn cookie(&self, name: &str, value: &str, url: &str, domain: Option<&str>) -> Result<(), Failure> {
        // The `cookie` crate encodes only whole cookies, so take the value from one...
        let encoded = cookie::Cookie::new(name, value).encoded().to_string();
        let encoded = encoded.split_once('=').map_or("", |(_, value)| value);

        self.driver.set_cookie(name, encoded, url, domain).await?;
        self.served.cookies().push((name.to_owned(), value.to_owned()));

        Ok(())
    }

    pub(super) fn reports(&self) -> Vec<Arc<Error>> {
        self.served.reports().clone()
    }
}

impl Drop for BrowserContext {
    fn drop(&mut self) {
        self.proxy.abort();
    }
}

#[derive(Debug, Default)]
struct Served {
    login: Mutex<Option<Map<String, Value>>>,
    cookies: Mutex<Vec<(String, String)>>,
    reports: RecordReports,
}

impl Served {
    fn login(&self) -> MutexGuard<'_, Option<Map<String, Value>>> {
        self.login.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn cookies(&self) -> MutexGuard<'_, Vec<(String, String)>> {
        self.cookies.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn reports(&self) -> MutexGuard<'_, Vec<Arc<Error>>> {
        self.reports.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn answer(
        self: Arc<Self>,
        router: axum::Router,
        mut request: http::Request<Body>,
        session_cookie: String,
        assets: Assets,
    ) -> Response {
        // The session keeps the user from here on, so logging out works...
        let is_secure = request.uri().scheme_str() == Some("https");
        let has_session = request
            .headers()
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|cookies| cookies.to_str().ok())
            .flat_map(|cookies| cookies.split("; "))
            .any(|cookie| cookie.starts_with(&session_cookie));
        if has_session {
            *self.login() = None;
        }

        let are_built = assets.are_built();
        if assets.are_hot() {
            // The assets of a compressed page couldn't be changed...
            request.headers_mut().remove(header::ACCEPT_ENCODING);
        }

        let extensions = request.extensions_mut();
        extensions.insert(self.reports.clone());
        extensions.insert(HideErrorDetails);
        let cookies = self.cookies().clone();
        if !cookies.is_empty() {
            extensions.insert(PlaintextCookies(cookies));
        }

        let login = self.login().clone();
        let logs_in = login.is_some();
        if let Some(login) = login {
            extensions.insert(SessionSeed(login));
        }

        let response = router.oneshot(request).await.unwrap_or_else(|never| match never {});
        if let Some(handled) = response
            .extensions()
            .get::<Handled>()
            .filter(|handled| handled.reported)
        {
            self.reports().push(Arc::clone(&handled.error));
        }

        let started = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|cookie| cookie.to_str().ok())
            .any(|cookie| cookie.starts_with(&session_cookie) && (is_secure || !cookie.contains("; Secure")));
        if started && logs_in {
            *self.login() = None;
        }

        if are_built {
            return response;
        }

        let (response, missing) = assets.apply(response).await;
        self.reports().extend(missing.map(Arc::new));

        response
    }
}

fn router(application: &Application, served: Arc<Served>) -> axum::Router {
    let inner = application.router().clone();
    let session_cookie = format!("{}=", application.config().session.cookie);
    let assets = Assets::new(application.config());

    axum::Router::new().fallback_service(tower::service_fn(move |request: http::Request<Body>| {
        let answer = Arc::clone(&served).answer(inner.clone(), request, session_cookie.clone(), assets.clone());

        async {
            // The test's runtime owns the task, so whatever still runs stops before the next test starts...
            match tokio::spawn(answer).await {
                Ok(response) => Ok::<_, Infallible>(response),
                Err(error) => match error.try_into_panic() {
                    Ok(panic) => std::panic::resume_unwind(panic),
                    // The runtime is stopping, and this task stops with it...
                    Err(_) => std::future::pending().await,
                },
            }
        }
    }))
}
