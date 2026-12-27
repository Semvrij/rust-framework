use std::fmt;
use std::future::Future;
use std::panic::Location;
use std::sync::Arc;
use std::time::Duration;

use ::url::Url;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::action::Action;
use super::chrome::Failure;
use super::comparison::{parse_url, query_string_has, query_string_missing, same_value};
use super::driver;
use super::report::bullets;
use super::server::{BrowserContext, Interrupted};
use super::steps::{Answer, Kind, Step, call};
use crate::foundation::Application;

const TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(25);
/// What the page's script answers while a navigation goes on.
const LOADING: &str = "the page is still loading";

/// A page open in a browser, from awaiting [`Application::visit`].
///
/// The page keeps the cookies, storage, session, and tabs of its visit, apart from the test's other
/// pages.
///
/// Its steps, such as clicking a button or asserting that the page shows a text, come from
/// [`InteractsWithBrowser`](super::InteractsWithBrowser). They chain, and awaiting the chain runs
/// them in order. The page's own methods read a value from it:
///
/// ```no_run
/// # use laravel::testing::prelude::*;
/// # async fn test(app: Application) {
/// let page = app.visit("/cart").await;
///
/// page.click("Add to cart").assert_see_in("#cart", "1 item").await;
///
/// let total = page.text("#total").await;
/// # }
/// ```
pub struct Page {
    pub(super) application: Application,
    pub(super) context: Arc<BrowserContext>,
}

impl fmt::Debug for Page {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Page")
            .field("origin", &self.context.site.url.origin().ascii_serialization())
            .finish_non_exhaustive()
    }
}

/// Methods that read the page.
///
/// The methods that read an element wait up to 5 seconds for it to appear. Every method panics when
/// it can't read the page, with the same report as a failed step.
impl Page {
    /// The `textContent` of the first element matching `selector`.
    #[track_caller]
    pub fn text(&self, selector: &str) -> impl Future<Output = String> + Send + '_ {
        self.read_string(call("text", &[selector]), "text", json!([selector]))
    }

    /// The value of the field matching `selector`, or the text that a `contenteditable` element shows.
    #[track_caller]
    pub fn value(&self, selector: &str) -> impl Future<Output = String> + Send + '_ {
        self.read_string(call("value", &[selector]), "value", json!([selector]))
    }

    /// An attribute of the first element matching `selector`, or `None` when the attribute is missing.
    #[track_caller]
    pub fn attribute(&self, selector: &str, attribute: &str) -> impl Future<Output = Option<String>> + Send + '_ {
        let title = call("attribute", &[selector, attribute]);
        let read = self.read(title, "attribute", json!([selector, attribute]), Location::caller());

        async move { read.await.as_str().map(str::to_owned) }
    }

    /// The page's URL.
    #[track_caller]
    pub fn url(&self) -> impl Future<Output = String> + Send + '_ {
        self.read_string("url()".to_owned(), "url", json!([]))
    }

    /// The page's HTML, as the browser serializes it.
    #[track_caller]
    pub fn content(&self) -> impl Future<Output = String> + Send + '_ {
        self.read_string("content()".to_owned(), "content", json!([]))
    }

    /// Run JavaScript in the page once, and deserialize its value into a `T`.
    ///
    /// The script may be an expression, a function, or a body that starts with `return`. It may
    /// also be several statements, which return the value of the last one. When the value is a
    /// promise, this method waits for it to resolve.
    ///
    /// ```no_run
    /// # use laravel::testing::prelude::*;
    /// # async fn test(page: laravel::testing::Page) {
    /// let theme: String = page.script("localStorage.getItem('theme')").await;
    /// let items: Vec<String> = page.script("window.cart.items.map((item) => item.name)").await;
    /// # }
    /// ```
    ///
    /// To run a script only for what it does, use [`execute`](super::InteractsWithBrowser::execute).
    #[track_caller]
    pub fn script<T: DeserializeOwned>(&self, script: &str) -> impl Future<Output = T> + Send + '_ {
        let location = Location::caller();
        let title = call("script", &[script]);
        let source = script.to_owned();

        async move {
            let failure = match self.context.driver.script(&source).await {
                Ok(value) => match T::deserialize(&value) {
                    Ok(value) => return value,
                    Err(error) => format!(
                        "expected the script to return a `{}`, but it returned `{value}`: {error}",
                        std::any::type_name::<T>()
                    ),
                },
                Err(failure) => failure,
            };

            self.fail(&title, location, failure).await
        }
    }

    #[track_caller]
    fn read_string(
        &self,
        title: String,
        operation: &'static str,
        args: Value,
    ) -> impl Future<Output = String> + Send + '_ {
        let read = self.read(title, operation, args, Location::caller());

        async move { read.await.as_str().unwrap_or_default().to_owned() }
    }

    async fn read(
        &self,
        title: String,
        operation: &'static str,
        args: Value,
        location: &'static Location<'static>,
    ) -> Value {
        let deadline = Instant::now() + TIMEOUT;
        let driver = &self.context.driver;
        match retry(deadline, || driver.page(operation, &args)).await {
            Ok(value) => value,
            Err(failure) => self.fail(&title, location, failure).await,
        }
    }
}

impl Page {
    pub(super) async fn run_all(&self, steps: Vec<Step>) {
        for step in steps {
            if let Err(failure) = self.run(&step).await {
                self.fail(&step.title, step.location, failure).await;
            }
        }
    }

    async fn run(&self, step: &Step) -> Result<(), Failure> {
        let deadline = Instant::now() + TIMEOUT;
        let driver = &self.context.driver;

        match &step.kind {
            Kind::Check { operation, args } => retry(deadline, || driver.page(operation, args)).await.map(drop),
            Kind::Compare {
                part,
                comparison,
                expected,
            } => {
                retry(deadline, || async {
                    let actual = part.of(&driver.page(part.operation(), &json!([])).await?)?;

                    comparison.check(*part, &actual, expected)
                })
                .await
            }
            Kind::QueryStringHas { name, value } => {
                retry(deadline, || async {
                    query_string_has(&self.read_url().await?, name, value.as_deref())
                })
                .await
            }
            Kind::QueryStringMissing(name) => {
                retry(deadline, || async {
                    query_string_missing(&self.read_url().await?, name)
                })
                .await
            }
            Kind::Script { script, expected } => retry(deadline, || self.expect_script(script, expected)).await,
            Kind::Execute(script) => driver.execute(script).await,
            Kind::JavascriptErrors => expect_none("JavaScript errors", &driver.javascript_errors()),
            Kind::ConsoleLogs => expect_none("console messages", &driver.console_messages()),
            Kind::Act { selector, action } => self.act(&step.title, selector, action, deadline).await,
            Kind::Navigate(url) => driver.open(&self.context.site.resolve(url)).await,
            Kind::Back => self.traverse(-1, deadline).await,
            Kind::Forward => self.traverse(1, deadline).await,
            Kind::Refresh => driver.reload().await,
            Kind::Resize(width, height) => driver.resize(*width, *height).await,
            Kind::DialogOpened(message) => retry(deadline, || async { self.expect_dialog(message) }).await,
            Kind::AnswerDialog(answer) => self.answer_dialog(answer, deadline).await,
            Kind::HoldKey(key) => driver.hold(key).await,
            Kind::ReleaseKey => driver.release().await,
            Kind::SwitchTab(index) => self.switch_tab(*index, deadline).await,
            Kind::TabCount(expected) => retry(deadline, || async { self.expect_tabs(*expected) }).await,
            Kind::Wait(duration) => {
                tokio::time::sleep(*duration).await;

                Ok(())
            }
            Kind::Offline(is_offline) => driver.set_offline(*is_offline).await,
            Kind::NetworkIdle => {
                let started = Instant::now();

                retry(deadline, || async { driver.expect_idle(started) }).await
            }
        }
    }

    async fn read_url(&self) -> Result<Url, Failure> {
        parse_url(&self.context.driver.page("url", &json!([])).await?)
    }

    async fn expect_script(&self, script: &str, expected: &Value) -> Result<(), Failure> {
        let actual = self.context.driver.script(script).await?;
        if same_value(&actual, expected) {
            return Ok(());
        }

        Err(format!(
            "expected the script to return `{expected}`, but it returned `{actual}`"
        ))
    }

    fn expect_tabs(&self, expected: usize) -> Result<(), Failure> {
        let count = self.context.driver.tabs().len();
        if count == expected {
            return Ok(());
        }

        Err(format!("expected {}, but {}", tabs(expected), open_tabs(count)))
    }

    fn expect_dialog(&self, message: &str) -> Result<(), Failure> {
        match self.context.driver.dialog() {
            Some(dialog) if dialog.message == message => Ok(()),
            Some(dialog) => Err(format!(
                "expected a dialog that says `{message}`, but the open {} dialog says `{}`",
                dialog.kind, dialog.message
            )),
            None => Err(format!("expected a dialog that says `{message}`, but none is open")),
        }
    }

    async fn answer_dialog(&self, answer: &Answer, deadline: Instant) -> Result<(), Failure> {
        let driver = &self.context.driver;

        let dialog = retry(deadline, || async {
            match (driver.dialog(), answer) {
                (Some(dialog), Answer::AcceptPrompt(_)) if !dialog.is_prompt() => Err(format!(
                    "expected a prompt to type in, but the open dialog is a {}",
                    dialog.kind
                )),
                (Some(dialog), _) => Ok(dialog),
                (None, Answer::AcceptPrompt(_)) => {
                    Err("expected a prompt to type in, but no dialog is open".to_owned())
                }
                (None, _) => Err("expected a dialog to answer, but none is open".to_owned()),
            }
        })
        .await?;

        let text = match answer {
            Answer::AcceptPrompt(text) => Some(text.as_str()),
            Answer::Accept if dialog.is_prompt() => Some(dialog.default.as_str()),
            Answer::Accept | Answer::Dismiss => None,
        };
        let tab = driver.current_tab()?;
        driver.answer_dialog(!matches!(answer, Answer::Dismiss), text).await?;
        self.settle(deadline).await;

        if driver.dialog().is_some() {
            return Ok(());
        }
        let interrupted = self.context.interrupted().remove(&tab);
        let Some(Interrupted {
            title,
            selector,
            action,
        }) = interrupted
        else {
            return Ok(());
        };

        self.act(&title, &selector, &action, Instant::now() + TIMEOUT)
            .await
            .map_err(|failure| format!("the dialog interrupted `{title}`, which then failed: {failure}"))
    }

    async fn switch_tab(&self, index: usize, deadline: Instant) -> Result<(), Failure> {
        let driver = &self.context.driver;
        let id = retry(deadline, || async {
            let tabs = driver.tabs();

            tabs.get(index)
                .cloned()
                .ok_or_else(|| format!("expected a tab at index {index}, but {}", open_tabs(tabs.len())))
        })
        .await?;

        driver.switch_tab(&id).await
    }

    async fn act(&self, title: &str, selector: &str, action: &Action, deadline: Instant) -> Result<(), Failure> {
        action.validate()?;

        let has_run = if action.is_repeatable() {
            retry(deadline, || async {
                let Some(element) = self.locate(selector, action).await? else {
                    return Ok(false);
                };

                self.perform(action, &element, deadline).await.map(|()| true)
            })
            .await?
        } else {
            self.act_once(selector, action, deadline).await?
        };

        if !has_run {
            let interrupted = Interrupted {
                title: title.to_owned(),
                selector: selector.to_owned(),
                action: action.clone(),
            };
            let tab = self.context.driver.current_tab()?;
            self.context.interrupted().insert(tab, interrupted);

            return Ok(());
        }
        if action.may_navigate() {
            self.settle(deadline).await;
        }

        Ok(())
    }

    async fn act_once(&self, selector: &str, action: &Action, deadline: Instant) -> Result<bool, Failure> {
        loop {
            let Some(element) = retry(deadline, || self.locate(selector, action)).await? else {
                return Ok(false);
            };
            match self.perform(action, &element, deadline).await {
                Err(failure) if is_gone(&failure, &element) && Instant::now() < deadline => {}
                Err(failure) if is_missed(&failure) && Instant::now() < deadline => {
                    tokio::time::sleep(POLL_INTERVAL).await;
                }
                result => return result.map(|()| true),
            }
        }
    }

    async fn locate(&self, selector: &str, action: &Action) -> Result<Option<String>, Failure> {
        let value = match action {
            Action::Radio(value) => Some(value),
            Action::Check(value) | Action::Uncheck(value) => value.as_ref(),
            _ => None,
        };

        self.context
            .driver
            .locate(&json!([selector, value, action.needs(), action.target(), false]))
            .await
    }

    async fn perform(&self, action: &Action, element: &str, deadline: Instant) -> Result<(), Failure> {
        let driver = &self.context.driver;

        match action {
            Action::Click | Action::Press | Action::Radio(_) => driver.click(element, "left").await,
            Action::DoubleClick => driver.double_click(element).await,
            Action::RightClick => driver.click(element, "right").await,
            Action::MiddleClick => driver.click(element, "middle").await,
            Action::ClickAt(x, y) => driver.click_at(element, *x, *y).await,
            Action::Fill(value) => driver.fill(element, value).await,
            Action::Append(value) if driver.page("isRichText", &json!([element])).await? == Value::Bool(true) => {
                driver.page("caretToEnd", &json!([element])).await?;

                driver.insert(value).await
            }
            Action::Append(value) => {
                let current = driver.page("value", &json!([element])).await?;
                let value = format!("{}{value}", current.as_str().unwrap_or_default());

                driver.fill(element, &value).await
            }
            Action::TypeSlowly(value, delay) => {
                driver.page("caretToEnd", &json!([element])).await?;
                for (index, character) in value.chars().enumerate() {
                    if index > 0 {
                        tokio::time::sleep(*delay).await;
                    }
                    driver.press(character.encode_utf8(&mut [0; 4])).await?;
                }

                Ok(())
            }
            Action::Select(options) => driver.select(element, options).await,
            Action::Check(_) => driver.set_checked(element, true).await,
            Action::Uncheck(_) => driver.set_checked(element, false).await,
            Action::Attach(paths) => driver.upload(element, paths).await,
            Action::Hover => driver.hover(element).await,
            Action::Drag(to) => {
                let args = json!([to, null, "visible", "element", true]);
                let to = retry(deadline, || driver.page("locate", &args)).await?;

                driver.drag(element, to.as_str().unwrap_or_default()).await
            }
            Action::Keys(keys) => {
                for key in keys {
                    driver.press(key).await?;
                }

                Ok(())
            }
        }
    }

    async fn traverse(&self, delta: i32, deadline: Instant) -> Result<(), Failure> {
        if self.go(delta, deadline).await?
            && delta < 0
            && self.context.driver.eval("location.href").await? == "about:blank"
        {
            self.go(1, deadline).await?;
        }

        Ok(())
    }

    async fn go(&self, delta: i32, deadline: Instant) -> Result<bool, Failure> {
        let driver = &self.context.driver;
        if !driver.has_history(delta).await? {
            return Ok(false);
        }
        let going = driver.page("traverse", &json!([delta])).await?;
        if going.is_null() {
            return Ok(false);
        }

        let stays_on_origin = going[0] == Value::Bool(true);
        match retry(deadline, || driver.page("traversed", &going)).await {
            // The next step waits for a slow page or answers a dialog, as after a click. An entry of
            // another origin may not exist, and the page can't tell...
            Err(failure) if stays_on_origin && failure != LOADING && driver.dialog().is_none() => Err(failure),
            _ => Ok(!stays_on_origin),
        }
    }

    async fn settle(&self, deadline: Instant) {
        let driver = &self.context.driver;
        let args = json!([]);

        let _ = retry(deadline, || async {
            let pending = driver.page("settled", &args).await?;
            let Some(since) = pending.as_f64() else {
                return Ok(());
            };
            if driver.has_dropped_navigation_since(since) {
                return driver.page("dropped", &args).await.map(drop);
            }

            Err("the page is still navigating".to_owned())
        })
        .await;
    }
}

async fn retry<T, F, Fut>(deadline: Instant, mut attempt: F) -> Result<T, Failure>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, Failure>>,
{
    loop {
        match attempt().await {
            Ok(value) => return Ok(value),
            Err(failure) => {
                if driver::is_stuck(&failure) || Instant::now() >= deadline {
                    return Err(failure);
                }

                tokio::time::sleep(POLL_INTERVAL).await;
            }
        }
    }
}

fn is_gone(failure: &str, element: &str) -> bool {
    failure.starts_with(&format!("no element matches `{element}`"))
}

fn is_missed(failure: &str) -> bool {
    failure.starts_with("a click would miss the element")
}

fn tabs(count: usize) -> String {
    format!("{count} tab{}", if count == 1 { "" } else { "s" })
}

fn open_tabs(count: usize) -> String {
    format!("{} {} open", tabs(count), if count == 1 { "is" } else { "are" })
}

fn expect_none(what: &str, found: &[String]) -> Result<(), Failure> {
    if found.is_empty() {
        return Ok(());
    }

    Err(format!(
        "expected no {what}, but found {}:{}",
        found.len(),
        bullets(found)
    ))
}
