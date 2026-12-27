use std::fmt::Debug;
use std::future::{Future, IntoFuture};
use std::panic::Location;
use std::pin::Pin;
use std::time::Duration;

use serde_json::Value;

use super::action::Action;
use super::comparison::{Comparison, Part};
use super::page::Page;
use super::pending_page::PendingPage;
use crate::foundation::Application;
use crate::str::Str as _;

const ARGUMENT_LIMIT: usize = 60;

/// Steps queued on a page, from the methods of [`InteractsWithBrowser`](super::InteractsWithBrowser).
///
/// Awaiting the steps runs them in order and returns the page. Steps that follow
/// [`Application::visit`] run once the page is open.
///
/// # Panics
///
/// Awaiting the steps panics on the first one that fails. The message names the step, says why it
/// failed, and describes the page:
///
/// - The page's URL and title.
/// - The page's console messages and JavaScript errors.
/// - The errors that the application reported while it served the browser.
/// - The path of a screenshot.
///
/// Dropping a visit or steps that never ran also panics, so a forgotten `.await` fails the test.
#[derive(Debug)]
#[must_use = "steps do nothing unless awaited"]
pub struct Steps<T> {
    on: T,
    steps: Vec<Step>,
    unrun: Unrun,
}

impl<T> Steps<T> {
    fn new(on: T, first: Step) -> Self {
        Self {
            on,
            unrun: Unrun::new(first.title.clone(), first.location),
            steps: vec![first],
        }
    }
}

impl IntoFuture for Steps<PendingPage> {
    type Output = Page;
    type IntoFuture = Pin<Box<dyn Future<Output = Page> + Send>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let Self { on, steps, mut unrun } = self;
            let page = on.open().await;
            unrun.start();
            page.run_all(steps).await;

            page
        })
    }
}

impl<'a> IntoFuture for Steps<&'a Page> {
    type Output = &'a Page;
    type IntoFuture = Pin<Box<dyn Future<Output = &'a Page> + Send + 'a>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let Self { on, steps, mut unrun } = self;
            unrun.start();
            on.run_all(steps).await;

            on
        })
    }
}

#[derive(Debug)]
pub(super) struct Unrun(Option<(String, &'static Location<'static>)>);

impl Unrun {
    pub(super) fn new(title: String, location: &'static Location<'static>) -> Self {
        Self(Some((title, location)))
    }

    pub(super) fn start(&mut self) -> (String, &'static Location<'static>) {
        self.0.take().expect("a visit or a step should start once")
    }
}

impl Drop for Unrun {
    fn drop(&mut self) {
        if let Some((title, location)) = &self.0
            && !std::thread::panicking()
        {
            panic!(
                "the browser step `{title}` never ran: await the page to run its steps, as in `page.assert_see(\"Saved\").await`. An error that a `?` returned before the `.await` is lost, so run what can fail before the visit\n\nat {location}"
            );
        }
    }
}

#[derive(Debug)]
pub struct Step {
    pub(super) title: String,
    pub(super) location: &'static Location<'static>,
    pub(super) kind: Kind,
}

#[derive(Debug)]
pub(super) enum Kind {
    Check {
        operation: &'static str,
        args: Value,
    },
    Compare {
        part: Part,
        comparison: Comparison,
        expected: String,
    },
    QueryStringHas {
        name: String,
        value: Option<String>,
    },
    QueryStringMissing(String),
    Script {
        script: String,
        expected: Value,
    },
    Execute(String),
    JavascriptErrors,
    ConsoleLogs,
    Act {
        selector: String,
        action: Action,
    },
    Navigate(String),
    Back,
    Forward,
    Refresh,
    Resize(u32, u32),
    DialogOpened(String),
    AnswerDialog(Answer),
    HoldKey(String),
    ReleaseKey,
    SwitchTab(usize),
    TabCount(usize),
    Wait(Duration),
    NetworkIdle,
    Offline(bool),
}

#[derive(Debug)]
pub(super) enum Answer {
    Accept,
    AcceptPrompt(String),
    Dismiss,
}

pub(super) fn call(name: &str, arguments: &[&str]) -> String {
    let arguments: Vec<String> = arguments.iter().map(argument).collect();

    format!("{name}({})", arguments.join(", "))
}

pub(super) fn argument(value: impl Debug) -> String {
    let shown = format!("{value:?}");

    match shown.strip_prefix('"').and_then(|text| text.strip_suffix('"')) {
        Some(text) => format!("\"{}\"", text.limit_with(ARGUMENT_LIMIT, "…")),
        None => shown.limit_with(ARGUMENT_LIMIT, "…"),
    }
}

/// What [`InteractsWithBrowser`](super::InteractsWithBrowser) needs to queue a step.
///
/// The `laravel` crate doesn't export this trait, so applications can't call these methods.
pub trait StepsInternals: Sized {
    type On: StepsInternals<On = Self::On>;

    fn application(&self) -> &Application;

    fn push(self, step: Step) -> Steps<Self::On>;
}

impl StepsInternals for PendingPage {
    type On = Self;

    fn application(&self) -> &Application {
        &self.application
    }

    fn push(self, step: Step) -> Steps<Self> {
        Steps::new(self, step)
    }
}

impl<'a> StepsInternals for &'a Page {
    type On = &'a Page;

    fn application(&self) -> &Application {
        &self.application
    }

    fn push(self, step: Step) -> Steps<&'a Page> {
        Steps::new(self, step)
    }
}

impl<T: StepsInternals<On = T>> StepsInternals for Steps<T> {
    type On = T;

    fn application(&self) -> &Application {
        self.on.application()
    }

    fn push(mut self, step: Step) -> Self {
        self.steps.push(step);
        self
    }
}
