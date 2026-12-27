use std::panic::Location;
use std::time::Duration;

use jiff::ZonedDateTimeArithmetic;
use serde::Serialize;
use serde_json::{Value, json};

use super::action::Action;
use super::comparison::{Comparison, Part};
use super::steps::{Answer, Kind, Step, Steps, StepsInternals, argument, call};
use super::values::{IntoField, IntoValues};
use crate::routing::{HandlerId, RouteHandler};
use crate::url::RouteParams;

const TYPING_DELAY: Duration = Duration::from_millis(100);

const SUBMIT_BUTTONS: &str = "[type=submit], input[type=image], form button:not([type=button], [type=reset]), button[form]:not([type=button], [type=reset])";

macro_rules! checks {
    ($($(#[$doc:meta])* $name:ident($($argument:ident),*) => $operation:literal;)*) => {
        $(
            $(#[$doc])*
            #[track_caller]
            fn $name(self, $($argument: &str),*) -> Steps<Self::On> {
                expect(self, call(stringify!($name), &[$($argument),*]), $operation, json!([$($argument),*]))
            }
        )*
    };
}

macro_rules! comparisons {
    ($($(#[$doc:meta])* $name:ident($expected:ident) => $part:ident $comparison:ident;)*) => {
        $(
            $(#[$doc])*
            #[track_caller]
            fn $name(self, $expected: &str) -> Steps<Self::On> {
                compare(self, call(stringify!($name), &[$expected]), Part::$part, Comparison::$comparison, $expected)
            }
        )*
    };
}

#[track_caller]
fn then<P: StepsInternals>(page: P, title: String, kind: Kind) -> Steps<P::On> {
    page.push(Step {
        title,
        location: Location::caller(),
        kind,
    })
}

#[track_caller]
fn expect<P: StepsInternals>(page: P, title: String, operation: &'static str, args: Value) -> Steps<P::On> {
    then(page, title, Kind::Check { operation, args })
}

#[track_caller]
fn expect_field<P: StepsInternals>(
    page: P,
    name: &str,
    field: impl IntoField,
    operation: &'static str,
) -> Steps<P::On> {
    let title = format!("{name}({})", argument(&field));
    let (field, value) = field.into_field();

    expect(page, title, operation, json!([field, value]))
}

#[track_caller]
fn compare<P: StepsInternals>(
    page: P,
    title: String,
    part: Part,
    comparison: Comparison,
    expected: &str,
) -> Steps<P::On> {
    then(
        page,
        title,
        Kind::Compare {
            part,
            comparison,
            expected: expected.to_owned(),
        },
    )
}

#[track_caller]
fn act<P: StepsInternals>(page: P, title: String, selector: &str, action: Action) -> Steps<P::On> {
    then(
        page,
        title,
        Kind::Act {
            selector: selector.to_owned(),
            action,
        },
    )
}

/// The steps of a browser test, such as clicking a button or asserting that the page shows a text.
///
/// Call them on a [`Page`](super::Page), or on the visit that
/// [`Application::visit`](crate::foundation::Application::visit) returns. Each step joins a chain,
/// and awaiting the chain runs its steps in order and returns the page:
///
/// ```no_run
/// use laravel::testing::prelude::*;
///
/// # async fn test(app: Application) {
/// let page = app.visit("/cart").assert_see("Your cart").await;
///
/// page.click("Checkout").assert_path_is("/checkout").await;
/// # }
/// ```
///
/// # Elements
///
/// A selector finds elements by the first of these rules that applies:
///
/// - A string with CSS punctuation, such as `#total`, `.alert`, or `input[type=email]`, is CSS.
/// - `@name` finds elements whose `data-test` or `data-testid` attribute is `name`.
/// - Any other string finds the elements whose `id` is the string. When there are none, it finds the
///   elements whose `name` is the string, and then the elements whose text is exactly the string,
///   such as a button's label.
///
/// Text with CSS punctuation, such as `Total: 42`, is CSS too, so find its element another way. A
/// field's name such as `roles[]` isn't CSS, and neither is a tag name on its own. To find a tag,
/// write `:is(h1)`.
///
/// For steps and assertions that use a field, the text of a `<label>` stands for its field, except
/// for a checkbox or radio button found by its value. Attribute assertions check the `<label>` itself.
///
/// When several elements match, a step uses the first one that it can. For example, a click uses
/// the first element that is visible and enabled. [`press`](Self::press) prefers buttons and links.
///
/// An assertion on a field or a button checks the first visible one, or the first one when all are
/// hidden. An assertion that reads one element, such as
/// [`assert_attribute`](Self::assert_attribute), checks the first match.
///
/// # Waiting
///
/// An assertion retries for up to 5 seconds until it passes, and a step looks for its element for
/// up to 5 seconds. A test therefore waits for content that a script or a slow response adds. The
/// assertions on console messages and JavaScript errors don't retry, since those only accumulate.
///
/// An assertion that something is missing passes right away, even when a request is about to add it.
/// To let the requests finish first, use [`wait_for_network_idle`](Self::wait_for_network_idle).
///
/// Steps that fill, select, check, attach, or hover retry until they succeed, since repeating them
/// is harmless. Clicks, key presses, drags, [`append`](Self::append),
/// [`type_in_slowly`](Self::type_in_slowly), [`type_in_every`](Self::type_in_every),
/// [`execute`](Self::execute), and steps that open a page, such as [`navigate`](Self::navigate), run
/// once, so a slow page can't make them run twice. When a re-render replaces a step's element before
/// the step uses it, the step finds the new one.
///
/// After a click, a drag, or [`keys`](Self::keys), the step waits for any navigation it started.
/// [`check`](Self::check), [`uncheck`](Self::uncheck), and [`radio`](Self::radio) don't, so when one
/// of them opens a page, follow it with an assertion that only the new page passes.
/// [`navigate`](Self::navigate) and [`refresh`](Self::refresh) wait up to 15 seconds for the page to
/// load. [`back`](Self::back) and [`forward`](Self::forward) wait for the page they go to.
///
/// # URLs
///
/// The `_is` assertions on the URL, scheme, host, path, and fragment accept `*`, which matches
/// anything, as in `assert_path_is("/users/*/edit")`. The `_is_not` assertions compare the exact
/// value.
///
/// Write paths and fragments as readable text, as you write route URIs: the assertions on the URL,
/// path, and fragment percent-encode it as browsers do, so `/café` matches `/caf%C3%A9`.
///
/// # Dialogs
///
/// A JavaScript `confirm` or `prompt` dialog blocks the page until a step answers it. `alert`
/// dialogs close by themselves.
///
/// Moving the focus to a step's field can open a dialog, such as when the field that it leaves asks to
/// confirm a change. The step then ends early, and the step that answers the dialog finishes it.
/// When it can't, such as when the answer removed the field, the answering step fails.
///
/// # Tabs
///
/// When a click opens a tab or window, the steps that follow run in it. When it closes, they run in
/// the tab that opened it. To go to another tab, use [`switch_to_tab`](Self::switch_to_tab).
///
/// # Panics
///
/// Awaiting the steps panics on the first one that fails, as [`Steps`] describes.
pub trait InteractsWithBrowser: StepsInternals {
    comparisons! {
        /// Assert that the page's title is `title`.
        assert_title(title) => Title Is;
        /// Assert that the page's title contains `text`.
        assert_title_contains(text) => Title Contains;
    }

    checks! {
        /// Assert that the page shows `text` in a visible element.
        ///
        /// The comparison ignores letter case and extra whitespace. It also ignores what a field
        /// holds, so check that with [`assert_value`](Self::assert_value).
        assert_see(text) => "see";
        /// Assert that no visible element shows `text`.
        assert_dont_see(text) => "dontSee";
        /// Assert that an element matching `selector` shows `text`.
        assert_see_in(selector, text) => "seeIn";
        /// Assert that no element matching `selector` contains `text`, even as hidden text.
        ///
        /// The assertion fails when no element matches.
        assert_dont_see_in(selector, text) => "dontSeeIn";
        /// Assert that the element matching `selector` shows some text.
        assert_see_anything_in(selector) => "seeAnythingIn";
        /// Assert that the element matching `selector` shows no text.
        ///
        /// The assertion passes when all of the element's text is hidden.
        assert_see_nothing_in(selector) => "seeNothingIn";
    }

    /// Assert that exactly `count` elements match `selector`, visible or not.
    #[track_caller]
    fn assert_count(self, selector: &str, count: usize) -> Steps<Self::On> {
        expect(
            self,
            format!("assert_count({}, {count})", argument(selector)),
            "count",
            json!([selector, count]),
        )
    }

    /// Assert that a JavaScript expression evaluates to `expected`, compared as JSON.
    ///
    /// Numbers compare by value, so `2` equals `2.0`.
    ///
    /// The script may take any form that [`Page::script`](super::Page::script) accepts. It runs again
    /// each time the assertion retries, so to run a script once, use [`execute`](Self::execute).
    ///
    /// ```no_run
    /// # use laravel::testing::prelude::*;
    /// # async fn test(page: laravel::testing::Page) {
    /// page.assert_script("window.cart.items.length", 2)
    ///     .assert_script("document.body.classList.contains('dark')", true)
    ///     .await;
    /// # }
    /// ```
    ///
    /// # Panics
    ///
    /// Panics when `expected` can't be serialized as JSON.
    #[track_caller]
    fn assert_script(self, expression: &str, expected: impl Serialize) -> Steps<Self::On> {
        let expected = serde_json::to_value(expected).expect("the expected value should serialize");

        then(
            self,
            format!(
                "assert_script({}, {})",
                argument(expression),
                argument(format_args!("{expected}"))
            ),
            Kind::Script {
                script: expression.to_owned(),
                expected,
            },
        )
    }

    checks! {
        /// Assert that the page's HTML contains `code`, as the browser serializes it.
        assert_source_has(code) => "sourceHas";
        /// Assert that the page's HTML doesn't contain `code`.
        assert_source_missing(code) => "sourceMissing";
        /// Assert that the HTML inside the element matching `selector` contains `code`.
        assert_source_in_has(selector, code) => "sourceInHas";
        /// Assert that the HTML inside the element matching `selector` doesn't contain `code`.
        assert_source_in_missing(selector, code) => "sourceInMissing";
        /// Assert that a visible link has the text `link`, or matches `link` as CSS or `@name`.
        assert_see_link(link) => "seeLink";
        /// Assert that no link, visible or not, has the text `link` or matches `link` as CSS or `@name`.
        assert_dont_see_link(link) => "dontSeeLink";
    }

    /// Assert that the checkbox matching `field` is checked.
    ///
    /// To assert one checkbox of a group, pass its value too, as in
    /// `assert_checked(("roles[]", "admin"))`.
    #[track_caller]
    fn assert_checked(self, field: impl IntoField) -> Steps<Self::On> {
        expect_field(self, "assert_checked", field, "checked")
    }

    /// Assert that the checkbox matching `field` isn't checked.
    #[track_caller]
    fn assert_not_checked(self, field: impl IntoField) -> Steps<Self::On> {
        expect_field(self, "assert_not_checked", field, "notChecked")
    }

    /// Assert that the checkbox matching `field` is indeterminate.
    #[track_caller]
    fn assert_indeterminate(self, field: impl IntoField) -> Steps<Self::On> {
        expect_field(self, "assert_indeterminate", field, "indeterminate")
    }

    /// Assert that no radio button matching `field` is selected.
    ///
    /// The assertion fails when no radio button matches. To assert only the radio button with a
    /// value, pass the value too, as in `assert_radio_not_selected(("size", "large"))`.
    #[track_caller]
    fn assert_radio_not_selected(self, field: impl IntoField) -> Steps<Self::On> {
        expect_field(self, "assert_radio_not_selected", field, "radioNotSelected")
    }

    checks! {
        /// Assert that the radio button matching `field` whose value is `value` is selected.
        assert_radio_selected(field, value) => "radioSelected";
        /// Assert that the select box matching `field` has the option `value` selected.
        ///
        /// Pass the option's value here, even when [`select`](Self::select) chose it by its label.
        assert_selected(field, value) => "selected";
        /// Assert that the select box matching `field` doesn't have the option `value` selected.
        assert_not_selected(field, value) => "notSelected";
        /// Assert that the field matching `field` has the value `value`.
        ///
        /// The value of a `contenteditable` element is the text that it shows, with a blank line
        /// between paragraphs.
        assert_value(field, value) => "hasValue";
        /// Assert that the field matching `field` doesn't have the value `value`.
        assert_value_is_not(field, value) => "valueIsNot";
        /// Assert that the element matching `selector` has `attribute` set to `value`.
        assert_attribute(selector, attribute, value) => "hasAttribute";
        /// Assert that the element matching `selector` doesn't have `attribute`.
        assert_attribute_missing(selector, attribute) => "attributeMissing";
        /// Assert that `attribute` of the element matching `selector` contains `value`.
        assert_attribute_contains(selector, attribute, value) => "attributeContains";
        /// Assert that `attribute` of the element matching `selector` doesn't contain `value`.
        ///
        /// The assertion passes when the element doesn't have the attribute.
        assert_attribute_doesnt_contain(selector, attribute, value) => "attributeDoesntContain";
    }

    /// Assert that the element matching `selector` has `aria-{attribute}` set to `value`.
    #[track_caller]
    fn assert_aria_attribute(self, selector: &str, attribute: &str, value: &str) -> Steps<Self::On> {
        expect(
            self,
            call("assert_aria_attribute", &[selector, attribute, value]),
            "hasAttribute",
            json!([selector, format!("aria-{attribute}"), value]),
        )
    }

    /// Assert that the element matching `selector` has `data-{attribute}` set to `value`.
    #[track_caller]
    fn assert_data_attribute(self, selector: &str, attribute: &str, value: &str) -> Steps<Self::On> {
        expect(
            self,
            call("assert_data_attribute", &[selector, attribute, value]),
            "hasAttribute",
            json!([selector, format!("data-{attribute}"), value]),
        )
    }

    checks! {
        /// Assert that an element matching `selector` is visible.
        assert_visible(selector) => "visible";
        /// Assert that no element matching `selector` is visible.
        ///
        /// The assertion passes when the element is hidden, and when no element matches.
        assert_missing(selector) => "missing";
        /// Assert that an element matching `selector` is in the page, visible or not.
        assert_present(selector) => "present";
        /// Assert that no element matching `selector` is in the page.
        assert_not_present(selector) => "notPresent";
        /// Assert that the field matching `field` is enabled.
        assert_enabled(field) => "enabled";
        /// Assert that the field matching `field` is disabled.
        assert_disabled(field) => "disabled";
        /// Assert that the button matching `button`, such as its label, is enabled.
        assert_button_enabled(button) => "buttonEnabled";
        /// Assert that the button matching `button`, such as its label, is disabled.
        assert_button_disabled(button) => "buttonDisabled";
        /// Assert that an element matching `selector` has the focus.
        assert_focused(selector) => "focused";
        /// Assert that no element matching `selector` has the focus.
        assert_not_focused(selector) => "notFocused";
        /// Assert that every image on the page loads, including lazy ones out of view.
        assert_no_broken_images() => "noBrokenImages";
    }

    /// Assert that the visit's pages have thrown no uncaught JavaScript error so far.
    #[track_caller]
    fn assert_no_javascript_errors(self) -> Steps<Self::On> {
        then(self, "assert_no_javascript_errors()".to_owned(), Kind::JavascriptErrors)
    }

    /// Assert that the visit's pages have written nothing to the console so far.
    ///
    /// The browser writes there too when something fails to load, such as a missing script.
    #[track_caller]
    fn assert_no_console_logs(self) -> Steps<Self::On> {
        then(self, "assert_no_console_logs()".to_owned(), Kind::ConsoleLogs)
    }

    /// Assert that the page has no broken images, JavaScript errors, or console messages.
    #[track_caller]
    fn assert_no_smoke(self) -> Steps<Self::On> {
        self.assert_no_broken_images()
            .assert_no_javascript_errors()
            .assert_no_console_logs()
    }

    /// Assert that a JavaScript `confirm` or `prompt` dialog that says `message` is open.
    #[track_caller]
    fn assert_dialog_opened(self, message: &str) -> Steps<Self::On> {
        then(
            self,
            call("assert_dialog_opened", &[message]),
            Kind::DialogOpened(message.to_owned()),
        )
    }

    /// Close the open dialog with its OK button.
    ///
    /// A prompt returns its default text. To return another text, use
    /// [`accept_prompt`](Self::accept_prompt).
    #[track_caller]
    fn accept_dialog(self) -> Steps<Self::On> {
        then(self, "accept_dialog()".to_owned(), Kind::AnswerDialog(Answer::Accept))
    }

    /// Type `text` into the open prompt and close it with its OK button.
    ///
    /// The step fails when the open dialog is a `confirm`, which doesn't accept text.
    #[track_caller]
    fn accept_prompt(self, text: impl AsRef<str>) -> Steps<Self::On> {
        let text = text.as_ref();

        then(
            self,
            call("accept_prompt", &[text]),
            Kind::AnswerDialog(Answer::AcceptPrompt(text.to_owned())),
        )
    }

    /// Close the open dialog with its Cancel button.
    #[track_caller]
    fn dismiss_dialog(self) -> Steps<Self::On> {
        then(self, "dismiss_dialog()".to_owned(), Kind::AnswerDialog(Answer::Dismiss))
    }

    /// Run the steps that follow in the visit's tab at `index`.
    ///
    /// Tabs count from 0 in the order they opened. The step waits for a tab that hasn't opened yet.
    #[track_caller]
    fn switch_to_tab(self, index: usize) -> Steps<Self::On> {
        then(self, format!("switch_to_tab({index})"), Kind::SwitchTab(index))
    }

    /// Assert that the visit has `count` tabs and windows open.
    #[track_caller]
    fn assert_tab_count(self, count: usize) -> Steps<Self::On> {
        then(self, format!("assert_tab_count({count})"), Kind::TabCount(count))
    }

    /// Assert that the page's URL, without its query string and fragment, is `url`.
    ///
    /// When `url` starts with `/`, the assertion compares only the path.
    #[track_caller]
    fn assert_url_is(self, url: &str) -> Steps<Self::On> {
        let (part, comparison) = if url.starts_with('/') {
            (Part::Path, Comparison::Resembles)
        } else {
            (Part::Url, Comparison::ResemblesUrl)
        };

        compare(self, call("assert_url_is", &[url]), part, comparison, url)
    }

    comparisons! {
        /// Assert that the page's URL scheme is `scheme`, such as `http`.
        assert_scheme_is(scheme) => Scheme Resembles;
        /// Assert that the page's URL scheme isn't `scheme`.
        assert_scheme_is_not(scheme) => Scheme IsNot;
        /// Assert that the page's host is `host`, such as `example.com`.
        assert_host_is(host) => Host Resembles;
        /// Assert that the page's host isn't `host`.
        assert_host_is_not(host) => Host IsNot;
    }

    /// Assert that the page's port is `port`.
    ///
    /// A URL without a port has the default port of its scheme, such as 80 for `http`.
    #[track_caller]
    fn assert_port_is(self, port: u16) -> Steps<Self::On> {
        compare(
            self,
            format!("assert_port_is({port})"),
            Part::Port,
            Comparison::Is,
            &port.to_string(),
        )
    }

    /// Assert that the page's port isn't `port`.
    #[track_caller]
    fn assert_port_is_not(self, port: u16) -> Steps<Self::On> {
        compare(
            self,
            format!("assert_port_is_not({port})"),
            Part::Port,
            Comparison::IsNot,
            &port.to_string(),
        )
    }

    comparisons! {
        /// Assert that the page's path is `path`, such as `/dashboard`.
        assert_path_is(path) => Path Resembles;
        /// Assert that the page's path isn't `path`.
        assert_path_is_not(path) => Path IsNot;
        /// Assert that the page's path begins with `path`.
        assert_path_begins_with(path) => Path BeginsWith;
        /// Assert that the page's path ends with `path`.
        assert_path_ends_with(path) => Path EndsWith;
        /// Assert that the page's path contains `path`.
        assert_path_contains(path) => Path Contains;
    }

    /// Assert that the page's path is the path of `handler`'s route, filled in with `parameters`.
    ///
    /// The assertion doesn't compare the host, even for a route on a domain.
    ///
    /// ```no_run
    /// # use laravel::testing::prelude::*;
    /// # mod users { pub async fn show() {} }
    /// # async fn test(page: laravel::testing::Page) {
    /// page.assert_route(users::show, 1).await;
    /// # }
    /// ```
    ///
    /// # Panics
    ///
    /// Panics when the route's URL can't be built, such as when the handler doesn't handle
    /// exactly one route.
    #[track_caller]
    fn assert_route<H, T>(self, handler: H, parameters: impl RouteParams) -> Steps<Self::On>
    where
        H: RouteHandler<T>,
    {
        let routes = self.application().routes();
        let destination = routes
            .destination(HandlerId::of(handler), parameters.into_params(), "http://127.0.0.1")
            .unwrap_or_else(|error| panic!("{error}"));
        let path = destination.path.split(['?', '#']).next().unwrap_or("/").to_owned();

        compare(
            self,
            call("assert_route", &[&path]),
            Part::Path,
            Comparison::Resembles,
            &path,
        )
    }

    /// Assert that the page's query string has `name` set to `value`.
    ///
    /// When the query string repeats `name`, any of its values may be `value`.
    #[track_caller]
    fn assert_query_string_has(self, name: &str, value: &str) -> Steps<Self::On> {
        then(
            self,
            call("assert_query_string_has", &[name, value]),
            Kind::QueryStringHas {
                name: name.to_owned(),
                value: Some(value.to_owned()),
            },
        )
    }

    /// Assert that the page's query string has `name`, with any value.
    #[track_caller]
    fn assert_query_string_present(self, name: &str) -> Steps<Self::On> {
        then(
            self,
            call("assert_query_string_present", &[name]),
            Kind::QueryStringHas {
                name: name.to_owned(),
                value: None,
            },
        )
    }

    /// Assert that the page's query string doesn't have `name`.
    #[track_caller]
    fn assert_query_string_missing(self, name: &str) -> Steps<Self::On> {
        then(
            self,
            call("assert_query_string_missing", &[name]),
            Kind::QueryStringMissing(name.to_owned()),
        )
    }

    comparisons! {
        /// Assert that the page's URL fragment, after its `#`, is `fragment`.
        assert_fragment_is(fragment) => Fragment Resembles;
        /// Assert that the page's URL fragment begins with `fragment`.
        assert_fragment_begins_with(fragment) => Fragment BeginsWith;
        /// Assert that the page's URL fragment isn't `fragment`.
        assert_fragment_is_not(fragment) => Fragment IsNot;
    }

    /// Click the element matching `selector`, such as a link's text.
    #[track_caller]
    fn click(self, selector: &str) -> Steps<Self::On> {
        act(self, call("click", &[selector]), selector, Action::Click)
    }

    /// Click the element matching `selector` twice in a row, as a double click.
    #[track_caller]
    fn double_click(self, selector: &str) -> Steps<Self::On> {
        act(self, call("double_click", &[selector]), selector, Action::DoubleClick)
    }

    /// Click the element matching `selector` with the right mouse button.
    #[track_caller]
    fn right_click(self, selector: &str) -> Steps<Self::On> {
        act(self, call("right_click", &[selector]), selector, Action::RightClick)
    }

    /// Middle-click the element matching `selector`, which opens a link in a new tab.
    #[track_caller]
    fn middle_click(self, selector: &str) -> Steps<Self::On> {
        act(self, call("middle_click", &[selector]), selector, Action::MiddleClick)
    }

    /// Click the element matching `selector` at a position, in pixels from its top left corner.
    #[track_caller]
    fn click_at(self, selector: &str, x: u32, y: u32) -> Steps<Self::On> {
        act(
            self,
            format!("click_at({}, {x}, {y})", argument(selector)),
            selector,
            Action::ClickAt(x, y),
        )
    }

    /// Click the button or link matching `button`, such as its label.
    ///
    /// When other elements match too, such as a heading with the same text, the step prefers the
    /// button or link.
    #[track_caller]
    fn press(self, button: &str) -> Steps<Self::On> {
        act(self, call("press", &[button]), button, Action::Press)
    }

    /// Submit the page's form by clicking the first submit button that is visible and enabled.
    #[track_caller]
    fn submit(self) -> Steps<Self::On> {
        act(self, "submit()".to_owned(), SUBMIT_BUTTONS, Action::Click)
    }

    /// Replace the value of the field matching `field` with `value`.
    ///
    /// The step enters `value` all at once, so the page gets no key events. To press a key for each
    /// character, use [`type_in_slowly`](Self::type_in_slowly).
    ///
    /// The step fails when a date, time, color, range, or number input can't hold `value`.
    #[track_caller]
    fn fill(self, field: &str, value: impl AsRef<str>) -> Steps<Self::On> {
        let value = value.as_ref();

        act(
            self,
            call("fill", &[field, value]),
            field,
            Action::Fill(value.to_owned()),
        )
    }

    /// Replace the value of the field matching `field` with `value`, as [`fill`](Self::fill) does.
    #[track_caller]
    fn type_in(self, field: &str, value: impl AsRef<str>) -> Steps<Self::On> {
        let value = value.as_ref();

        act(
            self,
            call("type_in", &[field, value]),
            field,
            Action::Fill(value.to_owned()),
        )
    }

    /// Type `value` into the field matching `field` one key at a time, after its current value.
    ///
    /// The keys are 100 milliseconds apart. A line break in `value` presses Enter. A tab character
    /// presses Tab, which moves the focus to the next field. To choose the delay, use
    /// [`type_in_every`](Self::type_in_every).
    #[track_caller]
    fn type_in_slowly(self, field: &str, value: impl AsRef<str>) -> Steps<Self::On> {
        let value = value.as_ref();

        act(
            self,
            call("type_in_slowly", &[field, value]),
            field,
            Action::TypeSlowly(value.to_owned(), TYPING_DELAY),
        )
    }

    /// Type `value` as [`type_in_slowly`](Self::type_in_slowly) does, with `delay` between the keys,
    /// such as `250.milliseconds()`.
    #[track_caller]
    fn type_in_every(
        self,
        field: &str,
        value: impl AsRef<str>,
        delay: impl Into<ZonedDateTimeArithmetic>,
    ) -> Steps<Self::On> {
        let value = value.as_ref();
        let delay = crate::clock::exact_duration(delay);

        act(
            self,
            format!("type_in_every({}, {}, {delay:?})", argument(field), argument(value)),
            field,
            Action::TypeSlowly(value.to_owned(), delay),
        )
    }

    /// Add `value` to the end of the value of the field matching `field`.
    ///
    /// A `contenteditable` element keeps its formatting.
    #[track_caller]
    fn append(self, field: &str, value: impl AsRef<str>) -> Steps<Self::On> {
        let value = value.as_ref();

        act(
            self,
            call("append", &[field, value]),
            field,
            Action::Append(value.to_owned()),
        )
    }

    /// Empty the field matching `field`.
    #[track_caller]
    fn clear(self, field: &str) -> Steps<Self::On> {
        act(self, call("clear", &[field]), field, Action::Fill(String::new()))
    }

    /// Select one or more options in the select box matching `field`, by their values or labels.
    ///
    /// Pass one option, such as `"admin"`, or a list for a select box that accepts several, such as
    /// `["admin", "editor"]`. The step deselects every other option.
    #[track_caller]
    fn select(self, field: &str, options: impl IntoValues) -> Steps<Self::On> {
        let options = options.into_values();

        act(
            self,
            format!("select({}, {})", argument(field), argument(&options)),
            field,
            Action::Select(options),
        )
    }

    /// Check the checkbox matching `field`.
    ///
    /// To check one checkbox of a group, pass its value too, as in `check(("roles[]", "admin"))`.
    #[track_caller]
    fn check(self, field: impl IntoField) -> Steps<Self::On> {
        let title = format!("check({})", argument(&field));
        let (field, value) = field.into_field();

        act(self, title, &field, Action::Check(value))
    }

    /// Uncheck the checkbox matching `field`.
    ///
    /// To uncheck one checkbox of a group, pass its value too, as with [`check`](Self::check).
    #[track_caller]
    fn uncheck(self, field: impl IntoField) -> Steps<Self::On> {
        let title = format!("uncheck({})", argument(&field));
        let (field, value) = field.into_field();

        act(self, title, &field, Action::Uncheck(value))
    }

    /// Select the radio button matching `field` whose value is `value`.
    #[track_caller]
    fn radio(self, field: &str, value: &str) -> Steps<Self::On> {
        act(
            self,
            call("radio", &[field, value]),
            field,
            Action::Radio(value.to_owned()),
        )
    }

    /// Choose one or more files for the file input matching `field`.
    ///
    /// Pass one path, or a list such as `["one.jpg", "two.jpg"]` for an input with the `multiple`
    /// attribute. The files replace any that the input already has. A relative path resolves against
    /// the application's base path. The input may be hidden, as styled file inputs often are.
    #[track_caller]
    fn attach(self, field: &str, paths: impl IntoValues) -> Steps<Self::On> {
        let base = &self.application().config().app.base_path;
        let paths: Vec<String> = paths
            .into_values()
            .into_iter()
            .map(|path| base.join(path).display().to_string())
            .collect();

        act(
            self,
            format!("attach({}, {})", argument(field), argument(&paths)),
            field,
            Action::Attach(paths),
        )
    }

    /// Focus the element matching `selector` and press one or more keys.
    ///
    /// A key is a character such as `"a"`, a name such as `"Enter"`, or a chord such as
    /// `"Control+a"`.
    #[track_caller]
    fn keys(self, selector: &str, keys: impl IntoValues) -> Steps<Self::On> {
        let keys = keys.into_values();

        act(
            self,
            format!("keys({}, {})", argument(selector), argument(&keys)),
            selector,
            Action::Keys(keys),
        )
    }

    /// Hold `key`, such as `"Shift"`, while `steps` run.
    ///
    /// The key applies to the clicks, drags, and key presses in `steps`. To hold several keys, call
    /// `with_key_down` again inside `steps`. On macOS, a click while `"Control"` is held opens
    /// the context menu, so the page gets a `contextmenu` event and no `click`.
    ///
    /// ```no_run
    /// # use laravel::testing::prelude::*;
    /// # async fn test(app: Application) {
    /// app.visit("/files")
    ///     .click("first.txt")
    ///     .with_key_down("Shift", |page| page.click("last.txt"))
    ///     .assert_see("5 files selected")
    ///     .await;
    /// # }
    /// ```
    #[track_caller]
    fn with_key_down(self, key: &str, steps: impl FnOnce(Steps<Self::On>) -> Steps<Self::On>) -> Steps<Self::On> {
        let title = call("with_key_down", &[key]);
        let held = steps(then(self, title.clone(), Kind::HoldKey(key.to_owned())));

        then(held, format!("the end of {title}"), Kind::ReleaseKey)
    }

    /// Move the mouse over the element matching `selector`.
    #[track_caller]
    fn hover(self, selector: &str) -> Steps<Self::On> {
        act(self, call("hover", &[selector]), selector, Action::Hover)
    }

    /// Drag the element matching `from` onto the element matching `to`.
    #[track_caller]
    fn drag(self, from: &str, to: &str) -> Steps<Self::On> {
        act(self, call("drag", &[from, to]), from, Action::Drag(to.to_owned()))
    }

    /// Run JavaScript in the page once, and ignore its value.
    ///
    /// The script may take any form that [`Page::script`](super::Page::script) accepts. Use that method
    /// to read the script's value.
    #[track_caller]
    fn execute(self, script: &str) -> Steps<Self::On> {
        then(self, call("execute", &[script]), Kind::Execute(script.to_owned()))
    }

    /// Open another URL in the page, and wait for it to load.
    ///
    /// A path opens on `APP_URL`'s host, or on the one that [`host`](super::PendingPage::host)
    /// chose, even when the page is on another host.
    #[track_caller]
    fn navigate(self, url: impl AsRef<str>) -> Steps<Self::On> {
        let url = url.as_ref();

        then(self, call("navigate", &[url]), Kind::Navigate(url.to_owned()))
    }

    /// Go back to the previous page in the browser's history, and wait for it.
    ///
    /// On the first page, the step does nothing.
    #[track_caller]
    fn back(self) -> Steps<Self::On> {
        then(self, "back()".to_owned(), Kind::Back)
    }

    /// Go forward to the next page in the browser's history, and wait for it.
    ///
    /// On the last page, the step does nothing.
    #[track_caller]
    fn forward(self) -> Steps<Self::On> {
        then(self, "forward()".to_owned(), Kind::Forward)
    }

    /// Reload the page, and wait for it to load.
    #[track_caller]
    fn refresh(self) -> Steps<Self::On> {
        then(self, "refresh()".to_owned(), Kind::Refresh)
    }

    /// Resize the browser's viewport to `width` by `height` pixels.
    ///
    /// Tabs that open later in the visit get this size too.
    #[track_caller]
    fn resize(self, width: u32, height: u32) -> Steps<Self::On> {
        then(self, format!("resize({width}, {height})"), Kind::Resize(width, height))
    }

    /// Wait for `duration`, such as `2.seconds()`.
    ///
    /// Steps and assertions already wait for the page, so use this only for something that the page
    /// doesn't show.
    #[track_caller]
    fn wait(self, duration: impl Into<ZonedDateTimeArithmetic>) -> Steps<Self::On> {
        let duration = crate::clock::exact_duration(duration);

        then(self, format!("wait({duration:?})"), Kind::Wait(duration))
    }

    /// Wait until the page has sent and received nothing for 500 milliseconds.
    ///
    /// The step fails when the page isn't idle within 5 seconds. Event streams and WebSockets don't
    /// count, since they stay open.
    #[track_caller]
    fn wait_for_network_idle(self) -> Steps<Self::On> {
        then(self, "wait_for_network_idle()".to_owned(), Kind::NetworkIdle)
    }

    /// Disconnect the visit's tabs and their workers from the network.
    ///
    /// Tabs that open later in the visit are offline too.
    ///
    /// ```no_run
    /// # use laravel::testing::prelude::*;
    /// # async fn test(app: Application) {
    /// app.visit("/notes")
    ///     .offline()
    ///     .assert_see("You're offline")
    ///     .online()
    ///     .assert_dont_see("You're offline")
    ///     .await;
    /// # }
    /// ```
    #[track_caller]
    fn offline(self) -> Steps<Self::On> {
        then(self, "offline()".to_owned(), Kind::Offline(true))
    }

    /// Connect the visit's tabs and their workers to the network again.
    #[track_caller]
    fn online(self) -> Steps<Self::On> {
        then(self, "online()".to_owned(), Kind::Offline(false))
    }
}

impl<T: StepsInternals> InteractsWithBrowser for T {}
