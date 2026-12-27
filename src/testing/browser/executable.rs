use std::path::PathBuf;
use std::sync::OnceLock;

use serde_json::Value;

use super::chrome::Failure;

// The testing guide and the CI workflow name these versions too...
const CHROME_VERSION: &str = "159.0.8154.112";
const CHROME_MINIMUM: &str = "159";
const PUPPETEER_BROWSERS_VERSION: &str = "3.3.3";
const BROWSERS: &str = ".laravel/browsers";

#[derive(Debug)]
pub(super) struct Executable {
    pub(super) path: PathBuf,
    product: Product,
}

impl Executable {
    pub(super) fn find() -> &'static Self {
        static FOUND: OnceLock<Executable> = OnceLock::new();

        FOUND.get_or_init(|| {
            let product = if flag("BROWSER_HEADED") {
                Product::Chrome
            } else {
                Product::HeadlessShell
            };
            let path = product.configured().or_else(|| product.installed()).unwrap_or_else(|| {
                panic!(
                    "browser tests need {}, which isn't installed in `~/{BROWSERS}/{}`. {}",
                    product.name(),
                    product.id(),
                    product.install("it")
                )
            });

            Self { path, product }
        })
    }

    pub(super) fn is_headless(&self) -> bool {
        self.product == Product::HeadlessShell
    }

    pub(super) fn check_version(&self, product: &Value) -> Result<(), Failure> {
        let version = product
            .as_str()
            .and_then(|product| product.split('/').nth(1))
            .unwrap_or_default();
        if parse_version(version) >= parse_version(CHROME_MINIMUM) {
            return Ok(());
        }

        Err(format!(
            "browser tests need {} {CHROME_MINIMUM} or newer, but `{}` is `{version}`. {}",
            self.product.name(),
            self.path.display(),
            self.product.install("a newer one")
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Product {
    HeadlessShell,
    Chrome,
}

impl Product {
    const fn name(self) -> &'static str {
        match self {
            Self::HeadlessShell => "Chrome headless shell",
            Self::Chrome => "Chrome",
        }
    }

    const fn id(self) -> &'static str {
        match self {
            Self::HeadlessShell => "chrome-headless-shell",
            Self::Chrome => "chrome",
        }
    }

    fn configured(self) -> Option<PathBuf> {
        std::env::var_os("BROWSER_EXECUTABLE_PATH")
            .filter(|path| self == Self::HeadlessShell && !path.is_empty())
            .map(PathBuf::from)
    }

    fn installed(self) -> Option<PathBuf> {
        let binary = if cfg!(target_os = "macos") && self == Self::Chrome {
            "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing".to_owned()
        } else {
            format!("{}{}", self.id(), std::env::consts::EXE_SUFFIX)
        };

        std::fs::read_dir(std::env::home_dir()?.join(BROWSERS).join(self.id()))
            .ok()?
            .flatten()
            .filter_map(|install| {
                let name = install.file_name().to_string_lossy().into_owned();
                let version = parse_version(name.rsplit('-').next()?);
                let executable = std::fs::read_dir(install.path())
                    .ok()?
                    .flatten()
                    .map(|platform| platform.path().join(&binary))
                    .find(|executable| executable.is_file())?;

                Some((version, executable))
            })
            .max_by(|(a, _), (b, _)| a.cmp(b))
            .map(|(_, executable)| executable)
    }

    fn install(self, what: &str) -> String {
        let alternative = match self {
            Self::HeadlessShell => ", or set `BROWSER_EXECUTABLE_PATH` to one",
            Self::Chrome => "",
        };

        format!(
            "Install {what} with `npx @puppeteer/browsers@{PUPPETEER_BROWSERS_VERSION} install {}@{CHROME_VERSION} --path \"{}\"`{alternative}",
            self.id(),
            std::env::home_dir().unwrap_or_default().join(BROWSERS).display()
        )
    }
}

pub(super) fn flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| matches!(value.trim().to_ascii_lowercase().as_str(), "true" | "1"))
}

fn parse_version(version: &str) -> Vec<u64> {
    version.split('.').map(|part| part.parse().unwrap_or(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_below_the_minimum_is_refused() {
        let executable = Executable {
            path: "chrome-headless-shell".into(),
            product: Product::HeadlessShell,
        };
        let check = |version: &str| executable.check_version(&format!("HeadlessChrome/{version}").into());

        for version in [CHROME_VERSION, "159.0.0.0", "160.0.1.2", "1000.0"] {
            assert_eq!(check(version), Ok(()), "{version}");
        }
        for version in ["158.9.9999.999", "99.0", ""] {
            assert!(check(version).is_err(), "{version}");
        }
    }
}
