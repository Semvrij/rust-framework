use std::fmt::Write as _;
use std::io::Write as _;
use std::panic::Location;
use std::path::{Path, PathBuf};
use std::time::Duration;

use md5::{Digest as _, Md5};

use super::chrome::Failure;
use super::driver;
use super::executable::flag;
use super::page::Page;

const SCREENSHOT_LIFETIME: Duration = Duration::from_hours(7 * 24);

const PAGE: &str = "({ url: location.href, title: Reflect.get(Document.prototype, 'title', document) })";

impl Page {
    pub(super) async fn fail(&self, title: &str, location: &'static Location<'static>, failure: Failure) -> ! {
        let report = self.report(title, &failure).await;

        if flag("BROWSER_PAUSE_ON_FAILURE") {
            let mut stderr = std::io::stderr();
            let _ = write!(
                stderr,
                "\n{report}\n\nat {location}\n\nThe browser stays open. Press Enter to continue...\n"
            );
            let _ = stderr.flush();
            let _ = tokio::task::spawn_blocking(|| std::io::stdin().read_line(&mut String::new())).await;
        }

        panic!("{report}\n\nat {location}");
    }

    async fn report(&self, title: &str, failure: &str) -> String {
        let driver = &self.context.driver;
        let mut report = format!("the browser step `{title}` failed: {failure}\n");

        let mut is_stuck = driver::is_stuck(failure);
        if !is_stuck {
            match driver.eval(PAGE).await {
                Ok(page) => {
                    let _ = write!(report, "\nPage: {}", page["url"].as_str().unwrap_or_default());
                    if let Some(title) = page["title"].as_str().filter(|title| !title.is_empty()) {
                        let _ = write!(report, " ({title})");
                    }
                }
                Err(failure) => is_stuck = driver::is_stuck(&failure),
            }
        }

        let mut reported: Vec<String> = self
            .context
            .reports()
            .iter()
            .map(|error| format!("{error:#}"))
            .collect();
        reported.dedup();
        for (heading, items) in [
            ("Console messages", driver.console_messages()),
            ("JavaScript errors", driver.javascript_errors()),
            ("Errors the application reported", reported),
        ] {
            if !items.is_empty() {
                let _ = write!(report, "\n{heading}:{}", bullets(&items));
            }
        }

        if is_stuck {
            return report;
        }

        let directory = screenshot_directory(&self.application.config().app.base_path);
        remove_old_screenshots(&directory);
        let _ = std::fs::create_dir_all(&directory);
        let screenshot = screenshot_path(&directory);
        if driver.screenshot(&screenshot).await.is_ok() {
            let _ = write!(report, "\nScreenshot: {}", screenshot.display());
        }

        report
    }
}

pub(super) fn bullets(items: &[String]) -> String {
    items.iter().fold(String::new(), |mut list, item| {
        list.push_str("\n  - ");
        list.push_str(&item.replace('\n', "\n    "));
        list
    })
}

fn screenshot_directory(project: &Path) -> PathBuf {
    let project = std::path::absolute(project).unwrap_or_else(|_| project.to_owned());
    let hash = hex::encode(Md5::digest(project.as_os_str().as_encoded_bytes()));

    super::directory().join("screenshots").join(hash)
}

fn screenshot_path(directory: &Path) -> PathBuf {
    let thread = std::thread::current();
    let test = thread.name().unwrap_or("browser-test");
    let name = format!("{}::{test}", test_binary())
        .replace(|character: char| !character.is_alphanumeric() && character != '_', "-");

    directory.join(format!("{name}.png"))
}

fn test_binary() -> String {
    let path = std::env::current_exe().unwrap_or_default();
    let name = path.file_stem().unwrap_or_default().to_string_lossy();

    name.rsplit_once('-')
        .map_or(&*name, |(name, _cargo_hash)| name)
        .to_owned()
}

pub(super) fn remove_last_screenshot(project: &Path) {
    let _ = std::fs::remove_file(screenshot_path(&screenshot_directory(project)));
}

fn remove_old_screenshots(directory: &Path) {
    for file in std::fs::read_dir(directory).into_iter().flatten().flatten() {
        let age = file
            .metadata()
            .and_then(|metadata| metadata.modified())
            .map(|modified| modified.elapsed());
        let is_old = matches!(age, Ok(Ok(age)) if age > SCREENSHOT_LIFETIME);

        if is_old && file.path().extension().is_some_and(|extension| extension == "png") {
            let _ = std::fs::remove_file(file.path());
        }
    }
}
