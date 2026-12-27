mod action;
mod assets;
mod chrome;
mod city;
mod comparison;
mod device;
mod driver;
mod executable;
mod interacts_with_browser;
mod keyboard;
mod page;
mod pending_page;
mod proxy;
mod report;
mod server;
mod site;
mod slot;
mod steps;
mod values;
mod visit;

use std::path::PathBuf;

pub use self::city::City;
pub use self::device::Device;
pub use self::interacts_with_browser::InteractsWithBrowser;
pub use self::page::Page;
pub use self::pending_page::PendingPage;
pub use self::steps::Steps;
pub use self::values::{IntoField, IntoValues};
use crate::foundation::Application;

const DIRECTORY: &str = ".laravel/browser-tests";

/// A method that opens the application in a real browser, so a test can use it as a person would.
///
/// ```no_run
/// use laravel::testing::prelude::*;
///
/// # async fn test(app: Application) {
/// app.visit("/login")
///     .fill("email", "taylor@example.com")
///     .fill("password", "password")
///     .press("Sign in")
///     .assert_path_is("/dashboard")
///     .assert_see("Welcome back")
///     .await;
/// # }
/// ```
impl Application {
    /// Visit a page of the application in a browser.
    ///
    /// Awaiting the visit starts a browser, opens the page, and runs the steps that follow. A path
    /// opens at `APP_URL`. The test's own application answers there, on its subdomains, and on the
    /// [domains](crate::routing::Router::domain) of its routes, so the browser sees the rows that the
    /// test created, the fakes that it swapped in, and its clock. A URL on one of these hosts needs no
    /// scheme, as in `visit("admin.example.com/users")`. Requests to other servers, such as Vite's,
    /// reach the real ones.
    ///
    /// Each visit acts as a new person, with its own cookies, storage, session, and tabs. Only the
    /// clipboard is shared. To take the same person to another page, use
    /// [`navigate`](InteractsWithBrowser::navigate).
    ///
    /// Browser tests need Chrome headless shell. To install it, check out the
    /// [testing guide](https://github.com/laravel/rust-framework/blob/0.x/docs/testing.md#browser-installation).
    ///
    /// # Panics
    ///
    /// Awaiting the visit, or the steps that follow it, panics when the application fails to
    /// boot, or when the browser can't start or open the page.
    #[track_caller]
    pub fn visit(&self, url: impl AsRef<str>) -> PendingPage {
        PendingPage::new(self.clone(), url.as_ref())
    }
}

fn directory() -> PathBuf {
    let Some(home) = std::env::home_dir() else {
        panic!("browser tests keep their files in the home directory, which this user doesn't have")
    };
    let directory = home.join(DIRECTORY);

    // Only the user may write here, since someone else could plant links in a shared directory...
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(&directory).unwrap_or_else(|error| {
        panic!(
            "the browser tests' directory `{}` couldn't be created: {error}",
            directory.display()
        )
    });

    directory
}
