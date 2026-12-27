use std::fmt;
use std::future::{Future, IntoFuture};
use std::panic::Location;
use std::pin::Pin;

use ::url::{Host, Url};
use serde_json::{Map, Value, json};

use super::chrome::{Failure, color_scheme};
use super::city::City;
use super::device::Device;
use super::page::Page;
use super::server::{Browser, BrowserContext};
use super::site::{Site, is_within};
use super::steps::{Unrun, call};
use crate::foundation::Application;

/// A page to visit, from [`Application::visit`].
///
/// Its own methods set up this visit only, such as its user, cookies, or device, and apply to the
/// tabs that open later in it too. The steps of
/// [`InteractsWithBrowser`](super::InteractsWithBrowser) chain after them. Awaiting the chain opens
/// the page, runs the steps, and returns the [`Page`]:
///
/// ```no_run
/// # use laravel::testing::prelude::*;
/// # async fn test(app: Application) {
/// let page = app.visit("/").locale("pt-BR").in_dark_mode().assert_see("Bem-vindo").await;
/// # }
/// ```
#[must_use = "a visit does nothing unless awaited"]
pub struct PendingPage {
    pub(super) application: Application,
    url: String,
    host: Option<Host>,
    login: Option<Map<String, Value>>,
    cookies: Vec<(String, String)>,
    device: Option<Device>,
    is_dark: bool,
    geolocation: Option<(f64, f64)>,
    locale: Option<String>,
    timezone: Option<String>,
    user_agent: Option<String>,
    unrun: Unrun,
}

impl fmt::Debug for PendingPage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PendingPage")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

impl PendingPage {
    #[track_caller]
    pub(super) fn new(application: Application, url: &str) -> Self {
        Self {
            application,
            url: url.to_owned(),
            host: None,
            login: None,
            cookies: Vec::new(),
            device: None,
            is_dark: false,
            geolocation: None,
            locale: None,
            timezone: None,
            user_agent: None,
            unrun: Unrun::new(call("visit", &[url]), Location::caller()),
        }
    }

    /// Visit the page as a logged-in user.
    ///
    /// The first session that the browser starts holds the login, as with
    /// [`Auth::login`](crate::auth::Auth::login), so the user may log out in the browser. Each host
    /// has its own session, unless `SESSION_DOMAIN` covers them.
    ///
    /// # Panics
    ///
    /// Panics when the application has no encryption key, because the key signs the session's login.
    #[track_caller]
    pub fn acting_as<U: crate::auth::Authenticatable>(mut self, user: &U) -> Self {
        let encrypter = self
            .application
            .encrypter()
            .unwrap_or_else(|error| panic!("`acting_as` signs the user's session with `APP_KEY`: {error}"));
        let password = user.auth_password().map_or("", |hash| hash.as_str()).as_bytes();
        let stored = json!({
            "id": user.auth_id(),
            "fingerprint": crate::crypt::hmac::sign(encrypter.key(), [password]),
        });
        self.login = Some(Map::from_iter([("_auth.web".to_owned(), stored)]));
        self
    }

    /// Visit the page with a cookie that has a plain-text value.
    ///
    /// The browser keeps the cookie on the host that the visit opens on, or shares it with every
    /// host that `SESSION_DOMAIN` covers.
    ///
    /// The application reads the given value whether or not its middleware decrypts cookies, as with
    /// [`TestRequest::cookie`](crate::testing::TestRequest::cookie).
    pub fn cookie(mut self, name: &str, value: impl AsRef<str>) -> Self {
        self.cookies.push((name.to_owned(), value.as_ref().to_owned()));
        self
    }

    /// Open the visit's paths on `host` instead of `APP_URL`'s host, with the same scheme and port.
    ///
    /// The application answers there too, even when no domain route names the host:
    ///
    /// ```no_run
    /// # use laravel::testing::prelude::*;
    /// # async fn test(app: Application) {
    /// app.visit("/users").host("admin.example.com").assert_see("Users").await;
    /// # }
    /// ```
    ///
    /// # Panics
    ///
    /// Panics when `host` isn't a host name or an IP address, such as when it has a scheme or port.
    #[track_caller]
    pub fn host(mut self, host: &str) -> Self {
        let host =
            Host::parse(host).unwrap_or_else(|_| panic!("`{host}` isn't a valid host, such as `admin.example.com`"));
        self.host = Some(host);
        self
    }

    /// Visit the page on `device`, with its screen size, pixel ratio, touch, and mobile mode.
    ///
    /// The browser keeps its own user agent, unless [`user_agent`](Self::user_agent) chooses another.
    ///
    /// ```no_run
    /// # use laravel::testing::prelude::*;
    /// use laravel::testing::Device;
    ///
    /// # async fn test(app: Application) {
    /// app.visit("/").on(Device::IPhone15).assert_see("Menu").await;
    /// # }
    /// ```
    pub fn on(mut self, device: Device) -> Self {
        self.device = Some(device);
        self
    }

    /// Visit the page in dark mode, so `prefers-color-scheme: dark` matches from the first load.
    pub fn in_dark_mode(mut self) -> Self {
        self.is_dark = true;
        self
    }

    /// Visit the page from `city`, with its position, time zone, and language.
    ///
    /// To change one of them, call [`geolocation`](Self::geolocation), [`timezone`](Self::timezone), or
    /// [`locale`](Self::locale) after this method:
    ///
    /// ```no_run
    /// # use laravel::testing::prelude::*;
    /// use laravel::testing::City;
    ///
    /// # async fn test(app: Application) {
    /// app.visit("/stores").from(City::Tokyo).locale("en-US").assert_see("Shibuya").await;
    /// # }
    /// ```
    pub fn from(mut self, city: City) -> Self {
        self.geolocation = Some(city.position());
        self.timezone = Some(city.timezone().to_owned());
        self.locale = Some(city.locale().to_owned());
        self
    }

    /// Visit the page from the position at `latitude` and `longitude`, in degrees.
    ///
    /// The browser shares the position without asking the user, and denies it when the visit has
    /// none. Browsers share a position only over `https` or on `localhost` and its subdomains.
    pub fn geolocation(mut self, latitude: f64, longitude: f64) -> Self {
        self.geolocation = Some((latitude, longitude));
        self
    }

    /// Visit the page in the language `locale`, such as `pt-BR` or `pt_BR`, instead of `en-US`.
    ///
    /// The browser asks for this language in the `Accept-Language` header, and JavaScript formats
    /// numbers and dates for it.
    pub fn locale(mut self, locale: &str) -> Self {
        self.locale = Some(locale.replace('_', "-"));
        self
    }

    /// Visit the page in the time zone `timezone`, such as `Asia/Tokyo`, instead of `UTC`.
    ///
    /// The application's own time zone stays the same.
    ///
    /// # Panics
    ///
    /// Panics when `timezone` isn't the name of a time zone.
    #[track_caller]
    pub fn timezone(mut self, timezone: &str) -> Self {
        let known = jiff::tz::TimeZone::get(timezone)
            .unwrap_or_else(|_| panic!("`{timezone}` isn't a valid time zone, such as `Asia/Tokyo`"));
        self.timezone = known.iana_name().map(str::to_owned);
        self
    }

    /// Visit the page with `user_agent` as the browser's user agent, such as `Googlebot/2.1`.
    pub fn user_agent(mut self, user_agent: &str) -> Self {
        self.user_agent = Some(user_agent.to_owned());
        self
    }

    fn emulation(&self) -> Vec<(&'static str, Value)> {
        let mut emulation = Vec::new();
        if self.is_dark {
            emulation.push(("Emulation.setEmulatedMedia", color_scheme("dark")));
        }
        if let Some((latitude, longitude)) = self.geolocation {
            let position = json!({ "latitude": latitude, "longitude": longitude, "accuracy": 0 });
            emulation.push(("Emulation.setGeolocationOverride", position));
        }
        if let Some(timezone) = &self.timezone {
            emulation.push(("Emulation.setTimezoneOverride", json!({ "timezoneId": timezone })));
        }
        if let Some(locale) = &self.locale {
            emulation.push(("Emulation.setLocaleOverride", json!({ "locale": locale })));
        }
        if self.locale.is_some() || self.user_agent.is_some() {
            let mut agent = json!({ "userAgent": self.user_agent.as_deref().unwrap_or_default() });
            if let Some(locale) = &self.locale {
                agent["acceptLanguage"] = locale.as_str().into();
            }
            emulation.push(("Emulation.setUserAgentOverride", agent));
        }

        emulation
    }

    pub(super) async fn open(mut self) -> Page {
        let (title, location) = self.unrun.start();

        if let Err(error) = self.application.boot().await {
            panic!("{error}\n\nat {location}");
        }
        if let Err(problems) = self.application.check_auth_pages() {
            panic!("{problems}");
        }

        let site = Site::new(&self.application, self.host.as_ref());
        let url = site.resolve(&self.url);
        let page = Page {
            context: Browser::new_context(&self.application, site).await,
            application: self.application.clone(),
        };

        if let Err(failure) = self.load(&page.context, &url).await {
            page.fail(&title, location, failure).await;
        }

        page
    }

    async fn load(&self, context: &BrowserContext, url: &str) -> Result<(), Failure> {
        if let Some(login) = &self.login {
            context.login(login.clone());
        }

        let session_domain = self.application.config().session.domain.as_deref();
        let domain = session_domain.and_then(|domain| cookie_domain(domain, url));
        for (name, value) in &self.cookies {
            context.cookie(name, value, url, domain.as_deref()).await?;
        }

        if let Some(device) = self.device {
            context.driver.become_device(device).await?;
        }
        if self.geolocation.is_some() {
            context.driver.grant_geolocation().await?;
        }
        for (method, params) in self.emulation() {
            context.driver.emulate(method, params).await?;
        }

        context.driver.open(url).await
    }
}

fn cookie_domain(session_domain: &str, url: &str) -> Option<String> {
    let domain = session_domain.trim_start_matches('.').to_ascii_lowercase();
    let url = Url::parse(url).ok()?;

    is_within(url.domain()?, &domain).then(|| format!(".{domain}"))
}

impl IntoFuture for PendingPage {
    type Output = Page;
    type IntoFuture = Pin<Box<dyn Future<Output = Page> + Send>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.open())
    }
}
