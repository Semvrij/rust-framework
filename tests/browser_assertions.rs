use futures_util::future::join_all;
use laravel::axum::response::Html;
use laravel::testing::InteractsWithBrowser;
use serde_json::json;

use crate::support::browser::{failure, html, routes};

const TITLED: &str = "<html><head><title>Test Title Page</title></head><body>Hello World</body></html>";

#[tokio::test]
async fn title_assertions_check_the_whole_title_or_part_of_it() {
    let app = html(TITLED);

    app.visit("/")
        .assert_title("Test Title Page")
        .assert_title_contains("Title")
        .await;
}

#[tokio::test]
#[should_panic(expected = "expected the page title to be `Wrong Title`, but it's `Test Title Page`")]
async fn asserting_the_page_title_fails_when_it_differs() {
    let app = html(TITLED);

    app.visit("/").assert_title("Wrong Title").await;
}

#[tokio::test]
#[should_panic(expected = "expected the page title to contain `Wrong`, but it's `Test Title Page`")]
async fn asserting_the_page_title_contains_text_fails_when_it_does_not() {
    let app = html(TITLED);

    app.visit("/").assert_title_contains("Wrong").await;
}

#[tokio::test]
async fn text_is_seen_regardless_of_case_and_whitespace() {
    let app = html("<p>Hello   <b>World</b></p><p hidden>Secret</p>");

    app.visit("/")
        .assert_see("Hello World")
        .assert_see("hello world")
        .assert_dont_see("Hello Universe")
        .assert_dont_see("Secret")
        .await;
}

#[tokio::test]
#[should_panic(expected = "expected to see `Hello Universe`, but it isn't on the page or isn't visible")]
async fn seeing_text_that_is_not_on_the_page_fails() {
    let app = html("Hello World");

    app.visit("/").assert_see("Hello Universe").await;
}

#[tokio::test]
#[should_panic(expected = "expected to see `Secret`, but it isn't on the page or isn't visible")]
async fn seeing_text_that_is_hidden_fails() {
    let app = html(r#"<p style="display: none">Secret</p>"#);

    app.visit("/").assert_see("Secret").await;
}

#[tokio::test]
#[should_panic(expected = "expected not to see `Hello World`, but it's on the page")]
async fn asserting_text_is_not_on_a_page_fails_when_it_is() {
    let app = html("Hello World");

    app.visit("/").assert_dont_see("Hello World").await;
}

#[tokio::test]
async fn keeps_retrying_until_text_that_appears_later_is_seen() {
    let app = html(
        r#"<span id="late"></span>
        <script>setTimeout(() => document.getElementById("late").textContent = "Hello Later", 1200);</script>"#,
    );

    app.visit("/").assert_see("Hello Later").await;
}

#[tokio::test]
async fn text_assertions_in_a_selector_check_only_its_text() {
    let app = html(
        r#"<div id="content">Hello World</div><div data-test="many"><span>Hello</span><span>Hello</span></div><p>Elsewhere</p>"#,
    );

    app.visit("/")
        .assert_see_in("#content", "Hello World")
        .assert_see_in("@many", "Hello")
        .assert_dont_see_in("#content", "Hello Universe")
        .assert_dont_see_in("#content", "Elsewhere")
        .await;
}

#[tokio::test]
#[should_panic(expected = "expected to see `Hello Universe` in `#content`, but it isn't there or isn't visible")]
async fn asserting_text_is_in_a_selector_fails_when_it_is_not() {
    let app = html(r#"<div id="content">Hello World</div>"#);

    app.visit("/").assert_see_in("#content", "Hello Universe").await;
}

#[tokio::test]
#[should_panic(expected = "expected to see `Hello` in `@content`, but it isn't there or isn't visible")]
async fn asserting_text_is_in_a_selector_fails_when_it_is_hidden() {
    let app = html(r#"<div data-test="content"><span hidden>Hello</span><span hidden>Hello</span></div>"#);

    app.visit("/").assert_see_in("@content", "Hello").await;
}

#[tokio::test]
#[should_panic(expected = "expected not to see `Hello World` in `#content`, but it's there")]
async fn asserting_text_is_not_in_a_selector_fails_when_it_is() {
    let app = html(r#"<div id="content">Hello World</div>"#);

    app.visit("/").assert_dont_see_in("#content", "Hello World").await;
}

#[tokio::test]
async fn anything_or_nothing_is_seen_in_a_selector() {
    let app = html(r#"<div id="content">Hello World</div><div id="empty">  </div>"#);

    app.visit("/")
        .assert_see_anything_in("#content")
        .assert_see_nothing_in("#empty")
        .await;
}

#[tokio::test]
#[should_panic(expected = "expected `#empty` to contain some text, but it's empty")]
async fn asserting_anything_is_in_a_selector_fails_when_it_is_empty() {
    let app = html(r#"<div id="empty"></div>"#);

    app.visit("/").assert_see_anything_in("#empty").await;
}

#[tokio::test]
#[should_panic(expected = "expected `#content` to be empty, but it contains `Hello World`")]
async fn asserting_nothing_is_in_a_selector_fails_when_it_has_text() {
    let app = html(r#"<div id="content">Hello World</div>"#);

    app.visit("/").assert_see_nothing_in("#content").await;
}

#[tokio::test]
#[should_panic(
    expected = "no element matches `h1`. A selector without CSS punctuation matches an id, a name, or text, not a tag: write `:is(h1)` to use it as CSS"
)]
async fn a_bare_tag_name_that_matches_nothing_hints_at_css() {
    let app = html("<h1>Dashboard</h1>");

    app.visit("/").assert_see_in("h1", "Dashboard").await;
}

#[tokio::test]
async fn the_hinted_css_selector_finds_the_tag() {
    let app = html("<h1>Dashboard</h1>");

    app.visit("/").assert_see_in(":is(h1)", "Dashboard").await;
}

#[tokio::test]
async fn a_bare_word_that_is_no_tag_gets_no_hint() {
    let app = html("<h1>Dashboard</h1>");

    let page = app.visit("/").await;
    let (message, _) = failure(async move {
        page.assert_see_in("sidebar", "Dashboard").await;
    })
    .await;
    assert!(message.contains("no element matches `sidebar`"), "{message}");
    assert!(!message.contains(":is("), "{message}");
}

#[tokio::test]
async fn assert_count_counts_the_elements_that_match() {
    let app = html(r#"<div class="item">Item 1</div><div class="item">Item 2</div><div class="item">Item 3</div>"#);

    app.visit("/")
        .assert_count(".item", 3)
        .assert_count(".non-existent", 0)
        .await;
}

#[tokio::test]
#[should_panic(expected = "expected 2 elements to match `.item`, but 3 do")]
async fn asserting_the_element_count_fails_when_it_differs() {
    let app = html(r#"<div class="item">Item 1</div><div class="item">Item 2</div><div class="item">Item 3</div>"#);

    app.visit("/").assert_count(".item", 2).await;
}

#[tokio::test]
async fn assert_count_waits_for_elements_that_appear_later() {
    let app = html(
        r#"<ul></ul><script>setTimeout(() => document.querySelector("ul").innerHTML = "<li>1</li><li>2</li>", 800);</script>"#,
    );

    app.visit("/").assert_count("ul > li", 2).await;
}

#[tokio::test]
async fn source_assertions_check_the_page_or_a_selector() {
    let app = html(r#"<div id="content"><strong>Hello World</strong></div>"#);

    app.visit("/")
        .assert_source_has(r#"<div id="content"><strong>Hello World</strong></div>"#)
        .assert_source_missing(r#"<div id="content">Hello Universe</div>"#)
        .assert_source_in_has("#content", "<strong>Hello World</strong>")
        .assert_source_in_missing("#content", "<em>Hello World</em>")
        .await;
}

#[tokio::test]
#[should_panic(
    expected = "expected the page source to contain `<div id=\"content\">Hello Universe</div>`, but it doesn't"
)]
async fn asserting_source_code_is_present_fails_when_it_is_not() {
    let app = html(r#"<div id="content">Hello World</div>"#);

    app.visit("/")
        .assert_source_has(r#"<div id="content">Hello Universe</div>"#)
        .await;
}

#[tokio::test]
#[should_panic(
    expected = "expected the page source not to contain `<div id=\"content\">Hello World</div>`, but it does"
)]
async fn asserting_source_code_is_missing_fails_when_it_is_not() {
    let app = html(r#"<div id="content">Hello World</div>"#);

    app.visit("/")
        .assert_source_missing(r#"<div id="content">Hello World</div>"#)
        .await;
}

#[tokio::test]
#[should_panic(
    expected = "expected the source of `#content` to contain `<strong>Hello World</strong>`, but it doesn't"
)]
async fn asserting_source_code_is_present_in_a_selector_fails_when_it_is_not() {
    let app = html(r#"<div id="content">Hello World</div>"#);

    app.visit("/")
        .assert_source_in_has("#content", "<strong>Hello World</strong>")
        .await;
}

#[tokio::test]
#[should_panic(
    expected = "expected the source of `#content` not to contain `<strong>Hello World</strong>`, but it does"
)]
async fn asserting_source_code_is_missing_in_a_selector_fails_when_it_is_not() {
    let app = html(r#"<div id="content"><strong>Hello World</strong></div>"#);

    app.visit("/")
        .assert_source_in_missing("#content", "<strong>Hello World</strong>")
        .await;
}

#[tokio::test]
async fn link_assertions_find_links_by_their_text() {
    let app = html(r#"<a href="/about">About Us</a>"#);

    app.visit("/")
        .assert_see_link("About Us")
        .assert_dont_see_link("Contact Us")
        .await;
}

#[tokio::test]
#[should_panic(expected = "expected to see the link `Contact Us`, but it isn't on the page or isn't visible")]
async fn asserting_a_link_is_present_fails_when_it_is_not() {
    let app = html(r#"<a href="/about">About Us</a>"#);

    app.visit("/").assert_see_link("Contact Us").await;
}

#[tokio::test]
#[should_panic(expected = "expected not to see the link `About Us`, but it's on the page")]
async fn asserting_a_link_is_not_present_fails_when_it_is() {
    let app = html(r#"<a href="/about">About Us</a>"#);

    app.visit("/").assert_dont_see_link("About Us").await;
}

#[tokio::test]
async fn link_assertions_only_match_links() {
    let app = html(
        r#"<p id="shipping" data-test="shipping">Shipping</p>
           <a id="account" href="/account"><span>Account</span></a>
           <span role="link" data-test="help">Help</span>"#,
    );

    app.visit("/")
        .assert_dont_see_link("Shipping")
        .assert_dont_see_link("#shipping")
        .assert_dont_see_link("@shipping")
        .assert_see_link("Account")
        .assert_see_link("#account")
        .assert_see_link("Help")
        .assert_see_link("@help")
        .await;
}

#[tokio::test]
#[should_panic(expected = "expected to see the link `Shipping`, but it isn't on the page or isn't visible")]
async fn asserting_plain_text_is_a_link_fails() {
    let app = html(r#"<p>Shipping</p>"#);

    app.visit("/").assert_see_link("Shipping").await;
}

#[tokio::test]
async fn the_content_of_a_closed_details_element_isnt_visible() {
    let app = html(r#"<details id="more"><summary>More</summary><p id="secret">Hidden until opened</p></details>"#);

    app.visit("/")
        .assert_see("More")
        .assert_dont_see("Hidden until opened")
        .assert_missing("#secret")
        .click("More")
        .assert_see("Hidden until opened")
        .assert_visible("#secret")
        .await;
}

#[tokio::test]
async fn attribute_assertions_check_values_parts_and_absence() {
    let app = html(
        r#"<div id="content" class="container main-content" data-role="main" aria-label="Main content">Hello World</div>"#,
    );

    app.visit("/")
        .assert_attribute("#content", "id", "content")
        .assert_attribute("#content", "data-role", "main")
        .assert_attribute("#content", "aria-label", "Main content")
        .assert_aria_attribute("#content", "label", "Main content")
        .assert_data_attribute("#content", "role", "main")
        .assert_attribute_missing("#content", "title")
        .assert_attribute_contains("#content", "class", "main-content")
        .assert_attribute_contains("#content", "class", "container")
        .assert_attribute_doesnt_contain("#content", "class", "secondary-content")
        .assert_attribute_doesnt_contain("#content", "title", "any-value")
        .await;
}

#[tokio::test]
#[should_panic(expected = "expected `#content` to have `data-role` set to `secondary`, but it's `main`")]
async fn asserting_an_attribute_value_fails_when_it_differs() {
    let app = html(r#"<div id="content" data-role="main">Hello World</div>"#);

    app.visit("/")
        .assert_attribute("#content", "data-role", "secondary")
        .await;
}

#[tokio::test]
#[should_panic(expected = "expected `#content` to have `data-role` set to `main`, but it's missing")]
async fn asserting_an_attribute_value_fails_when_it_is_missing() {
    let app = html(r#"<div id="content">Hello World</div>"#);

    app.visit("/").assert_data_attribute("#content", "role", "main").await;
}

#[tokio::test]
#[should_panic(expected = "expected `#content` not to have `data-role`, but it's `main`")]
async fn asserting_an_attribute_is_missing_fails_when_it_is_not() {
    let app = html(r#"<div id="content" data-role="main">Hello World</div>"#);

    app.visit("/").assert_attribute_missing("#content", "data-role").await;
}

#[tokio::test]
#[should_panic(
    expected = "expected `class` of `#content` to contain `secondary-content`, but it's `container main-content`"
)]
async fn asserting_an_attribute_contains_a_value_fails_when_it_does_not() {
    let app = html(r#"<div id="content" class="container main-content">Hello</div>"#);

    app.visit("/")
        .assert_attribute_contains("#content", "class", "secondary-content")
        .await;
}

#[tokio::test]
#[should_panic(
    expected = "expected `class` of `#content` not to contain `main-content`, but it's `container main-content`"
)]
async fn asserting_an_attribute_does_not_contain_a_value_fails_when_it_does() {
    let app = html(r#"<div id="content" class="container main-content">Hello</div>"#);

    app.visit("/")
        .assert_attribute_doesnt_contain("#content", "class", "main-content")
        .await;
}

const VISIBILITY: &str =
    r#"<div id="visible">Visible Element</div><div id="hidden" style="display: none;">Hidden Element</div>"#;

#[tokio::test]
async fn elements_are_visible_hidden_or_not_on_the_page() {
    let app = html(VISIBILITY);

    app.visit("/")
        .assert_visible("#visible")
        .assert_present("#visible")
        .assert_present("#hidden")
        .assert_missing("#hidden")
        .assert_missing("#non-existent")
        .assert_not_present("#non-existent")
        .await;
}

#[tokio::test]
#[should_panic(expected = "expected `#hidden` to be visible, but it isn't")]
async fn asserting_an_element_is_visible_fails_when_it_is_hidden() {
    let app = html(VISIBILITY);

    app.visit("/").assert_visible("#hidden").await;
}

#[tokio::test]
#[should_panic(expected = "expected `#non-existent` to be on the page, but it isn't")]
async fn asserting_an_element_is_present_fails_when_it_is_not() {
    let app = html(VISIBILITY);

    app.visit("/").assert_present("#non-existent").await;
}

#[tokio::test]
#[should_panic(expected = "expected `#visible` not to be on the page, but it is")]
async fn asserting_an_element_is_not_present_fails_when_it_is() {
    let app = html(VISIBILITY);

    app.visit("/").assert_not_present("#visible").await;
}

#[tokio::test]
#[should_panic(expected = "expected `#visible` not to be visible, but it is")]
async fn asserting_an_element_is_missing_fails_when_it_is_visible() {
    let app = html(VISIBILITY);

    app.visit("/").assert_missing("#visible").await;
}

#[tokio::test]
async fn checked_assertions_find_a_checkbox_by_name_data_test_or_css() {
    let app = html(
        r#"<input data-test="terms" type="checkbox" name="terms" checked>
        <input type="checkbox" name="news">
        <input type="checkbox" name="color" value="red" checked><input type="checkbox" name="color" value="blue">"#,
    );

    app.visit("/")
        .assert_checked("@terms")
        .assert_not_checked("news")
        .assert_checked("input[name=color][value=red]")
        .assert_not_checked("input[name=color][value=blue]")
        .await;
}

#[tokio::test]
#[should_panic(expected = "expected `@terms` to be checked, but it isn't")]
async fn asserting_a_checkbox_is_checked_fails_when_it_is_not() {
    let app = html(r#"<input data-test="terms" type="checkbox" name="terms">"#);

    app.visit("/").assert_checked("@terms").await;
}

#[tokio::test]
#[should_panic(expected = "expected `terms` not to be checked, but it is")]
async fn asserting_a_checkbox_is_not_checked_fails_when_it_is() {
    let app = html(r#"<input type="checkbox" name="terms" checked>"#);

    app.visit("/").assert_not_checked("terms").await;
}

const LABELLED: &str = r#"<label><input type="checkbox" name="topics" value="birds" checked> Birds</label>
<label><input type="checkbox" name="topics" value="plants"> Plants</label>
<label for="city">City</label><input id="city" name="town" value="Lisbon">
<p id="note">Not a checkbox</p>"#;

#[tokio::test]
async fn fields_are_found_by_the_text_of_their_labels() {
    let app = html(LABELLED);

    app.visit("/")
        .assert_checked("Birds")
        .assert_not_checked("Plants")
        .assert_value("City", "Lisbon")
        .check("Plants")
        .assert_checked("Plants")
        .await;
}

#[tokio::test]
#[should_panic(expected = "expected `Birds` not to be checked, but it is")]
async fn asserting_a_checkbox_found_by_its_label_is_not_checked_fails_when_it_is() {
    let app = html(LABELLED);

    app.visit("/").assert_not_checked("Birds").await;
}

#[tokio::test]
#[should_panic(expected = "`#note` isn't a checkbox or radio button")]
async fn asserting_that_something_other_than_a_checkbox_is_not_checked_fails() {
    let app = html(LABELLED);

    app.visit("/").assert_not_checked("#note").await;
}

#[tokio::test]
async fn assert_indeterminate_accepts_a_checkbox_that_a_script_made_indeterminate() {
    let app = html(
        r#"<input type="checkbox" name="terms" id="terms"><script>document.getElementById("terms").indeterminate = true;</script>"#,
    );

    app.visit("/").assert_indeterminate("terms").await;
}

#[tokio::test]
#[should_panic(expected = "expected `terms` to be indeterminate, but it isn't")]
async fn asserting_a_checkbox_is_indeterminate_fails_when_it_is_not() {
    let app = html(r#"<input type="checkbox" name="terms">"#);

    app.visit("/").assert_indeterminate("terms").await;
}

const RADIOS: &str = r#"<input type="radio" name="color" value="red" checked><input type="radio" name="color" value="blue">
    <input type="radio" data-testid="shade" name="shade" value="light"><input type="radio" data-testid="shade" name="shade" value="dark" checked>
    <input type="radio" name="size" value="small"><input type="radio" name="size" value="large">"#;

#[tokio::test]
async fn radio_assertions_check_the_selected_value_of_a_group() {
    let app = html(RADIOS);

    app.visit("/")
        .assert_radio_selected("color", "red")
        .assert_radio_selected("@shade", "dark")
        .assert_radio_not_selected("size")
        .await;
}

#[tokio::test]
#[should_panic(expected = "expected the radio button `color` with the value `blue` to be selected, but it isn't")]
async fn asserting_a_radio_is_selected_fails_when_it_is_not() {
    let app = html(RADIOS);

    app.visit("/").assert_radio_selected("color", "blue").await;
}

#[tokio::test]
#[should_panic(expected = "expected no radio button in `color` to be selected, but one is")]
async fn asserting_no_radio_is_selected_fails_when_one_is() {
    let app = html(RADIOS);

    app.visit("/").assert_radio_not_selected("color").await;
}

#[tokio::test]
async fn asserting_no_radio_is_selected_fails_when_none_of_the_matches_is_a_radio_button() {
    let app = html(
        r#"<fieldset id="terms"><input type="radio" name="terms" value="net30" checked></fieldset>
        <h2>Express</h2><label>Express <input type="radio" name="shipping"></label>"#,
    );

    let page = app.visit("/").assert_radio_not_selected("Express").await;
    let (message, _) = failure(page.assert_radio_not_selected("terms")).await;

    assert!(
        message.contains("`terms` isn't a checkbox or radio button"),
        "{message}"
    );
}

const GROUPS: &str = r#"<input type="checkbox" name="roles[]" value="admin" checked>
    <input type="checkbox" name="roles[]" value="editor"><input type="checkbox" name="roles[]" value="author" id="author">
    <input type="radio" name="size" value="small" checked><input type="radio" name="size" value="large">
    <script>author.indeterminate = true</script>"#;

#[tokio::test]
async fn a_value_picks_one_field_of_a_group() {
    let app = html(GROUPS);

    app.visit("/")
        .assert_checked(("roles[]", "admin"))
        .assert_not_checked(("roles[]", "editor"))
        .assert_indeterminate(("roles[]", "author"))
        .assert_radio_not_selected(("size", "large"))
        .check(("roles[]", "editor"))
        .uncheck(("roles[]", "admin"))
        .assert_checked(("roles[]", "editor"))
        .assert_not_checked(("roles[]", "admin"))
        .await;
}

#[tokio::test]
async fn a_value_narrows_every_part_of_a_selector_list() {
    let app = html(
        r#"<input type="checkbox" name="taxes" value="vat" checked>
        <input type="checkbox" name="taxes" value="city">
        <input type="checkbox" name="fees" value="late">"#,
    );

    let list = "[name=taxes], [name=fees]";
    let page = app
        .visit("/")
        .assert_not_checked((list, "city"))
        .check((list, "city"))
        .check((list, "late"))
        .uncheck((list, "vat"))
        .assert_checked("[value=city]")
        .assert_checked("[value=late]")
        .assert_not_checked("[value=vat]")
        .await;

    for (steps, expected) in [
        (
            page.assert_checked((list, "other")),
            "no element matches `[name=taxes], [name=fees]` with the value `other`",
        ),
        (
            page.check(("[name=taxes], [name=", "city")),
            "`[name=taxes], [name=` isn't a valid CSS selector",
        ),
    ] {
        let (message, _) = failure(steps).await;
        assert!(message.contains(expected), "{message}");
    }
}

#[tokio::test]
async fn a_failed_assertion_names_the_value_of_the_field() {
    let app = html(GROUPS);

    let page = app.visit("/").await;

    for (steps, expected) in [
        (
            page.assert_checked(("roles[]", "editor")),
            "`assert_checked((\"roles[]\", \"editor\"))` failed: expected `roles[]` with the value `editor` to be checked, but it isn't",
        ),
        (
            page.assert_radio_not_selected(("size", "small")),
            "expected the radio button `size` with the value `small` not to be selected, but it is",
        ),
        (
            page.check(("roles[]", "owner")),
            "`check((\"roles[]\", \"owner\"))` failed: no element matches `roles[]` with the value `owner`",
        ),
    ] {
        let (message, _) = failure(steps).await;
        assert!(message.contains(expected), "{message}");
    }
}

const COUNTRY: &str = r#"<select name="country" id="country">
        <option value="us">United States</option>
        <option value="ca" selected>Canada</option>
        <option value="mx">Mexico</option>
    </select>"#;

#[tokio::test]
async fn selected_assertions_check_the_value_of_a_select_box() {
    let app = html(COUNTRY);

    app.visit("/")
        .assert_selected("country", "ca")
        .assert_not_selected("country", "us")
        .assert_not_selected("country", "mx")
        .await;
}

#[tokio::test]
#[should_panic(expected = "expected `us` to be selected in `country`, but `ca` is")]
async fn asserting_a_select_box_has_a_value_selected_fails_when_it_does_not() {
    let app = html(COUNTRY);

    app.visit("/").assert_selected("country", "us").await;
}

#[tokio::test]
#[should_panic(expected = "expected `ca` not to be selected in `country`, but it is")]
async fn asserting_a_select_box_does_not_have_a_value_selected_fails_when_it_does() {
    let app = html(COUNTRY);

    app.visit("/").assert_not_selected("country", "ca").await;
}

const VALUES: &str = r#"<input id="name" value="John Doe">
    <textarea id="description">Product description</textarea>
    <select id="category"><option value="electronics" selected>Electronics</option><option value="books">Books</option></select>"#;

#[tokio::test]
async fn value_assertions_read_inputs_textareas_and_select_boxes() {
    let app = html(VALUES);

    app.visit("/")
        .assert_value("#name", "John Doe")
        .assert_value("#description", "Product description")
        .assert_value("#category", "electronics")
        .assert_value_is_not("#name", "Jane Doe")
        .assert_value_is_not("#description", "Another description")
        .assert_value_is_not("#category", "books")
        .await;
}

#[tokio::test]
#[should_panic(expected = "expected `#name` to have the value `Jane Doe`, but it has `John Doe`")]
async fn asserting_a_field_has_a_value_fails_when_it_does_not() {
    let app = html(VALUES);

    app.visit("/").assert_value("#name", "Jane Doe").await;
}

#[tokio::test]
#[should_panic(expected = "expected `#name` not to have the value `John Doe`, but it does")]
async fn asserting_a_field_does_not_have_a_value_fails_when_it_does() {
    let app = html(VALUES);

    app.visit("/").assert_value_is_not("#name", "John Doe").await;
}

#[tokio::test]
async fn enabled_and_disabled_assertions_check_fields_and_buttons() {
    let app = html(
        r#"<input name="name"><textarea name="description"></textarea><select name="category"></select>
        <input name="locked" disabled><textarea name="notes" disabled></textarea><select name="tier" disabled></select>
        <fieldset disabled><input name="inside"></fieldset>
        <button>Submit</button><input type="submit" value="Save"><input type="button" value="Cancel">
        <button disabled>Delete</button><input type="submit" value="Archive" disabled><span role="button" aria-disabled="true">Share</span>"#,
    );

    app.visit("/")
        .assert_enabled("name")
        .assert_enabled("description")
        .assert_enabled("category")
        .assert_disabled("locked")
        .assert_disabled("notes")
        .assert_disabled("tier")
        .assert_disabled("inside")
        .assert_button_enabled("Submit")
        .assert_button_enabled("Save")
        .assert_button_enabled("Cancel")
        .assert_button_disabled("Delete")
        .assert_button_disabled("Archive")
        .assert_button_disabled("Share")
        .await;
}

#[tokio::test]
#[should_panic(expected = "expected `name` to be enabled, but it's disabled")]
async fn asserting_a_field_is_enabled_fails_when_it_is_disabled() {
    let app = html(r#"<input name="name" disabled>"#);

    app.visit("/").assert_enabled("name").await;
}

#[tokio::test]
#[should_panic(expected = "expected `name` to be disabled, but it's enabled")]
async fn asserting_a_field_is_disabled_fails_when_it_is_enabled() {
    let app = html(r#"<input name="name">"#);

    app.visit("/").assert_disabled("name").await;
}

#[tokio::test]
#[should_panic(expected = "expected `Submit` to be enabled, but it's disabled")]
async fn asserting_a_button_is_enabled_fails_when_it_is_disabled() {
    let app = html("<button disabled>Submit</button>");

    app.visit("/").assert_button_enabled("Submit").await;
}

#[tokio::test]
#[should_panic(expected = "expected `Submit` to be disabled, but it's enabled")]
async fn asserting_a_button_is_disabled_fails_when_it_is_enabled() {
    let app = html("<button>Submit</button>");

    app.visit("/").assert_button_disabled("Submit").await;
}

#[tokio::test]
async fn button_assertions_check_the_visible_button() {
    let app = html(
        r#"<dialog><button disabled>Delete</button><button>Archive</button></dialog>
        <dialog open><button>Delete</button><button disabled>Archive</button></dialog>"#,
    );

    app.visit("/")
        .assert_button_enabled("Delete")
        .assert_button_disabled("Archive")
        .await;
}

#[tokio::test]
async fn field_assertions_check_the_visible_field_that_a_step_used() {
    let app = html(
        r#"<form style="display: none">
            <input name="q">
            <select name="unit"><option>h</option><option>d</option></select>
            <input type="radio" name="plan" value="pro">
            <label>Terms <input type="checkbox" style="display: none"></label>
            <label>City <input disabled></label>
        </form>
        <form>
            <input name="q">
            <select name="unit"><option>h</option><option>d</option></select>
            <input type="radio" name="plan" value="pro">
            <label>Terms <input type="checkbox" style="display: none"></label>
            <label>City <input></label>
        </form>
        <input type="hidden" name="token" value="abc">"#,
    );

    let page = app
        .visit("/")
        .fill("q", "acme")
        .assert_value("q", "acme")
        .select("unit", "d")
        .assert_selected("unit", "d")
        .radio("plan", "pro")
        .assert_radio_selected("plan", "pro")
        .check("Terms")
        .assert_checked("Terms")
        .assert_enabled("City")
        .assert_value("token", "abc")
        .await;
    assert_eq!(page.value("q").await, "acme");

    let (message, _) = failure(page.assert_value_is_not("q", "acme")).await;
    assert!(
        message.contains("expected `q` not to have the value `acme`, but it does"),
        "{message}"
    );
}

#[tokio::test]
async fn button_assertions_check_the_first_button_when_none_is_visible() {
    let app = html(
        r"<dialog><button disabled>Delete</button><button>Archive</button></dialog>
        <dialog><button>Delete</button><button disabled>Archive</button></dialog>",
    );

    app.visit("/")
        .assert_button_disabled("Delete")
        .assert_button_enabled("Archive")
        .await;
}

#[tokio::test]
#[should_panic(expected = "no element matches `Delete`")]
async fn button_assertions_fail_when_no_button_matches() {
    let app = html("<button>Save</button>");

    app.visit("/").assert_button_enabled("Delete").await;
}

#[tokio::test]
async fn assert_button_enabled_waits_for_a_button_that_a_script_enables() {
    let app = html(
        r#"<button disabled>Submit</button><script>setTimeout(() => document.querySelector("button").disabled = false, 800);</script>"#,
    );

    app.visit("/").assert_button_enabled("Submit").await;
}

#[tokio::test]
async fn the_page_source_has_the_comments_around_the_html_element() {
    let app = routes(|route| {
        route.get("/", || async {
            Html("<!DOCTYPE html><!-- Built from 4f9a2c1 --><html><body>Docs</body></html><!-- Served by web-2 -->")
        });
    });

    app.visit("/")
        .assert_source_has("<!DOCTYPE html><!-- Built from 4f9a2c1 --><html>")
        .assert_source_has("</html><!-- Served by web-2 -->")
        .await;
}

#[tokio::test]
async fn a_step_leaves_no_mark_on_its_element() {
    const BUTTON: &str = r#"<button type="button" onclick="document.title = this.outerHTML">Toggle</button>"#;

    let app = html(BUTTON);

    app.visit("/")
        .click("Toggle")
        .assert_title(BUTTON)
        .assert_source_has(BUTTON)
        .await;
}

#[tokio::test]
async fn a_button_assertion_leaves_the_page_unchanged() {
    let app = html(r#"<button type="button" id="toggle">Toggle</button>"#);

    let page = app.visit("/").await;
    page.assert_button_enabled("Toggle").await;
    assert_eq!(page.attribute("#toggle", "data-laravel-browser").await, None);
}

const FOCUS: &str = r#"<input type="text" name="firstname" id="firstname" data-test="firstname" autofocus>
    <input type="text" name="lastname" id="lastname" data-test="lastname">
    <button type="button" autofocus>Save changes</button><button type="button">Cancel</button>"#;

#[tokio::test]
async fn focus_assertions_check_which_element_has_the_focus() {
    let app = html(
        r#"<input type="text" name="firstname" data-test="firstname" autofocus><input type="text" data-test="lastname">"#,
    );

    app.visit("/")
        .assert_focused("@firstname")
        .assert_not_focused("@lastname")
        .await;
}

#[tokio::test]
async fn focus_assertions_find_an_element_by_its_text() {
    let app = html(r#"<button type="button" autofocus>Save changes</button><button type="button">Cancel</button>"#);

    app.visit("/")
        .assert_focused("Save changes")
        .assert_not_focused("Cancel")
        .await;
}

#[tokio::test]
#[should_panic(expected = "expected `@lastname` to be focused, but it isn't")]
async fn asserting_an_element_is_focused_fails_when_it_is_not() {
    let app = html(FOCUS);

    app.visit("/").assert_focused("@lastname").await;
}

#[tokio::test]
#[should_panic(expected = "expected `@firstname` not to be focused, but it is")]
async fn asserting_an_element_is_not_focused_fails_when_it_is() {
    let app = html(r#"<input type="text" name="firstname" data-test="firstname" autofocus>"#);

    app.visit("/").assert_not_focused("@firstname").await;
}

#[tokio::test]
async fn assert_script_compares_the_value_a_script_returns() {
    let app = html(
        r#"<div id="content" data-count="42" data-value="2.5">Hello World</div>
        <ul id="list"><li>Item 1</li><li>Item 2</li><li>Item 3</li></ul>"#,
    );

    app.visit("/")
        .assert_script("document.querySelector('#content').textContent === 'Hello World'", true)
        .assert_script("document.querySelector('#content').textContent", "Hello World")
        .assert_script(
            "parseInt(document.querySelector('#content').getAttribute('data-count'))",
            42,
        )
        .assert_script(
            "parseFloat(document.querySelector('#content').getAttribute('data-value'))",
            2.5,
        )
        .assert_script("document.querySelector('#non-existent')", ())
        .assert_script(
            "\n    Array.from(document.querySelectorAll('#list li')).map(el => el.textContent)\n",
            ["Item 1", "Item 2", "Item 3"],
        )
        .assert_script("() => document.title", "")
        .assert_script("return 1 + 1", 2)
        .await;
}

#[tokio::test]
async fn assert_script_compares_numbers_by_value() {
    let app = html("Numbers");

    let page = app
        .visit("/")
        .assert_script("1 + 1", 2.0)
        .assert_script("-3", -3.0)
        .assert_script(
            "({ total: 20, lines: [{ price: 10 }, { price: 2.5 }] })",
            json!({ "lines": [{ "price": 10.0 }, { "price": 2.5 }], "total": 20.0 }),
        )
        .await;

    let differing = [
        ("2", json!(2.5)),
        ("2", json!("2")),
        ("1", json!(true)),
        ("[1, 2]", json!([1.0])),
        ("[1]", json!([1.0, 2.0])),
        ("[1, 2]", json!([2.0, 1.0])),
        ("({ a: 1, b: 2 })", json!({ "a": 1.0 })),
        ("({ a: 1 })", json!({ "a": 1.0, "b": 2.0 })),
        ("({ a: 1 })", json!({ "b": 1.0 })),
        // As an `f64`, this ID would equal the one that JavaScript rounded...
        ("9007199254740993", json!(9_007_199_254_740_993_u64)),
    ];
    join_all(differing.iter().map(async |(script, expected)| {
        let (message, _) = failure(page.assert_script(script, expected)).await;
        assert!(
            message.contains(&format!("expected the script to return `{expected}`")),
            "{script}: {message}"
        );
    }))
    .await;
}

#[tokio::test]
#[should_panic(expected = "expected the script to return `true`, but it returned `false`")]
async fn asserting_a_script_returns_true_fails_when_it_returns_false() {
    let app = html(r#"<div id="content">Hello World</div>"#);

    app.visit("/")
        .assert_script(
            "document.querySelector('#content').textContent === 'Hello Universe'",
            true,
        )
        .await;
}

#[tokio::test]
#[should_panic(expected = "expected the script to return `\"Hello Universe\"`, but it returned `\"Hello World\"`")]
async fn asserting_the_value_of_a_script_fails_when_it_differs() {
    let app = html(r#"<div id="content">Hello World</div>"#);

    app.visit("/")
        .assert_script("document.querySelector('#content').textContent", "Hello Universe")
        .await;
}

#[tokio::test]
async fn asserts_that_a_clean_page_has_no_console_logs_or_javascript_errors() {
    let app = html("<div>Clean</div>");

    app.visit("/")
        .assert_see("Clean")
        .assert_no_console_logs()
        .assert_no_javascript_errors()
        .await;
}

#[tokio::test]
async fn assert_no_console_logs_fails_on_a_new_tab_that_logs() {
    let app = routes(|route| {
        route.get("/", || async { Html(r#"<a href="/log" target="_blank">Open</a>"#) });
        route.get("/log", || async {
            Html(r#"<script>console.log("Hello from the new tab");</script><div>Logged</div>"#)
        });
    });

    let page = app.visit("/").click("Open").assert_see("Logged").await;
    let (message, _) = failure(page.assert_no_console_logs()).await;
    assert!(message.contains("Hello from the new tab"), "{message}");
}

#[tokio::test]
async fn assert_no_console_logs_fails_on_a_page_that_logs() {
    let app = html(r#"<script>console.log("Hello, World!");</script><div>Logged</div>"#);

    let page = app.visit("/").await;
    page.assert_see("Logged").await;
    let (message, elapsed) = failure(async move {
        page.assert_no_console_logs().await;
    })
    .await;
    assert!(
        message
            .contains("the browser step `assert_no_console_logs()` failed: expected no console messages, but found 1:"),
        "{message}"
    );
    assert!(message.contains("Hello, World!"), "{message}");
    assert!(elapsed.as_secs_f64() < 4.0, "the assertion took {elapsed:?}");
}

#[tokio::test]
async fn a_failed_step_shows_at_most_60_characters_of_each_argument() {
    let app = html("<div>Hello</div>");

    let page = app.visit("/").await;
    let [fits, long, cut] = [60, 61, 60].map(|count| "é".repeat(count));

    let (message, _) = failure(page.assert_see(&long)).await;
    let expected = format!("the browser step `assert_see(\"{cut}…\")` failed: expected to see `{long}`");
    assert!(message.contains(&expected), "{message}");

    let (message, _) = failure(page.script::<u32>(&format!("'{long}'"))).await;
    let expected = format!("`script(\"'{}…\")` failed", "é".repeat(59));
    assert!(message.contains(&expected), "{message}");

    let (message, _) = failure(async { drop(page.assert_script(&fits, &long)) }).await;
    let expected = format!("`assert_script(\"{fits}\", \"{cut}…\")`");
    assert!(message.contains(&expected), "{message}");

    let (message, _) = failure(async { drop(page.check(("roles[]", &long))) }).await;
    let expected = format!("`check((\"roles[]\", \"{}…)`", "é".repeat(47));
    assert!(message.contains(&expected), "{message}");

    let options = ["a".repeat(30), "b".repeat(30)];
    let (message, _) = failure(async { drop(page.select("country", &options)) }).await;
    let expected = format!("`select(\"country\", [\"{}\", \"{}…)`", options[0], "b".repeat(24));
    assert!(message.contains(&expected), "{message}");
}

#[tokio::test]
async fn a_worker_writes_to_the_console_and_throws_errors_as_its_page_does() {
    let app = html(
        r#"<p id="state"></p>
        <script>
            const script = "console.log('Resizing'); setTimeout(() => postMessage('done'), 100); throw new Error('Out of memory')";
            new Worker(URL.createObjectURL(new Blob([script]))).onmessage = ({ data }) => { state.textContent = data; };
        </script>"#,
    );

    let page = app.visit("/").assert_see("done").await;
    let (logs, _) = failure(page.assert_no_console_logs()).await;
    assert!(logs.contains("expected no console messages, but found 1:"), "{logs}");
    assert!(logs.contains("Resizing"), "{logs}");
    let (errors, _) = failure(page.assert_no_javascript_errors()).await;
    assert!(
        errors.contains("expected no JavaScript errors, but found 1:"),
        "{errors}"
    );
    assert!(errors.contains("Out of memory"), "{errors}");
}

#[tokio::test]
async fn assert_no_console_logs_keeps_logs_across_navigation() {
    let app = routes(|route| {
        route.get("/first", || async {
            Html(r#"<script>console.log("Hello from first page");</script><div>first</div>"#)
        });
        route.get("/second", || async { Html("<div>second</div>") });
    });

    let page = app.visit("/first").await;
    page.navigate("/second").assert_see("second").await;
    let (message, _) = failure(async move {
        page.assert_no_console_logs().await;
    })
    .await;
    assert!(message.contains("but found 1:"), "{message}");
    assert!(message.contains("Hello from first page"), "{message}");
}

#[tokio::test]
async fn assert_no_javascript_errors_fails_on_a_page_that_throws() {
    let app = html("<script>wqd,s;</script><div>Thrown</div>");

    let page = app.visit("/").await;
    page.assert_see("Thrown").await;
    let (message, elapsed) = failure(async move {
        page.assert_no_javascript_errors().await;
    })
    .await;
    assert!(
        message.contains(
            "the browser step `assert_no_javascript_errors()` failed: expected no JavaScript errors, but found 1:"
        ),
        "{message}"
    );
    assert!(message.contains("wqd is not defined"), "{message}");
    assert!(elapsed.as_secs_f64() < 4.0, "the assertion took {elapsed:?}");
}

#[tokio::test]
async fn assert_no_javascript_errors_fails_on_an_unhandled_promise_rejection() {
    let app = html(r#"<script>Promise.reject(new Error("Unhandled promise rejection"));</script><div>Rejected</div>"#);

    let page = app.visit("/").await;
    page.assert_see("Rejected").await;
    let (message, _) = failure(async move {
        page.assert_no_javascript_errors().await;
    })
    .await;
    assert!(message.contains("but found 1:"), "{message}");
    assert!(message.contains("Unhandled promise rejection"), "{message}");
}

#[tokio::test]
async fn assert_no_javascript_errors_keeps_errors_across_navigation() {
    let app = routes(|route| {
        route.get("/first", || async { Html("<script>wqd,s;</script><div>first</div>") });
        route.get("/second", || async { Html("<div>second</div>") });
    });

    let page = app.visit("/first").await;
    page.navigate("/second").assert_see("second").await;
    let (message, _) = failure(async move {
        page.assert_no_javascript_errors().await;
    })
    .await;
    assert!(message.contains("but found 1:"), "{message}");
    assert!(message.contains("wqd is not defined"), "{message}");
}

#[tokio::test]
#[should_panic(expected = "expected no JavaScript errors, but found 1:")]
async fn assert_no_javascript_errors_fails_on_a_thrown_error() {
    let app = html(r#"<div><h1>Smoke Test</h1><script>throw new Error("This is a JavaScript error.");</script></div>"#);

    app.visit("/")
        .assert_see("Smoke Test")
        .assert_no_javascript_errors()
        .await;
}

#[tokio::test]
async fn asserts_that_a_page_has_no_broken_images() {
    let app = html(
        r#"<img><img id="late" src="/missing.png">
        <img loading="lazy" style="margin-top: 20000px" src="data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg'/>">
        <script>setTimeout(() => late.src = document.querySelector('[loading]').src, 300)</script>"#,
    );

    app.visit("/").assert_no_broken_images().await;
}

#[tokio::test]
async fn assert_no_broken_images_names_every_image_that_does_not_load() {
    let app = html(
        r#"<img src="/missing.png"><img id="avatar" src="">
        <img src="data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg'/>">
        <img loading="lazy" style="margin-top: 20000px" src="/lazy.png">"#,
    );

    let page = app.visit("/").await;
    let origin = page.script::<String>("location.origin").await;
    let (message, _) = failure(page.assert_no_broken_images()).await;
    assert!(
        message.contains(&format!(
            "expected every image to load, but `{origin}/missing.png`, `<img#avatar>`, `{origin}/lazy.png` didn't"
        )),
        "{message}"
    );
    page.assert_source_has(r#"loading="lazy""#).await;
}

#[tokio::test]
async fn assert_no_smoke_fails_on_a_broken_image_a_javascript_error_or_a_console_log() {
    let app = routes(|route| {
        route.get("/", || async { Html("<p>Clean</p>") });
        route.get("/image", || async { Html(r#"<img src="/missing.png">"#) });
        route.get("/error", || async { Html("<script>throw new Error('Boom')</script>") });
        route.get("/log", || async { Html("<script>console.log('Hello')</script>") });
        route.get("/script", || async { Html(r#"<script src="/missing.js"></script>"#) });
    });

    app.visit("/").assert_no_smoke().await;

    for (path, expected) in [
        ("/image", "expected every image to load"),
        ("/error", "expected no JavaScript errors, but found 1:"),
        ("/log", "expected no console messages, but found 1:"),
        ("/script", "404 (Not Found) (http://localhost/missing.js)"),
    ] {
        let (message, _) = failure(app.visit(path).assert_no_smoke()).await;
        assert!(message.contains(expected), "{message}");
        assert!(message.contains("browser_assertions.rs:"), "{message}");
    }
}

#[tokio::test]
async fn enabled_and_disabled_assertions_check_the_field_a_label_names() {
    let app = html(r#"<label for="nick">Nick</label><input id="nick" disabled><label>Email <input></label>"#);

    let page = app.visit("/").assert_disabled("Nick").assert_enabled("Email").await;
    let (message, _) = crate::support::browser::failure(page.assert_enabled("Nick")).await;

    assert!(
        message.contains("expected `Nick` to be enabled, but it's disabled"),
        "{message}"
    );
}

#[tokio::test]
async fn a_control_is_disabled_when_an_element_around_it_says_so() {
    let app = html(
        r#"<div role="group" aria-disabled="true">
            <button id="inside">Inside</button>
            <div aria-disabled="false"><button id="exception">Exception</button></div>
        </div>"#,
    );

    app.visit("/")
        .assert_disabled("inside")
        .assert_button_disabled("Inside")
        .assert_enabled("exception")
        .await;
}

#[tokio::test]
async fn text_and_elements_in_an_open_shadow_root_are_seen() {
    let app = html(
        r#"<div id="host"><template shadowrootmode="open"><p data-test="words">Shadow words</p><slot></slot></template><b>Slotted words</b></div>"#,
    );

    let page = app
        .visit("/")
        .assert_see("Shadow words")
        .assert_see("Slotted words")
        .assert_see_in("#host", "Shadow words")
        .assert_visible("@words")
        .assert_count("@words", 1)
        .await;
    let (message, _) = crate::support::browser::failure(page.assert_dont_see("Shadow words")).await;

    assert!(message.contains("expected not to see `Shadow words`"), "{message}");
}

#[tokio::test]
async fn an_element_without_a_box_of_its_own_is_as_visible_as_its_content() {
    let app = html(
        r#"<style>.contents { display: contents; }</style>
        <div id="shown" class="contents">Shown words</div>
        <div id="nested" class="contents"><p>Nested words</p></div>
        <div id="empty" class="contents"></div>
        <div style="visibility: hidden"><div id="invisible" class="contents">Invisible words</div></div>
        <div style="display: none"><div id="hidden" class="contents">Hidden words</div></div>
        <div id="host" class="contents"><template shadowrootmode="open">Root words<slot></slot></template></div>"#,
    );

    let page = app
        .visit("/")
        .assert_see("Shown words")
        .assert_visible("#shown")
        .assert_visible("#nested")
        .assert_visible("#host")
        .assert_missing("#empty")
        .assert_missing("#invisible")
        .assert_missing("#hidden")
        .assert_dont_see("Invisible words")
        .assert_dont_see("Hidden words")
        .await;
    let (message, _) = crate::support::browser::failure(page.assert_dont_see("Shown words")).await;

    assert!(message.contains("expected not to see `Shown words`"), "{message}");
}

#[tokio::test]
async fn checked_assertions_read_custom_checkboxes_switches_and_radios() {
    let app = html(
        r#"<button role="checkbox" aria-checked="false" id="terms" onclick="this.ariaChecked = this.ariaChecked !== 'true'">Terms</button>
        <button role="switch" aria-checked="true" id="alerts">Alerts</button>
        <button role="checkbox" aria-checked="mixed" id="all">All</button>
        <button role="radio" aria-checked="true" name="size" value="s">S</button>
        <button role="radio" aria-checked="false" name="size" value="m">M</button>
        <button role="radio" aria-checked="false" name="color" value="red">Red</button>"#,
    );

    let page = app
        .visit("/")
        .assert_not_checked("terms")
        .check("terms")
        .assert_checked("terms")
        .uncheck("terms")
        .assert_not_checked("terms")
        .assert_checked("alerts")
        .assert_indeterminate("all")
        .assert_radio_selected("size", "s")
        .assert_radio_not_selected("color")
        .await;

    for steps in [
        page.assert_checked("terms"),
        page.assert_not_checked("alerts"),
        page.assert_radio_selected("size", "m"),
        page.assert_radio_not_selected("size"),
    ] {
        let (message, _) = crate::support::browser::failure(steps).await;

        assert!(message.contains("expected"), "{message}");
    }
}

#[tokio::test]
async fn focus_assertions_check_the_field_a_label_names() {
    let app = html(
        r#"<label for="nick">Nick</label><input id="nick"><label for="email">Email</label><input id="email">
        <label>Terms <span id="help" tabindex="0">Help</span><input type="checkbox"></label>"#,
    );

    let page = app
        .visit("/")
        .execute("nick.focus()")
        .assert_focused("Nick")
        .assert_not_focused("Email")
        .await;
    let (message, _) = failure(page.assert_not_focused("Nick")).await;
    assert!(
        message.contains("expected `Nick` not to be focused, but it is"),
        "{message}"
    );

    page.execute("help.focus()").assert_focused("#help").await;
}

#[tokio::test]
async fn asserting_a_radio_found_by_its_label_is_not_selected_fails_when_it_is() {
    let app = html(
        r#"<label><input type="radio" name="color" value="red" checked> Red</label>
        <label><input type="radio" name="color" value="blue"> Blue</label>"#,
    );

    let page = app.visit("/").assert_radio_not_selected("Blue").await;
    let (message, _) = failure(page.assert_radio_not_selected("Red")).await;

    assert!(
        message.contains("expected no radio button in `Red` to be selected, but one is"),
        "{message}"
    );
}

#[tokio::test]
async fn selected_assertions_check_every_option_of_a_multiple_select_box() {
    let app = html(
        r#"<select id="roles" multiple>
            <option value="admin">Admin</option><option value="editor" selected>Editor</option><option value="author" selected>Author</option>
        </select>
        <select id="tags" multiple><option value="new">New</option></select>"#,
    );

    let page = app
        .visit("/")
        .assert_selected("roles", "editor")
        .assert_selected("roles", "author")
        .assert_not_selected("roles", "admin")
        .assert_not_selected("tags", "new")
        .await;

    for (steps, expected) in [
        (
            page.assert_not_selected("roles", "author"),
            "expected `author` not to be selected in `roles`, but it is",
        ),
        (
            page.assert_selected("roles", "admin"),
            "expected `admin` to be selected in `roles`, but `editor`, `author` are",
        ),
        (
            page.assert_selected("tags", "new"),
            "expected `new` to be selected in `tags`, but nothing is",
        ),
    ] {
        let (message, _) = failure(steps).await;

        assert!(message.contains(expected), "{message}");
    }
}

#[tokio::test]
async fn text_is_found_beside_and_inside_a_tree_deeper_than_the_stack() {
    let app = html(
        r#"<button>Expand</button><div id="tree" hidden></div>
        <script>
            let parent = tree;
            for (let level = 1; level <= 12000; level++) {
                const child = document.createElement('div');
                child.append(`level ${level}`);
                parent.append(child);
                parent = child;
            }
        </script>"#,
    );

    app.visit("/")
        .assert_button_enabled("Expand")
        .assert_present("level 12000")
        .assert_dont_see("level 12000")
        .assert_dont_see_in("#tree", "level 12001")
        .await;
}

#[tokio::test]
async fn a_line_break_a_block_or_a_cell_separates_the_words_around_it() {
    let app = html(
        r"<address>Lantern Labs<br>Main Street 49</address>
        <table><tr><td>Ada</td><td>Support</td></tr></table><ul><li>One</li><li>Two</li></ul>
        <p>evalu<em>at</em><span hidden>x</span>ion<br style='display: none'>s</p>
        <p style='display: flex'><span>$</span><span>10</span></p>",
    );

    app.visit("/")
        .assert_see("Lantern Labs Main Street 49")
        .assert_dont_see("LabsMain")
        .assert_see("Ada Support")
        .assert_see("One Two")
        .assert_see("evaluations")
        .assert_see("$10")
        .assert_see("$ 10")
        .await;
}

#[tokio::test]
async fn characters_that_show_nothing_dont_split_a_word() {
    let app = html(
        "<p>evalu&shy;ation shelf&zwnj;ful &lrm;C++&lrm; user_&#8203;name &#10084;</p><button>Pay&shy;ment</button>",
    );

    app.visit("/")
        .assert_see("evaluation shelfful C++ user_name")
        .assert_dont_see("\u{2764}\u{fe0f}")
        .press("Payment")
        .await;
}

#[tokio::test]
async fn text_is_found_by_its_letters_whatever_their_case_or_form() {
    let app = html("<p>Cafe&#769; ΚΟΣΜΟΣ Große STRAẞE ﬁnal</p><button>Re&#769;sume&#769;</button>");

    app.visit("/")
        .assert_see("Café")
        .assert_see("ΚΟΣ")
        .assert_see("GROSSE Straße")
        .assert_see("final")
        .press("Résumé")
        .await;
}

#[tokio::test]
async fn text_that_the_browser_draws_something_else_for_is_not_seen() {
    let app = html(
        r#"<canvas>Sales by day</canvas><video>No video</video><progress>Half done</progress>
        <label>Bio <textarea>First words</textarea></label>
        <select size="2"><option>This week</option><option>Right now</option></select>"#,
    );

    app.visit("/")
        .assert_dont_see("Sales by day")
        .assert_dont_see("No video")
        .assert_dont_see("Half done")
        .assert_see("Right now")
        .fill("Bio", "New words")
        .assert_dont_see("First words")
        .await;
}

#[tokio::test]
async fn an_element_with_no_opacity_is_not_seen_but_can_be_used() {
    let app = html(
        r#"<div style="opacity: 0"><p id="toast">Copied</p></div><p style="opacity: 0.5">Draft</p>
        <label><input type="checkbox" id="terms" style="opacity: 0"> Terms</label>"#,
    );

    app.visit("/")
        .assert_dont_see("Copied")
        .assert_missing("#toast")
        .assert_see("Draft")
        .check("terms")
        .assert_checked("terms")
        .await;
}

#[tokio::test]
async fn an_element_that_an_ancestor_clips_away_is_not_seen() {
    let app = html(
        r#"<div style="height: 0; overflow: hidden"><p id="panel">Collapsed</p></div>
        <div style="height: 0; overflow: hidden"><p style="position: absolute">Menu</p></div>
        <div style="height: 50px; overflow: hidden"><div style="height: 50px; overflow-y: auto">
            <p style="height: 500px">Top</p><p>Bottom</p>
        </div></div>"#,
    );

    app.visit("/")
        .assert_dont_see("Collapsed")
        .assert_missing("#panel")
        .assert_see("Menu")
        .assert_see("Bottom")
        .await;
}

#[tokio::test]
async fn an_element_whose_text_is_all_hidden_has_nothing_to_see() {
    let app = html(r#"<div id="warnings"><p hidden>Failed</p><script>var failed = true</script></div>"#);

    let page = app.visit("/").assert_see_nothing_in("#warnings").await;
    let (message, _) = failure(page.assert_see_anything_in("#warnings")).await;

    assert!(
        message.contains("expected `#warnings` to contain some text, but it's empty"),
        "{message}"
    );
}

#[tokio::test]
async fn a_straight_line_in_an_svg_is_visible() {
    let app = html(
        r#"<svg width="200" height="60">
            <line id="aisle" x1="10" y1="30" x2="190" y2="30" stroke="black" stroke-width="8" onclick="document.title = 'aisle'"/>
            <rect id="empty-bar" width="50" height="0" fill="red"/>
        </svg>"#,
    );

    app.visit("/")
        .assert_visible("#aisle")
        .click("#aisle")
        .assert_title("aisle")
        .assert_missing("#empty-bar")
        .await;
}

#[tokio::test]
async fn text_assertions_leave_out_hidden_text_inside_a_visible_element() {
    let app = html(
        r#"<p id="attribute">Total <span hidden>x</span>due</p>
        <p>Paid <span style="display: none">x</span>today</p>
        <p>Sent <span style="visibility: hidden">x</span>back</p>
        <p>Kept <span style="display: contents">right</span> here</p>
        <div style="visibility: hidden">Concealed <b style="visibility: visible">Revealed</b></div>
        <details><summary>More</summary>Folded words <i>and others</i></details>"#,
    );

    let page = app
        .visit("/")
        .assert_see("Total due")
        .assert_see_in("#attribute", "Total due")
        .assert_see("Paid today")
        .assert_see("Sent back")
        .assert_see("Kept right here")
        .assert_see("Revealed")
        .assert_see("More")
        .assert_dont_see("xdue")
        .assert_dont_see("xtoday")
        .assert_dont_see("xback")
        .assert_dont_see("Concealed")
        .assert_dont_see("Folded words")
        .await;

    let (message, _) = failure(page.assert_dont_see("Total due")).await;
    assert!(message.contains("expected not to see `Total due`"), "{message}");

    let (message, _) = failure(page.assert_see("xdue")).await;
    assert!(message.contains("expected to see `xdue`"), "{message}");

    let (message, _) = failure(page.assert_dont_see_in("#attribute", "xdue")).await;
    assert!(
        message.contains("expected not to see `xdue` in `#attribute`"),
        "{message}"
    );

    page.execute("document.querySelector('details').open = true")
        .assert_see("Folded words and others")
        .await;
}

/// A form whose fields are named after the properties and methods that the driver reads from it.
const NAMES_LIKE_PROPERTIES: &str = r#"<title>Booking</title>
<form id="booking" data-kind="stay" role="group" onsubmit="event.preventDefault(); document.getElementById('sent').textContent = 'Sent'">
    <label>Adults <input name="adults" value="2"></label>
    <label>Children <input name="children" value="1"></label>
    FIELDS
    <button>Book</button>
</form>
<p id="sent"></p>
<img name="title" alt="">"#;

#[tokio::test]
async fn a_field_named_after_a_property_of_its_form_shadows_nothing() {
    // The first ones are what a real form might have, and the rest are what else the driver reads...
    let names = [
        "id",
        "action",
        "submit",
        "name",
        "title",
        "parentElement",
        "childNodes",
        "shadowRoot",
        "closest",
        "matches",
        "querySelector",
        "querySelectorAll",
        "textContent",
        "innerHTML",
        "nodeName",
        "nodeType",
        "localName",
        "getAttribute",
        "setAttribute",
        "removeAttribute",
        "hasAttribute",
        "getBoundingClientRect",
        "getClientRects",
        "getRootNode",
        "checkVisibility",
        "scrollIntoView",
        "focus",
        "assignedSlot",
        "readOnly",
        "isContentEditable",
        "disabled",
        "contains",
        "type",
    ];
    let fields: String = names
        .map(|name| format!(r#"<input type="hidden" name="{name}">"#))
        .concat();
    let page = NAMES_LIKE_PROPERTIES.replace("FIELDS", &fields);
    let app = routes(move |route| {
        route.get("/", move || {
            let page = page.clone();
            async move { Html(page) }
        });
    });

    let page = app
        .visit("/")
        .assert_title("Booking")
        .assert_see("Adults")
        .assert_dont_see("Pets")
        .assert_see_in("#booking", "Children")
        .assert_dont_see_in("#booking", "Pets")
        .assert_see_anything_in("#booking")
        .assert_source_in_has("#booking", "Adults")
        .assert_visible("#booking")
        .assert_enabled("#booking")
        .assert_not_focused("#booking")
        .assert_data_attribute("#booking", "kind", "stay")
        .hover("#booking")
        .assert_value("Children", "1")
        .fill("children", "3")
        .assert_value("Children", "3")
        .press("Book")
        .assert_see_in("#sent", "Sent")
        .await;

    assert!(page.text("#booking").await.contains("Adults"));
    let (message, _) = failure(page.assert_see("Pets")).await;
    assert!(message.contains(" (Booking)"), "{message}");
}

#[tokio::test]
async fn a_shadow_root_shows_only_the_text_that_its_slots_take() {
    let app = html(
        r#"<div id="none"><template shadowrootmode="open">Root <slot name="other"></slot></template>Not taken</div>
        <div id="default"><template shadowrootmode="open"><slot>Nothing yet</slot></template></div>
        <div id="filled"><template shadowrootmode="open"><slot>Replaced</slot></template>Taken</div>
        <div><template shadowrootmode="open"><div><template shadowrootmode="open"><slot></slot></template><slot></slot></div></template>Taken twice</div>"#,
    );

    let page = app
        .visit("/")
        .assert_see("Root")
        .assert_see("Nothing yet")
        .assert_see("Taken")
        .assert_see("Taken twice")
        .assert_dont_see("Not taken")
        .assert_dont_see("Replaced")
        .await;
    let (message, _) = crate::support::browser::failure(page.assert_see_in("#none", "Not taken")).await;

    assert!(message.contains("expected to see `Not taken` in `#none`"), "{message}");
}

#[tokio::test]
async fn web_components_are_disabled_as_the_browser_says() {
    let app = html(
        r#"<script>
            customElements.define('ui-field', class extends HTMLElement { static formAssociated = true; });
            customElements.define('ui-button', class extends HTMLElement {
                connectedCallback() {
                    this.attachShadow({ mode: 'open' }).innerHTML = '<button><slot></slot></button>';
                    this.shadowRoot.firstChild.disabled = this.hasAttribute('disabled');
                    this.shadowRoot.firstChild.onclick = () => log.textContent += `${this.textContent};`;
                }
            });
        </script>
        <fieldset id="group" disabled><ui-field id="inside"></ui-field></fieldset>
        <ui-field id="off" disabled></ui-field><ui-field id="on"></ui-field>
        <ui-button disabled>Delete</ui-button><ui-button disabled><b>Archive</b></ui-button>
        <ui-button>Save</ui-button><ui-button><b>Publish</b></ui-button><p id="log"></p>"#,
    );

    let page = app
        .visit("/")
        .assert_disabled("#group")
        .assert_disabled("inside")
        .assert_disabled("off")
        .assert_enabled("on")
        .assert_button_disabled("Delete")
        .assert_button_disabled("Archive")
        .assert_button_enabled("Save")
        .press("Save")
        .press("Publish")
        .assert_see_in("#log", "Save;Publish;")
        .await;
    let (message, _) = crate::support::browser::failure(page.press("Delete")).await;

    assert!(message.contains("visible and enabled"), "{message}");
}
