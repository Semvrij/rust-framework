use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use laravel::Application;
use laravel::axum::response::Html;
use laravel::http::{Redirect, StatusCode};
use laravel::testing::{InteractsWithBrowser, Page};
use laravel::time::ToSpan;
use rstest::rstest;
use serde_json::{Value, json};

use crate::support::TempDir;
use crate::support::browser::{failure, html, routes};

#[tokio::test]
async fn append_adds_text_after_what_an_input_field_holds() {
    let app = html(r#"<input id="name" name="name" type="text" value="John">"#);

    let page = app.visit("/").await;
    page.append("name", " Doe").await;
    assert_eq!(page.value("#name").await, "John Doe");
}

#[tokio::test]
async fn append_fills_an_empty_input_field() {
    let app = html(r#"<input id="name" name="name" type="text">"#);

    let page = app.visit("/").await;
    page.append("#name", "John Doe").await;
    assert_eq!(page.value("#name").await, "John Doe");
}

#[tokio::test]
async fn append_adds_text_after_what_a_textarea_holds() {
    let app = html(r#"<textarea id="message" name="message">Hello</textarea>"#);

    let page = app.visit("/").await;
    page.append("#message", " World").await;
    assert_eq!(page.value("#message").await, "Hello World");
}

#[tokio::test]
async fn typed_values_may_be_owned_strings() {
    let app = html(
        r#"<input id="name" name="name" type="text">
        <textarea id="message" name="message"></textarea>
        <button onclick="document.title = prompt('Title?')">Rename</button>"#,
    );

    let name = String::from("John");
    let page = app.visit("/").await;

    page.fill("#name", &name)
        .append("#name", format!(" {}", "Doe"))
        .type_in("#message", name.clone())
        .type_in_slowly("#message", String::from("!"))
        .press("Rename")
        .accept_prompt(format!("Hello {name}"))
        .assert_title("Hello John")
        .await;

    assert_eq!(page.value("#name").await, "John Doe");
    assert_eq!(page.value("#message").await, "John!");
}

#[tokio::test]
async fn clear_empties_an_input_field() {
    let app = html(r#"<input id="name" name="name" type="text" value="John Doe">"#);

    let page = app.visit("/").await;
    page.clear("#name").await;
    assert_eq!(page.value("#name").await, "");
}

#[tokio::test]
async fn clear_empties_a_textarea() {
    let app = html(r#"<textarea id="message" name="message">Hello World</textarea>"#);

    let page = app.visit("/").await;
    page.clear("#message").await;
    assert_eq!(page.value("#message").await, "");
}

#[tokio::test]
async fn a_cleared_field_can_be_filled() {
    let app = html(r#"<input id="name" name="name" type="text" value="John Doe">"#);

    let page = app.visit("/").await;
    page.clear("#name").fill("#name", "Jane Smith").await;
    assert_eq!(page.value("#name").await, "Jane Smith");
}

#[tokio::test]
async fn fill_sets_the_text_of_an_input_field_and_a_textarea() {
    let app = html(r#"<input id="name" name="name" type="text"><textarea id="message" name="message"></textarea>"#);

    let page = app.visit("/").await;
    page.fill("#name", "John Doe").fill("#message", "Hello World").await;
    assert_eq!(page.value("#name").await, "John Doe");
    assert_eq!(page.value("#message").await, "Hello World");
}

#[tokio::test]
async fn fill_replaces_what_the_field_holds() {
    let app = html(r#"<input id="name" name="name" type="text" value="Initial Value">"#);

    let page = app.visit("/").await;
    page.fill("#name", "John Doe").await;
    assert_eq!(page.value("#name").await, "John Doe");
}

#[tokio::test]
async fn fill_sets_a_value_that_looks_like_an_option() {
    let app = html(r#"<input id="name" name="name" type="text">"#);

    let page = app.visit("/").await;
    page.fill("name", "--help").await;
    assert_eq!(page.value("#name").await, "--help");

    page.fill("name", "-v").await;
    assert_eq!(page.value("#name").await, "-v");
}

const RE_RENDERS: &str = r#"<button onclick="window.presses = (window.presses ?? 0) + 1; document.getElementById('clicks').textContent = `clicked ${window.presses}`">Go</button>
<p id="clicks"></p>
<script>
    const elementFromPoint = document.elementFromPoint.bind(document);
    let replaced = false;
    document.elementFromPoint = (x, y) => {
        const hit = elementFromPoint(x, y);
        if (!replaced && hit?.matches('button')) {
            replaced = true;
            setTimeout(() => hit.replaceWith(hit.cloneNode(true)), 0);
        }
        return hit;
    };
</script>"#;

#[tokio::test]
async fn a_click_finds_its_element_again_when_the_page_re_renders_it() {
    let app = html(RE_RENDERS);

    app.visit("/")
        .click("Go")
        .assert_see_in("#clicks", "clicked 1")
        .assert_script("window.presses", 1)
        .await;
}

#[tokio::test]
async fn a_step_reaches_an_element_that_the_page_never_stops_redrawing() {
    let app = html(
        r#"<p id="tools"></p><p id="clicks"></p>
        <script>
            const tools = document.getElementById('tools');
            const { port1, port2 } = new MessageChannel();
            port1.onmessage = () => {
                tools.innerHTML = '<button>Refresh</button>';
                port2.postMessage(null);
            };
            port2.postMessage(null);
            tools.addEventListener('mousedown', () => port1.close());
            tools.addEventListener('click', () => { document.getElementById('clicks').textContent += 'clicked '; });
        </script>"#,
    );

    app.visit("/")
        .press("Refresh")
        .assert_see_in("#clicks", "clicked")
        .assert_script("document.getElementById('clicks').textContent", "clicked ")
        .await;
}

/// Forty buttons in a box that shows about ten. The twelfth is inside the window's viewport but
/// below the box's visible part, so only scrolling the box reaches it.
const SCROLL_BOX: &str = r#"<div id="box" style="height: 200px; overflow: auto">
    <script>
        for (let n = 1; n <= 40; n++) {
            document.write(`<p style="margin: 0; padding: 4px 0"><button onclick="document.getElementById('clicked').textContent = 'clicked ${n}'">Button ${n}</button></p>`);
        }
    </script>
</div>
<p id="clicked"></p>"#;

#[tokio::test]
async fn a_click_scrolls_its_element_into_view_inside_a_scrolled_container() {
    let app = html(SCROLL_BOX);

    app.visit("/")
        .click("Button 12")
        .assert_see_in("#clicked", "clicked 12")
        .assert_script("document.getElementById('box').scrollTop > 0", true)
        .await;
}

#[tokio::test]
async fn a_click_scrolls_its_element_out_from_under_a_fixed_bar() {
    let app = html(
        r#"<div style="height: 660px"></div>
        <button onclick="document.getElementById('clicked').textContent = 'clicked'">Under the bar</button>
        <p id="clicked"></p>
        <div style="height: 2000px"></div>
        <nav style="position: fixed; bottom: 0; left: 0; right: 0; height: 100px; background: #fff">Tabs</nav>"#,
    );

    app.visit("/")
        .click("Under the bar")
        .assert_see_in("#clicked", "clicked")
        .await;
}

#[tokio::test]
async fn a_click_reaches_a_link_that_wraps_across_lines() {
    let app = html(
        r#"<p style="width: 30ch; font: 16px/1.5 monospace">If the button doesn't work, <a href="/verified">open this
        link to verify your email address</a> instead.</p>"#,
    );

    app.visit("/")
        .await
        // The center of the link's box falls between its lines, on the paragraph's text...
        .assert_script(
            "(() => { const link = document.querySelector('a'); const box = link.getBoundingClientRect(); \
             return link.getClientRects().length > 1 && document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2) !== link; })()",
            true,
        )
        .click("open this link to verify your email address")
        .assert_path_is("/verified")
        .await;
}

#[tokio::test]
async fn a_click_leaves_the_scroll_alone_when_its_element_is_reachable() {
    let app = html(SCROLL_BOX);

    let page = app.visit("/").await;
    page.execute("document.getElementById('box').scrollTop = 30")
        .click("Button 3")
        .assert_see_in("#clicked", "clicked 3")
        .assert_script("document.getElementById('box').scrollTop", 30)
        .await;
}

/// Boxes in a page that scrolls by itself in the two frames after the driver first aims, as Inertia
/// does a frame after a history step. Each event records the scroll it happened at, so input that
/// comes before the page scrolls fails the test even when it hits.
const SCROLLS_AFTER_AIM: &str = r#"<style>
    #box { padding: 300px 0 2000px; }
    #box div { width: 100px; height: 50px; }
</style>
<div id="box">
    <div id="source" draggable="true" ondragstart="event.dataTransfer.setData('text/plain', 'source')">Drag me</div>
    <div id="target" onclick="this.textContent = `clicked at ${window.scrollY}`" onmouseenter="this.textContent = `hovered at ${window.scrollY}`"
        ondragover="event.preventDefault()" ondrop="event.preventDefault(); this.textContent = `dropped at ${window.scrollY}`">Target</div>
</div>
<script>
    const elementFromPoint = document.elementFromPoint.bind(document);
    let scrolled = false;
    document.elementFromPoint = (x, y) => {
        if (!scrolled && [...window.__laravelBrowser.marked.values()].some(({ element }) => element.id === 'target')) {
            scrolled = true;
            requestAnimationFrame(() => {
                window.scrollTo(0, 100);
                requestAnimationFrame(() => window.scrollTo(0, 200));
            });
        }
        return elementFromPoint(x, y);
    };
</script>"#;

#[tokio::test]
async fn a_click_follows_its_element_when_the_page_scrolls() {
    let app = html(SCROLLS_AFTER_AIM);

    app.visit("/")
        .click("#target")
        .assert_see_in("#target", "clicked at 200")
        .await;
}

#[tokio::test]
async fn a_hover_follows_its_element_when_the_page_scrolls() {
    let app = html(SCROLLS_AFTER_AIM);

    app.visit("/")
        .hover("#target")
        .assert_see_in("#target", "hovered at 200")
        .await;
}

#[tokio::test]
async fn a_drag_follows_its_element_when_the_page_scrolls() {
    let app = html(SCROLLS_AFTER_AIM);

    app.visit("/")
        .drag("#source", "#target")
        .assert_see_in("#target", "dropped at 200")
        .await;
}

#[tokio::test]
async fn a_click_on_an_element_that_never_stops_moving_does_not_hang() {
    let app = html(
        r#"<button style="position: absolute; left: 0; width: 600px; height: 300px" onclick="this.textContent = 'clicked'">Go</button>
        <script>
            const move = (frame) => {
                document.querySelector('button').style.left = `${frame % 50}px`;
                requestAnimationFrame(() => move(frame + 1));
            };
            move(0);
        </script>"#,
    );

    app.visit("/").click("Go").assert_see("clicked").await;
}

#[tokio::test]
async fn a_click_does_not_need_an_animation_frame() {
    let app = html(
        r#"<script>window.requestAnimationFrame = () => 0;</script>
        <button onclick="this.textContent = 'clicked'">Go</button>"#,
    );

    app.visit("/").click("Go").assert_see("clicked").await;
}

#[tokio::test]
async fn fill_sets_inputs_that_typing_cannot_fill() {
    let app = html(
        r#"<input name="birthday" type="date"><input name="alarm" type="time"><input name="meeting" type="datetime-local">
        <input name="shade" type="color"><input name="volume" type="range" min="0" max="10"><p id="changes"></p>
        <script>
            document.addEventListener('change', (event) => document.getElementById('changes').textContent += event.target.name + ' ');
        </script>"#,
    );

    app.visit("/")
        .fill("birthday", "1990-05-17")
        .fill("alarm", "07:30")
        .fill("meeting", "2026-12-19T09:15")
        .fill("shade", "#ff0000")
        .fill("volume", "7")
        .assert_value("birthday", "1990-05-17")
        .assert_value("alarm", "07:30")
        .assert_value("meeting", "2026-12-19T09:15")
        .assert_value("shade", "#ff0000")
        .assert_value("volume", "7")
        .assert_see_in("#changes", "birthday alarm meeting shade volume")
        .await;
}

#[tokio::test]
#[should_panic(expected = "`1990-13-45` isn't a valid value for an input of the type `date`")]
async fn filling_a_date_input_with_an_invalid_date_fails() {
    let app = html(r#"<input name="birthday" type="date">"#);

    app.visit("/").fill("birthday", "1990-13-45").await;
}

/// A field whose own `value` setter records what the page set, as React's does, so it reports
/// only a change that the setter didn't make.
const CONTROLLED: &str = r#"<input id="search" value="plants"><textarea id="notes">Water them</textarea><p id="seen"></p>
<script>
    for (const field of document.querySelectorAll('input, textarea')) {
        const native = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), 'value');
        let tracked = field.value;
        Object.defineProperty(field, 'value', {
            get() { return native.get.call(this); },
            set(value) { tracked = String(value); native.set.call(this, value); },
        });
        field.addEventListener('input', () => {
            if (field.value === tracked) return;
            tracked = field.value;
            document.getElementById('seen').textContent += `${field.id}=[${field.value}] `;
        });
    }
</script>"#;

#[tokio::test]
async fn clear_empties_a_controlled_field_so_its_page_sees_it() {
    let app = html(CONTROLLED);

    app.visit("/")
        .clear("search")
        .fill("notes", "")
        .assert_value("search", "")
        .assert_value("notes", "")
        .assert_see_in("#seen", "search=[] notes=[]")
        .await;
}

#[tokio::test]
async fn can_fill_an_input_with_exact_match_css_selectors() {
    let app = html(r#"<form><input type="text" name="username" id="username" value="Initial Value"></form>"#);

    let page = app.visit("/").await;
    for selector in [
        "[name]",
        r#"[name*="username"]"#,
        r#"[name^="username"]"#,
        r#"[name$="username"]"#,
        r#"input[name="username"]"#,
    ] {
        page.refresh().fill(selector, "New Username").await;
        assert_eq!(page.value("#username").await, "New Username", "with `{selector}`");
    }
}

#[tokio::test]
async fn type_in_replaces_the_text_of_an_input_field_and_fills_a_textarea() {
    let app =
        html(r#"<input id="name" name="name" type="text" value="Initial Value"><textarea id="message"></textarea>"#);

    let page = app.visit("/").await;
    page.type_in("#name", "John Doe")
        .type_in("#message", "Hello World")
        .await;
    assert_eq!(page.value("#name").await, "John Doe");
    assert_eq!(page.value("#message").await, "Hello World");
}

#[tokio::test]
async fn type_in_slowly_types_after_what_the_field_holds() {
    let app = html(
        r#"<input id="name" name="name" type="text" value="Hi ">
        <script>window.keys = 0; document.getElementById("name").addEventListener("keydown", () => window.keys++);</script>"#,
    );

    let page = app.visit("/").await;
    let started = Instant::now();
    page.type_in_slowly("#name", "John Doe").await;
    let elapsed = started.elapsed();

    assert_eq!(page.value("#name").await, "Hi John Doe");
    assert_eq!(page.script::<u32>("window.keys").await, 8);
    assert!(
        elapsed >= Duration::from_millis(700),
        "8 keys 100 ms apart took only {elapsed:?}"
    );
}

#[tokio::test]
async fn type_in_every_waits_between_the_keys() {
    let app = html(r#"<input name="search" value="Hi ">"#);

    let page = app.visit("/").await;
    let started = Instant::now();
    page.type_in_every("search", "John", 300.milliseconds())
        .assert_value("search", "Hi John")
        .await;
    let elapsed = started.elapsed();

    assert!(
        elapsed >= Duration::from_millis(900),
        "4 keys 300 ms apart took only {elapsed:?}"
    );
}

#[tokio::test]
async fn type_in_slowly_types_non_ascii_characters_and_a_newline_into_a_textarea() {
    let app = html(
        r#"<textarea id="message">Hi </textarea>
        <script>window.enters = 0; document.getElementById("message").addEventListener("keydown", (e) => { if (e.key === "Enter") window.enters++; });</script>"#,
    );

    let page = app.visit("/").await;
    page.type_in_slowly("#message", "héllo\nwörld ✓").await;
    assert_eq!(page.value("#message").await, "Hi héllo\nwörld ✓");
    assert_eq!(page.script::<u32>("window.enters").await, 1);
}

#[tokio::test]
async fn a_selector_finds_an_id_before_a_name_and_a_name_before_text() {
    let app = html(
        r#"<input name="email" id="by-name"><input id="email"><label>phone</label><input name="phone">
        <button type="button" onclick="this.textContent = 'Save clicked'">Save draft</button>
        <button type="button" onclick="this.textContent = 'Clicked'">Save</button>"#,
    );

    let page = app.visit("/").await;
    page.fill("email", "by id").fill("phone", "by name").click("Save").await;
    assert_eq!(page.value("#email").await, "by id");
    assert_eq!(page.value("#by-name").await, "");
    assert_eq!(page.value("[name=phone]").await, "by name");
    page.assert_see("Save draft").assert_see("Clicked").await;
}

#[tokio::test]
async fn a_name_or_a_text_with_css_punctuation_is_found_when_no_css_matches() {
    let app = html(
        r#"<input name="address[street]"><input name="user.name">
        <label for="email">Email:</label><input id="email">
        <ul><li id="file" onclick="this.dataset.clicked = 'yes'">first.txt</li></ul>
        <button type="button" onclick="this.textContent = 'Saved'">Save (draft)</button>
        <a href="/contact">taylor@laravel.com</a>"#,
    );

    app.visit("/")
        .fill("address[street]", "Main Street")
        .fill("user.name", "Taylor")
        .fill("Email:", "taylor@laravel.com")
        .click("first.txt")
        .press("Save (draft)")
        .assert_value("[name='address[street]']", "Main Street")
        .assert_value("[name='user.name']", "Taylor")
        .assert_value("#email", "taylor@laravel.com")
        .assert_data_attribute("#file", "clicked", "yes")
        .assert_see("Saved")
        .assert_see_link("taylor@laravel.com")
        .await;
}

#[tokio::test]
async fn a_string_with_css_punctuation_is_css_when_it_matches() {
    let app = html(r#"<input name="input[type=email]" id="by-name"><input type="email" id="by-css">"#);

    let page = app.visit("/").await;
    page.fill("input[type=email]", "taylor@laravel.com").await;
    assert_eq!(page.value("#by-css").await, "taylor@laravel.com");
    assert_eq!(page.value("#by-name").await, "");
}

#[tokio::test]
async fn an_at_selector_finds_data_test_and_data_testid() {
    let app = html(r#"<input data-test="first"><input data-testid="second">"#);

    let page = app.visit("/").await;
    page.fill("@first", "one").fill("@second", "two").await;
    assert_eq!(page.value("[data-test=first]").await, "one");
    assert_eq!(page.value("[data-testid=second]").await, "two");
}

#[tokio::test]
async fn steps_wait_for_an_element_that_a_script_adds_late() {
    let app = html(
        r#"<div id="slot"></div>
        <script>
            setTimeout(() => {
                document.getElementById("slot").innerHTML =
                    '<button type="button" onclick="document.getElementById(\'result\').textContent = \'Late clicked\'">Late button</button>'
                    + '<input name="late-field"><p id="late-text">Late text</p><div id="result"></div>';
            }, 800);
        </script>"#,
    );

    let page = app.visit("/").await;
    let started = Instant::now();
    page.click("Late button").assert_see_in("#result", "Late clicked").await;
    assert!(started.elapsed() >= Duration::from_millis(500), "the click didn't wait");

    page.refresh().fill("late-field", "Filled late").await;
    assert_eq!(page.value("late-field").await, "Filled late");

    page.refresh().assert_see("Late text").await;

    page.refresh().await;
    assert_eq!(page.text("#late-text").await, "Late text");
}

#[tokio::test]
async fn clicking_a_link_opens_its_page() {
    let app = routes(|route| {
        route.get("/", || async { Html(r#"<a href="/about">About Us</a>"#) });
        route.get("/about", || async { Html("About Page") });
    });

    app.visit("/")
        .assert_path_is("/")
        .click("About Us")
        .assert_path_is("/about")
        .assert_see("About Page")
        .await;
}

#[tokio::test]
async fn clicking_a_button_follows_the_link_its_script_clicks_later() {
    let app = routes(|route| {
        route.get("/", || async {
            Html(
                r#"<a href="/about" id="about-link">Really</a>
                <button id="click-about">Click About</button>
                <script>
                    document.getElementById("click-about").addEventListener("click", function () {
                        setTimeout(function () { document.getElementById("about-link").click(); }, 1);
                    });
                </script>"#,
            )
        });
        route.get("/about", || async { Html("About Page") });
    });

    app.visit("/")
        .click("Click About")
        .assert_path_is("/about")
        .assert_see("About Page")
        .await;
}

#[tokio::test]
async fn clicking_a_link_by_its_id_opens_its_page() {
    let app = routes(|route| {
        route.get("/", || async {
            Html(r#"<a id="about-link" href="/about">About Us</a>"#)
        });
        route.get("/about", || async { Html("About Page") });
    });

    app.visit("/").click("#about-link").assert_see("About Page").await;
}

#[tokio::test]
async fn can_click_elements_via_exact_match_css_selectors() {
    let app = html(
        r#"<form>
            <button type="button" value="Click Me" name="test" onclick="document.getElementById('result').textContent = 'Button Clicked'">Click</button>
            <div id="result"></div>
        </form>"#,
    );

    let page = app.visit("/").await;
    for selector in [
        "[name]",
        r#"[name*="test"]"#,
        r#"[name^="test"]"#,
        r#"[name$="test"]"#,
        r#"button[name="test"]"#,
    ] {
        page.refresh().click(selector).await;
        assert_eq!(page.text("#result").await, "Button Clicked", "with `{selector}`");
    }
}

#[tokio::test]
async fn clicks_only_once_when_the_page_takes_longer_than_an_attempt_to_handle_the_click() {
    let app = html(
        r#"<button id="slow" type="button">Slow</button>
        <span id="clicks">0</span>
        <script>
            let clicks = 0;
            document.getElementById("slow").addEventListener("click", function () {
                clicks += 1;
                document.getElementById("clicks").textContent = String(clicks);
                if (clicks === 1) {
                    const until = performance.now() + 1500;
                    while (performance.now() < until) {}
                }
            });
        </script>"#,
    );

    let page = app.visit("/").await;
    page.click("#slow").await;
    assert_eq!(page.text("#clicks").await, "1");
}

#[tokio::test]
async fn a_click_on_a_disabled_button_waits_and_fails() {
    let app = html(r#"<button type="button" disabled onclick="this.textContent = 'Clicked'">Save</button>"#);

    let page = app.visit("/").await;
    let (message, _) = crate::support::browser::failure(async move {
        page.click("Save").await;
    })
    .await;
    assert!(
        message.contains(
            "the browser step `click(\"Save\")` failed: the element matching `Save` isn't visible and enabled"
        ),
        "{message}"
    );
}

#[tokio::test]
async fn can_right_click_an_element_by_id_and_by_text() {
    let app = html(
        r#"<div id="result"></div>
        <button id="test-button" oncontextmenu="document.getElementById('result').textContent = 'Right clicked'; return false;">Right Click Me</button>
        <div onclick="document.getElementById('result').textContent = 'Left clicked'" oncontextmenu="document.getElementById('result').textContent = 'Text right clicked'; return false;">Click me with right button</div>"#,
    );

    let page = app.visit("/").await;
    page.right_click("#test-button").await;
    assert_eq!(page.text("#result").await, "Right clicked");
    page.right_click("Click me with right button").await;
    assert_eq!(page.text("#result").await, "Text right clicked");
}

#[tokio::test]
async fn right_click_fires_contextmenu_with_the_right_button_and_not_click() {
    let app = html(
        r#"<button id="target" type="button">Target</button><p id="events"></p>
        <script>
            const target = document.getElementById("target");
            const log = (name) => (e) => { document.getElementById("events").textContent += `${name}:${e.button};`; };
            target.addEventListener("mousedown", log("mousedown"));
            target.addEventListener("click", log("click"));
            target.addEventListener("contextmenu", (e) => { e.preventDefault(); log("contextmenu")(e); });
        </script>"#,
    );

    let page = app.visit("/").await;
    page.right_click("#target").await;
    assert_eq!(page.text("#events").await, "mousedown:2;contextmenu:2;");
}

#[tokio::test]
async fn right_click_scrolls_an_element_below_the_fold_into_view() {
    let app = html(
        r#"<div style="height: 3000px"></div>
        <div id="result"></div>
        <span id="far" oncontextmenu="document.getElementById('result').textContent = 'Far right clicked'; return false;">Far</span>"#,
    );

    let page = app.visit("/").await;
    page.right_click("#far").await;
    assert_eq!(page.text("#result").await, "Far right clicked");
}

#[tokio::test]
async fn can_right_click_on_different_element_types() {
    let app = html(
        r##"<div id="result"></div>
        <button id="button" oncontextmenu="document.getElementById('result').textContent = 'button'; return false;">Button</button>
        <div id="div" oncontextmenu="document.getElementById('result').textContent = 'div'; return false;">Div</div>
        <span id="span" oncontextmenu="document.getElementById('result').textContent = 'span'; return false;">Span</span>
        <a href="#" id="link" oncontextmenu="document.getElementById('result').textContent = 'link'; return false;">Link</a>"##,
    );

    let page = app.visit("/").await;
    for element in ["button", "div", "span", "link"] {
        page.right_click(&format!("#{element}")).await;
        assert_eq!(page.text("#result").await, element);
    }
}

#[tokio::test]
async fn can_assert_a_context_menu_opens_on_right_click() {
    let app = html(
        r#"<div id="target" oncontextmenu="document.getElementById('context-menu').style.display = 'block'; return false;">Right click me</div>
        <div id="context-menu" role="menu" style="display: none; position: absolute; background: white; border: 1px solid black;">
            <div role="menuitem">Copy</div>
            <div role="menuitem">Paste</div>
            <div role="menuitem">Delete</div>
            <div role="menuitem">Properties</div>
        </div>"#,
    );

    app.visit("/")
        .assert_missing("#context-menu")
        .assert_dont_see("Copy")
        .assert_dont_see("Properties")
        .right_click("#target")
        .assert_visible("#context-menu")
        .assert_see("Copy")
        .assert_see("Paste")
        .assert_see("Delete")
        .assert_see("Properties")
        .await;
}

#[tokio::test]
async fn buttons_are_pressed_by_text_name_and_data_test() {
    let app = html(
        r#"<form>
            <button type="button" name="submit-btn" data-test="my-button" onclick="document.getElementById('result').textContent += 'pressed;'">Submit</button>
            <div id="result"></div>
        </form>"#,
    );

    let page = app.visit("/").await;
    page.press("Submit").press("submit-btn").press("@my-button").await;
    assert_eq!(page.text("#result").await, "pressed;pressed;pressed;");
}

#[tokio::test]
async fn input_buttons_are_pressed_by_value_name_and_data_test() {
    let app = html(
        r#"<form>
            <input type="button" name="input-button" data-test="my-button" value="Click Me" onclick="document.getElementById('result').textContent += 'input;'">
            <div id="result"></div>
        </form>"#,
    );

    let page = app.visit("/").await;
    page.press("Click Me").press("input-button").press("@my-button").await;
    assert_eq!(page.text("#result").await, "input;input;input;");
}

#[tokio::test]
async fn press_prefers_a_button_to_other_elements_with_the_same_text() {
    let app = html(
        r#"<h1 onclick="document.getElementById('result').textContent = 'heading'">Publish</h1>
        <button type="button" onclick="document.getElementById('result').textContent = 'button'">Publish</button>
        <div id="result"></div>"#,
    );

    let page = app.visit("/").await;
    page.press("Publish").await;
    assert_eq!(page.text("#result").await, "button");
}

#[tokio::test]
async fn submit_submits_the_form() {
    let app = html(
        r##"<form id="form" action="#"><button type="submit">Send</button></form>
        <span id="result">Not submitted</span>
        <script>
            document.getElementById("form").addEventListener("submit", function (event) {
                event.preventDefault();
                document.getElementById("result").textContent = "Submitted";
            });
        </script>"##,
    );

    let page = app.visit("/").await;
    page.submit().await;
    assert_eq!(page.text("#result").await, "Submitted");
}

#[tokio::test]
async fn submits_only_once_when_the_page_takes_longer_than_an_attempt_to_handle_the_submit() {
    let app = html(
        r##"<form id="form" action="#"><button type="submit">Send</button></form>
        <span id="submits">0</span>
        <script>
            let submits = 0;
            document.getElementById("form").addEventListener("submit", function (event) {
                event.preventDefault();
                submits += 1;
                document.getElementById("submits").textContent = String(submits);
                const until = performance.now() + 1500;
                while (performance.now() < until) {}
            });
        </script>"##,
    );

    let page = app.visit("/").await;
    page.submit().await;
    assert_eq!(page.text("#submits").await, "1");
}

#[tokio::test]
async fn check_checks_a_checkbox_whether_or_not_it_is_checked() {
    let app = html(
        r#"<input type="checkbox" id="terms" name="terms"><label for="terms">I agree to the terms</label>
        <input type="checkbox" id="news" name="news" checked>"#,
    );

    let page = app.visit("/").await;
    page.check("terms").check("news").await;
    assert!(
        page.script::<bool>("() => document.querySelector('input[name=terms]').checked")
            .await
    );
    assert!(
        page.script::<bool>("() => document.querySelector('input[name=news]').checked")
            .await
    );
}

#[tokio::test]
async fn check_checks_only_the_checkbox_with_the_given_value() {
    let app = html(
        r#"<input type="checkbox" id="option1" name="options[]" value="1"><label for="option1">Option 1</label>
        <input type="checkbox" id="option2" name="options[]" value="2"><label for="option2">Option 2</label>"#,
    );

    let page = app.visit("/").await;
    page.check(r#"input[name="options[]"][value="2"]"#).await;
    assert!(page.script::<bool>("document.querySelector('#option2').checked").await);
    assert!(!page.script::<bool>("document.querySelector('#option1').checked").await);
}

#[tokio::test]
async fn uncheck_unchecks_a_checkbox_whether_or_not_it_is_checked() {
    let app =
        html(r#"<input type="checkbox" id="terms" name="terms" checked><input type="checkbox" id="news" name="news">"#);

    let page = app.visit("/").await;
    page.uncheck("terms").uncheck("news").await;
    assert!(!page.script::<bool>("document.querySelector('#terms').checked").await);
    assert!(!page.script::<bool>("document.querySelector('#news').checked").await);
}

#[tokio::test]
async fn uncheck_unchecks_only_the_checkbox_with_the_given_value() {
    let app = html(
        r#"<input type="checkbox" id="option1" name="options" value="1" checked>
        <input type="checkbox" id="option2" name="options" value="2" checked>"#,
    );

    let page = app.visit("/").await;
    page.uncheck("input[name=options][value='2']").await;
    assert!(page.script::<bool>("document.querySelector('#option1').checked").await);
    assert!(!page.script::<bool>("document.querySelector('#option2').checked").await);
}

#[tokio::test]
async fn radio_buttons_are_selected_by_name_and_by_id() {
    let app = html(
        r#"<input type="radio" id="male" name="gender" value="male"><label for="male">Male</label>
        <input type="radio" id="female" name="gender" value="female"><label for="female">Female</label>
        <input type="radio" id="option1" name="option" value="1"><input type="radio" id="option2" name="option" value="2">"#,
    );

    let page = app.visit("/").await;
    page.radio("gender", "female").radio("#option2", "2").await;
    assert!(page.script::<bool>("document.querySelector('#female').checked").await);
    assert!(!page.script::<bool>("document.querySelector('#male').checked").await);
    assert!(page.script::<bool>("document.querySelector('#option2').checked").await);
    assert!(!page.script::<bool>("document.querySelector('#option1').checked").await);
}

#[tokio::test]
async fn options_are_selected_by_value_or_label() {
    let app = html(
        r#"<select name="country" data-testid="my-country-field">
            <option value="us">United States</option>
            <option value="ca">Canada</option>
            <option value="mx">Mexico</option>
        </select>"#,
    );

    app.visit("/")
        .assert_value("@my-country-field", "us")
        .select("country", "ca")
        .assert_value("country", "ca")
        .select("country", "Mexico")
        .assert_value("country", "mx")
        .await;
}

#[tokio::test]
async fn a_multiple_select_box_takes_several_options() {
    let app = html(
        r#"<select id="countries" name="countries[]" multiple>
            <option value="us">United States</option>
            <option value="ca">Canada</option>
            <option value="mx">Mexico</option>
        </select>"#,
    );

    let page = app.visit("/").await;
    page.select("countries", ["us", "Mexico"]).await;
    let selected: Vec<String> = page
        .script(
            "() => Array.from(document.querySelector('#countries').options).filter(option => option.selected).map(option => option.value)",
        )
        .await;
    assert_eq!(selected, ["us", "mx"]);
}

#[tokio::test]
async fn options_that_look_like_command_line_flags_are_selected() {
    let app = html(
        r#"<select id="sizes" name="sizes[]" multiple>
            <option value="-v">Small</option>
            <option value="--headed">Medium</option>
            <option value="large">-- Large --</option>
        </select>"#,
    );

    let page = app.visit("/").await;
    page.select("sizes", ["-v", "--headed", "-- Large --"]).await;
    let selected: Vec<String> = page
        .script(
            "() => Array.from(document.querySelector('#sizes').options).filter(option => option.selected).map(option => option.value)",
        )
        .await;
    assert_eq!(selected, ["-v", "--headed", "large"]);
}

#[tokio::test]
#[should_panic(expected = "the browser step `select(\"country\", [\"fr\"])` failed")]
async fn selecting_an_option_that_does_not_exist_fails() {
    let app = html(
        r#"<select name="country">
            <option value="us">United States</option>
            <option value="ca">Canada</option>
        </select>"#,
    );

    app.visit("/").select("country", "fr").await;
}

#[tokio::test]
async fn keys_presses_a_key_in_an_element() {
    let app = html(
        r#"<input id="input" type="text">
        <script>
            document.getElementById("input").addEventListener("keydown", function (e) {
                if (e.key === "Enter") this.value = "Enter pressed";
            });
        </script>"#,
    );

    let page = app.visit("/").await;
    page.keys("#input", "Enter").await;
    assert_eq!(page.value("#input").await, "Enter pressed");
}

#[tokio::test]
async fn keys_never_go_to_the_previous_field_when_focus_fails() {
    let app = html(r#"<input id="first"><input id="second" disabled>"#);

    let page = app.visit("/").click("#first").await;
    let (message, _) = failure(page.keys("#second", "a")).await;

    assert!(message.contains("visible and focused"), "{message}");
    page.assert_value("#first", "").assert_value("#second", "").await;
}

#[tokio::test]
async fn keys_wait_for_focus_before_typing_once() {
    let app = html(
        r#"<input id="first"><input id="second" onfocus="this.onfocus = null; this.previousElementSibling.focus()">"#,
    );

    app.visit("/")
        .keys("#second", ["a", "b"])
        .assert_value("#first", "")
        .assert_value("#second", "ab")
        .await;
}

const OUT_OF_REACH: &str = r#"<input id="live" autofocus>
    <div inert><input id="dead" value="old"><select id="sort"><option>Added</option><option>Name</option></select></div>"#;

async fn refuses_a_field_out_of_reach(step: impl AsyncFnOnce(&Page) -> String) {
    let app = html(OUT_OF_REACH);

    let page = app.visit("/").assert_focused("#live").await;
    let message = step(&page).await;

    assert!(message.contains("and focused"), "{message}");
    page.assert_value("#live", "")
        .assert_value("#dead", "old")
        .assert_selected("#sort", "Added")
        .await;
}

#[tokio::test]
async fn fill_never_types_into_the_focused_field_when_its_own_is_inert() {
    refuses_a_field_out_of_reach(async |page| failure(page.fill("#dead", "ghost")).await.0).await;
}

#[tokio::test]
async fn append_never_types_into_the_focused_field_when_its_own_is_inert() {
    refuses_a_field_out_of_reach(async |page| failure(page.append("#dead", "ghost")).await.0).await;
}

#[tokio::test]
async fn type_in_slowly_never_types_into_the_focused_field_when_its_own_is_inert() {
    refuses_a_field_out_of_reach(async |page| failure(page.type_in_slowly("#dead", "ghost")).await.0).await;
}

#[tokio::test]
async fn select_never_changes_an_inert_select() {
    refuses_a_field_out_of_reach(async |page| failure(page.select("#sort", "Name")).await.0).await;
}

#[tokio::test]
async fn keys_presses_several_keys_in_order() {
    let app = html(r#"<input id="input" type="text">"#);

    let page = app.visit("/").await;
    page.keys("#input", ["a", "b", "c"]).await;
    assert_eq!(page.value("input").await, "abc");
}

#[tokio::test]
async fn keys_wait_for_the_navigation_they_start() {
    let app = routes(|route| {
        route.get("/", || async {
            Html(r#"<form action="/search"><input name="q"></form>"#)
        });
        route.get("/search", || async { Html("<p>Results</p>") });
    });

    let page = app.visit("/").await;
    page.fill("q", "rust").keys("q", "Enter").await;
    let url: String = page.script("location.pathname + location.search").await;
    assert_eq!(url, "/search?q=rust");
}

#[tokio::test]
async fn hovering_an_element_applies_its_hover_styles() {
    let app = html(
        r#"<style>
            #after { display: none; }
            #switch-text:hover #before { display: none; }
            #switch-text:hover #after { display: inline; }
        </style>
        <div id="switch-text"><span id="before">before</span><span id="after">after</span></div>"#,
    );

    app.visit("/")
        .assert_see("before")
        .assert_dont_see("after")
        .hover("#switch-text")
        .assert_see("after")
        .assert_dont_see("before")
        .await;
}

const DRAG: &str = r#"<style>
        .box { width: 100px; height: 100px; padding: 10px; margin: 10px; display: inline-block; }
        #source { background-color: #f00; }
        #target { background-color: #0f0; }
    </style>
    <div class="box" id="source" name="source" draggable="true">Drag me</div>
    <div class="box" id="target" name="target">Drop here</div>
    <div id="result"></div>
    <script>
        const result = document.getElementById("result");
        document.getElementById("source").addEventListener("dragstart", (e) => e.dataTransfer.setData("text/plain", "dragged"));
        document.getElementById("target").addEventListener("dragover", (e) => e.preventDefault());
        document.getElementById("target").addEventListener("drop", (e) => {
            e.preventDefault();
            if (e.dataTransfer.getData("text/plain") === "dragged") result.textContent += "Element was dragged and dropped";
        });
    </script>"#;

#[tokio::test]
async fn an_element_is_dragged_and_dropped_on_another() {
    let app = html(DRAG);

    let page = app.visit("/").await;
    page.drag("#source", "#target").await;
    assert_eq!(page.text("#result").await, "Element was dragged and dropped");
}

#[tokio::test]
async fn elements_are_dragged_by_their_names() {
    let app = html(DRAG);

    let page = app.visit("/").await;
    page.drag("source", "target").await;
    assert_eq!(page.text("#result").await, "Element was dragged and dropped");
}

#[tokio::test]
async fn a_drag_reaches_a_target_that_only_its_last_move_is_over() {
    let app = html(
        r#"<div id="source" draggable="true" style="width: 80px; height: 40px" ondragstart="event.dataTransfer.setData('text/plain', 'source')">Drag me</div>
        <div id="target" style="width: 80px; height: 30px; margin-top: 400px"
            ondragover="event.preventDefault()" ondrop="event.preventDefault(); this.textContent = 'Dropped'">Here</div>"#,
    );

    app.visit("/")
        .drag("#source", "#target")
        .assert_see_in("#target", "Dropped")
        .await;
}

#[tokio::test]
async fn elements_are_dragged_inside_a_shadow_root() {
    let app = routes(|route| {
        route.get("/", || async {
            Html(format!(
                "<div><template shadowrootmode=\"open\">{SHADOW_DRAG}</template></div>"
            ))
        });
    });

    app.visit("/")
        .drag("#source", "#target")
        .assert_see_in("#target", "Dropped the source")
        .await;
}

const SHADOW_DRAG: &str = r#"
    <div id="source" draggable="true" style="width: 80px; height: 40px; background: silver"
        ondragstart="event.dataTransfer.setData('text/plain', 'the source')">Drag me</div>
    <div id="target" style="width: 80px; height: 80px; margin-top: 40px; background: gold"
        ondragover="event.preventDefault()"
        ondrop="event.preventDefault(); this.textContent = 'Dropped ' + event.dataTransfer.getData('text/plain')">Here</div>"#;

fn downloads() -> Application {
    routes(|route| {
        route.get("/", || async {
            Html(
                r#"<a href="/orders.csv" download>Download CSV</a> <a href="/orders/export">Export everything</a>
                <a href="/orders/export" target="_blank">Export in a new tab</a>
                <button id="count" onclick="this.textContent = 'Clicked ' + (++this.dataset.clicks)" data-clicks="0">Count</button>"#,
            )
        });
        route.get("/orders.csv", || async { "id,total\n1,10\n" });
        route.get("/orders/export", || async {
            (
                [(
                    laravel::axum::http::header::CONTENT_DISPOSITION,
                    "attachment; filename=\"orders.csv\"",
                )],
                "id,total\n1,10\n",
            )
        });
    })
}

#[tokio::test]
async fn a_click_on_a_download_link_does_not_wait_for_a_page() {
    let app = downloads();

    let page = app.visit("/").await;
    let started = Instant::now();
    page.click("Download CSV").click("#count").assert_see("Clicked 1").await;

    assert!(
        started.elapsed() < Duration::from_secs(3),
        "took {:?}",
        started.elapsed()
    );
    page.assert_path_is("/").await;
}

#[tokio::test]
async fn a_click_on_a_link_to_an_attachment_does_not_wait_for_a_page() {
    let app = downloads();

    let page = app.visit("/").await;
    let started = Instant::now();
    page.click("Export everything")
        .click("#count")
        .click("#count")
        .assert_see("Clicked 2")
        .await;

    assert!(
        started.elapsed() < Duration::from_secs(3),
        "took {:?}",
        started.elapsed()
    );
    page.assert_path_is("/").await;
}

fn pageless() -> Application {
    routes(|route| {
        route.get("/", || async {
            Html(
                r#"<a href="/ping">Ping</a> <a href="/reset">Reset</a> <a href="/support">Write to support</a>
                <a href="mailto:support@example.test">Write to us</a> <a href="tel:+15550100">Call us</a>
                <a href="desk://tickets/1">Open the desk</a>
                <form action="/ping"><button>Acknowledge</button></form>
                <button id="count" onclick="this.textContent = 'Clicked ' + (++this.dataset.clicks)" data-clicks="0">Count</button>"#,
            )
        });
        route.get("/ping", || async { StatusCode::NO_CONTENT });
        route.get("/reset", || async { StatusCode::RESET_CONTENT });
        route.get("/support", || async { Redirect::to("mailto:support@example.test") });
    })
}

#[tokio::test]
async fn a_click_on_a_link_that_opens_no_page_does_not_wait_for_one() {
    let app = pageless();

    let page = app.visit("/").await;
    for link in [
        "Ping",
        "Reset",
        "Acknowledge",
        "Write to support",
        "Write to us",
        "Call us",
        "Open the desk",
    ] {
        let started = Instant::now();
        page.click(link).click("#count").await;

        assert!(
            started.elapsed() < Duration::from_secs(3),
            "`{link}` took {:?}",
            started.elapsed()
        );
    }

    page.assert_path_is("/").assert_see("Clicked 7").await;
}

#[tokio::test]
async fn a_tab_that_only_downloads_a_file_still_answers() {
    let app = downloads();

    let page = app.visit("/").await;
    let started = Instant::now();
    // Chrome with a window closes the tab by itself, and the headless shell keeps it...
    page.click("Export in a new tab").assert_script("1 + 1", 2).await;

    assert!(
        started.elapsed() < Duration::from_secs(3),
        "took {:?}",
        started.elapsed()
    );
    page.switch_to_tab(0).assert_see("Export everything").await;
}

fn helper() -> Application {
    routes(|route| {
        route.get("/", || async {
            Html(
                r#"<button onclick="window.open('/helper', 'helper', 'popup')">Open the helper</button>
                <p id="said"></p>
                <script>let heard = 0; addEventListener('message', (event) => { document.getElementById('said').textContent = `${event.data} ${++heard}`; });</script>"#,
            )
        });
        route.get("/helper", || async {
            Html(
                r#"<button onclick="opener.postMessage('Bye', '*'); window.close()">Close now</button>
                <button onclick="opener.postMessage('Later', '*'); setTimeout(() => window.close(), 200)">Close soon</button>"#,
            )
        });
    })
}

#[tokio::test]
async fn a_click_that_closes_its_window_returns_the_test_to_the_opener() {
    let app = helper();

    let page = app.visit("/").await;
    for round in 1..=3 {
        page.click("Open the helper")
            .assert_path_is("/helper")
            .click("Close now")
            .assert_path_is("/")
            .assert_see_in("#said", &format!("Bye {round}"))
            .await;
    }
}

#[tokio::test]
async fn a_window_that_closes_while_a_script_runs_returns_the_test_to_the_opener() {
    let app = helper();

    let page = app.visit("/").await;
    page.click("Open the helper").click("Close soon").await;
    let started = Instant::now();
    page.execute("() => new Promise((resolve) => setTimeout(resolve, 500))")
        .await;
    page.assert_path_is("/").assert_see_in("#said", "Later 1").await;

    assert!(
        started.elapsed() < Duration::from_secs(3),
        "took {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn files_are_attached_by_name_and_by_id() {
    let app =
        html(r#"<form><input type="file" id="avatar" name="avatar"><input type="file" id="cv" name="cv"></form>"#);

    let files = TempDir::with_files(
        "browser-attach",
        &[("avatar.txt", "test content"), ("cv.txt", "other content")],
    );
    let page = app.visit("/").await;
    page.attach("avatar", files.join("avatar.txt"))
        .attach("#cv", files.join("cv.txt"))
        .await;
    let names: (String, u64) = page
        .script("() => [document.querySelector('[name=avatar]').files[0].name, document.querySelector('#cv').files[0].size]")
        .await;
    assert_eq!(names, ("avatar.txt".to_owned(), 13));
}

#[tokio::test]
async fn attach_resolves_a_relative_path_against_the_base_path() {
    let app = html(r#"<input type="file" name="manifest">"#);

    let page = app.visit("/").await;
    page.attach("manifest", "Cargo.toml").await;
    let name: String = page
        .script("document.querySelector('[name=manifest]').files[0].name")
        .await;
    assert_eq!(name, "Cargo.toml");
}

#[tokio::test]
async fn a_multiple_file_input_takes_several_files() {
    let app = html(r#"<input type="file" name="photos[]" multiple>"#);

    let files = TempDir::with_files("browser-attach-files", &[("one.txt", "1"), ("two.txt", "22")]);
    let page = app.visit("/").await;
    page.attach("photos[]", [files.join("one.txt"), files.join("two.txt")])
        .await;
    let names: Vec<String> = page
        .script("[...document.querySelector('input').files].map((file) => file.name)")
        .await;
    assert_eq!(names, ["one.txt", "two.txt"]);
}

#[tokio::test]
#[should_panic(expected = "two.txt` doesn't exist")]
async fn attaching_files_fails_when_one_is_missing() {
    let app = html(r#"<input type="file" name="photos" multiple>"#);

    let files = TempDir::with_files("browser-attach-missing", &[("one.txt", "1")]);
    app.visit("/")
        .attach("photos", [files.join("one.txt"), files.join("two.txt")])
        .await;
}

#[tokio::test]
async fn attaching_a_missing_file_fails_at_once() {
    let app = html(r#"<input type="file" name="avatar">"#);

    let missing = std::env::temp_dir()
        .join("laravel-browser-tests-missing")
        .join("nothing.txt");
    let expected = format!("the file `{}` doesn't exist", missing.display());
    let page = app.visit("/").await;
    let (message, elapsed) = crate::support::browser::failure(async move {
        page.attach("avatar", missing).await;
    })
    .await;
    assert!(message.contains(&expected), "{message}");
    assert!(message.contains("the browser step `attach(\"avatar\", "), "{message}");
    assert!(
        elapsed < Duration::from_secs(3),
        "the step took {elapsed:?}, not at once"
    );
}

#[tokio::test]
async fn text_includes_the_text_of_nested_elements() {
    let app = html(r#"<div id="content">Hello World</div><div id="nested">Hello <span>World</span></div>"#);

    let page = app.visit("/").await;
    assert_eq!(page.text("#content").await, "Hello World");
    assert_eq!(page.text("#nested").await, "Hello World");
}

#[tokio::test]
async fn attribute_returns_the_value_or_none() {
    let app = html(r#"<a id="link" href="/about" title="About Us">About</a>"#);

    let page = app.visit("/").await;
    assert_eq!(page.attribute("#link", "href").await.as_deref(), Some("/about"));
    assert_eq!(page.attribute("#link", "title").await.as_deref(), Some("About Us"));
    assert_eq!(page.attribute("#link", "rel").await, None);
}

#[tokio::test]
async fn script_returns_values_and_awaits_promises() {
    let app = html(r#"<span id="value">Hello</span>"#);

    let page = app.visit("/").await;
    assert_eq!(
        page.script::<String>(r#"() => document.getElementById("value").textContent"#)
            .await,
        "Hello"
    );
    assert_eq!(page.script::<u32>("return 40 + 2").await, 42);
    assert_eq!(page.script::<String>("Promise.resolve('awaited')").await, "awaited");
}

#[tokio::test]
async fn script_fails_when_the_value_has_another_type() {
    let app = html("<p>Hello</p>");

    let page = app.visit("/").await;
    let (message, _) = crate::support::browser::failure(async move {
        page.script::<u32>("document.title").await;
    })
    .await;

    assert!(
        message.contains(
            "`script(\"document.title\")` failed: expected the script to return a `u32`, but it returned `\"\"`"
        ),
        "{message}"
    );
}

#[tokio::test]
async fn runs_a_script_only_once_when_it_takes_longer_than_a_second() {
    let app = html("<script>window.runs = 0;</script>");

    let page = app.visit("/").await;
    page.execute(
        "() => {
            window.runs += 1;
            const until = performance.now() + 1500;
            while (performance.now() < until) {}
        }",
    )
    .await;
    assert_eq!(page.script::<u32>("() => window.runs").await, 1);
}

#[tokio::test]
#[should_panic(expected = "the browser step `assert_see(\"Hello\")` never ran: await the page")]
async fn steps_that_are_never_awaited_panic_when_they_drop() {
    let app = html("<p>Hello</p>");

    let page = app.visit("/").await;
    let _ = page.assert_see("Hello");
}

#[tokio::test]
async fn a_page_whose_steps_all_ran_drops_quietly() {
    let app = html("<p>Hello</p>");

    let page = app.visit("/").await;
    page.assert_see("Hello").await;
    drop(page);
}

#[tokio::test]
async fn resize_sets_the_viewport_size() {
    let app = html(
        r#"<style>
            .mobile-only-element { display: none; }
            @media screen and (max-width: 600px) { .mobile-only-element { display: block; } }
        </style>
        <div class="mobile-only-element">Only visible on mobile</div>"#,
    );

    let page = app.visit("/").await;
    page.assert_dont_see("Only visible on mobile")
        .resize(600, 600)
        .assert_see("Only visible on mobile")
        .resize(800, 1200)
        .await;
    let size: Value = page
        .script("() => ({ width: window.innerWidth, height: window.innerHeight })")
        .await;
    assert_eq!(size, json!({ "width": 800, "height": 1200 }));
}

#[tokio::test]
async fn a_new_tab_opens_at_the_size_of_the_visit() {
    let app = routes(|route| {
        route.get("/", || async {
            Html(
                r#"<button onclick="window.open('/tab')">Open</button>
                <a href="/tab" target="_blank" rel="noopener">Link</a>"#,
            )
        });
        route.get("/tab", || async {
            Html("<script>const size = [innerWidth, innerHeight];</script>")
        });
    });

    app.visit("/")
        .resize(375, 812)
        .press("Open")
        .assert_script("size", [375, 812])
        .switch_to_tab(0)
        .click("Link")
        .assert_script("size", [375, 812])
        .await;
}

#[tokio::test]
async fn resizing_keeps_the_pixel_ratio_of_the_browser() {
    const ARGUMENTS: &str = "--force-device-scale-factor=2";

    // Chrome reads its arguments when it starts, so run this test again in a process with its own...
    if std::env::var("BROWSER_ARGS").as_deref() != Ok(ARGUMENTS) {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "browser_interactions::resizing_keeps_the_pixel_ratio_of_the_browser",
            ])
            .env("BROWSER_ARGS", ARGUMENTS)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("1 passed"), "{stdout}");

        return;
    }

    let app = html("<p>Hello</p>");

    app.visit("/")
        .assert_script("devicePixelRatio", 2)
        .resize(375, 812)
        .assert_script("[innerWidth, innerHeight, devicePixelRatio]", [375, 812, 2])
        .await;
}

const DIALOGS: &str = r#"
    <button onclick="out.textContent = String(confirm('Delete it?'))">Delete</button>
    <button onclick="out.textContent = String(prompt('Your name?', 'Guest'))">Rename</button>
    <button onclick="setTimeout(() => { out.textContent = String(confirm('Still there?')) }, 300)">Later</button>
    <button onclick="alert('Saved'); out.textContent = 'after the alert'">Save</button>
    <a href="/gone" onclick="return confirm('Leave the page?')">Leave</a>
    <p id="out">nothing</p>"#;

fn dialogs() -> Application {
    routes(|route| {
        route.get("/", || async { Html(DIALOGS) });
        route.get("/gone", || async { Html("<h1>Gone</h1>") });
    })
}

#[tokio::test]
async fn a_confirm_dialog_is_accepted_or_dismissed() {
    let app = dialogs();

    app.visit("/")
        .press("Delete")
        .assert_dialog_opened("Delete it?")
        .accept_dialog()
        .assert_see_in("#out", "true")
        .press("Delete")
        .dismiss_dialog()
        .assert_see_in("#out", "false")
        .await;
}

#[tokio::test]
async fn a_prompt_is_answered_accepted_or_dismissed() {
    let app = dialogs();

    app.visit("/")
        .press("Rename")
        .assert_dialog_opened("Your name?")
        .accept_prompt("Taylor")
        .assert_see_in("#out", "Taylor")
        .press("Rename")
        .accept_dialog()
        .assert_see_in("#out", "Guest")
        .press("Rename")
        .dismiss_dialog()
        .assert_see_in("#out", "null")
        .await;
}

#[tokio::test]
async fn accepting_a_prompt_fails_when_the_dialog_is_a_confirm() {
    let app = dialogs();

    let (message, _) = crate::support::browser::failure(async move {
        app.visit("/").press("Delete").accept_prompt("Taylor").await;
    })
    .await;

    assert!(
        message.contains("expected a prompt to type in, but the open dialog is a confirm"),
        "{message}"
    );
}

#[tokio::test]
async fn waits_for_a_dialog_that_opens_later() {
    let app = dialogs();

    app.visit("/")
        .press("Later")
        .assert_dialog_opened("Still there?")
        .accept_dialog()
        .assert_see_in("#out", "true")
        .await;
}

#[tokio::test]
async fn accepting_a_confirm_follows_the_link_it_guards() {
    let app = dialogs();

    app.visit("/")
        .click("Leave")
        .dismiss_dialog()
        .assert_path_is("/")
        .click("Leave")
        .accept_dialog()
        .assert_path_is("/gone")
        .assert_see("Gone")
        .await;
}

#[tokio::test]
async fn an_alert_closes_by_itself() {
    let app = dialogs();

    app.visit("/")
        .press("Save")
        .assert_see_in("#out", "after the alert")
        .await;
}

#[tokio::test]
async fn a_step_may_open_a_dialog_for_the_next_one_to_answer() {
    let app = html(
        r#"<select id="access"><option>Off</option><option>On</option></select>
        <input id="day" type="date"><input id="name" value="Taylor"><input id="file" type="file">
        <script>
            window.answers = [];
            for (const field of document.querySelectorAll('select, input')) {
                field.addEventListener('change', () => answers.push(`${field.id} ${confirm('Sure?')}`));
            }
        </script>"#,
    );

    app.visit("/")
        .select("access", "On")
        .assert_dialog_opened("Sure?")
        .accept_dialog()
        .fill("day", "2026-12-24")
        .dismiss_dialog()
        .clear("name")
        .accept_dialog()
        .attach("file", "Cargo.toml")
        .accept_dialog()
        .execute("answers.push(`script ${confirm('Sure?')}`)")
        .dismiss_dialog()
        .assert_script(
            "answers",
            ["access true", "day false", "name true", "file true", "script false"],
        )
        .assert_selected("access", "On")
        .assert_value("day", "2026-12-24")
        .assert_value("name", "")
        .await;
}

/// Leaving `a` after a change asks once, and leaving `twice` asks two questions in a row.
const ASKS_WHEN_LEFT: &str = r#"
    <input id="a" onchange="confirm('Keep it?')"><input id="b"><input id="c" value="x">
    <input id="twice" onchange="confirm('Sure?'); confirm('Really?')">
    <input id="gone" onchange="confirm('Remove?') && document.getElementById('b').remove()">
    <select id="sort"><option>Added</option><option>Name</option></select>"#;

#[tokio::test]
async fn a_step_that_a_dialog_interrupts_goes_on_once_it_is_answered() {
    let app = html(ASKS_WHEN_LEFT);

    app.visit("/")
        .type_in_slowly("a", "hi")
        .fill("b", "there")
        .assert_dialog_opened("Keep it?")
        .accept_dialog()
        .assert_value("a", "hi")
        .assert_value("b", "there")
        .type_in_slowly("a", "!")
        .select("sort", "Name")
        .assert_dialog_opened("Keep it?")
        .dismiss_dialog()
        .assert_selected("sort", "Name")
        .type_in_slowly("twice", "1")
        .append("c", "y")
        .assert_dialog_opened("Sure?")
        .accept_dialog()
        .assert_dialog_opened("Really?")
        .accept_dialog()
        .assert_value("c", "xy")
        .await;
}

#[tokio::test]
async fn a_step_that_a_dialog_interrupts_fails_when_the_answer_removes_its_field() {
    let app = html(ASKS_WHEN_LEFT);

    let page = app
        .visit("/")
        .type_in_slowly("gone", "1")
        .fill("b", "there")
        .assert_dialog_opened("Remove?")
        .await;
    let (message, _) = failure(page.accept_dialog()).await;

    assert!(
        message.contains("the dialog interrupted `fill(\"b\", \"there\")`, which then failed: no element matches `b`"),
        "{message}"
    );
}

#[tokio::test]
async fn a_step_that_a_dialog_interrupts_goes_on_in_its_own_tab() {
    let app = html(ASKS_WHEN_LEFT);

    app.visit("/")
        .execute("window.open('/', '_blank', 'noopener')")
        .assert_tab_count(2)
        .switch_to_tab(0)
        .type_in_slowly("a", "hi")
        .fill("b", "first")
        .assert_dialog_opened("Keep it?")
        .switch_to_tab(1)
        .type_in_slowly("a", "hi")
        .fill("b", "second")
        .accept_dialog()
        .assert_value("b", "second")
        .switch_to_tab(0)
        .accept_dialog()
        .assert_value("b", "first")
        .await;
}

#[tokio::test]
async fn a_dialog_that_was_already_open_fails_a_step_for_good() {
    let app = html(ASKS_WHEN_LEFT);

    let page = app
        .visit("/")
        .execute("setTimeout(() => confirm('Still there?'))")
        .assert_dialog_opened("Still there?")
        .await;
    let (message, _) = failure(page.fill("b", "there")).await;

    assert!(
        message.contains("a JavaScript confirm dialog is blocking the page"),
        "{message}"
    );
    page.accept_dialog().assert_value("b", "").await;
}

#[tokio::test]
async fn a_step_behind_an_open_dialog_never_runs() {
    let app = dialogs();

    let page = app.visit("/").press("Delete").await;
    let (message, _) = failure(page.execute("window.ran = true")).await;

    assert!(
        message.contains("a JavaScript confirm dialog is blocking the page"),
        "{message}"
    );
    page.accept_dialog()
        .assert_script("window.ran === undefined", true)
        .await;
}

#[tokio::test]
async fn an_unanswered_dialog_fails_the_next_step_at_once() {
    let app = dialogs();

    let page = app.visit("/").await;
    let (message, elapsed) = crate::support::browser::failure(async move {
        page.press("Delete").assert_see_in("#out", "true").await;
    })
    .await;

    assert!(
        message.starts_with(
            "the browser step `assert_see_in(\"#out\", \"true\")` failed: a JavaScript confirm dialog is blocking the page: \"Delete it?\". Answer it with `accept_dialog()` or `dismiss_dialog()`"
        ),
        "{message}"
    );
    assert!(elapsed < Duration::from_secs(4), "the step took {elapsed:?}");
}

#[tokio::test]
async fn a_dialog_with_another_message_fails_the_assertion() {
    let app = dialogs();

    let page = app.visit("/").await;
    page.press("Delete").await;
    let (message, _) = crate::support::browser::failure(async move {
        page.assert_dialog_opened("Delete everything?").await;
    })
    .await;

    assert!(
        message.contains(
            "expected a dialog that says `Delete everything?`, but the open confirm dialog says `Delete it?`"
        ),
        "{message}"
    );
}

#[tokio::test]
async fn answering_without_a_dialog_fails() {
    let app = dialogs();

    let page = app.visit("/").await;
    let (message, _) = crate::support::browser::failure(async move {
        page.accept_dialog().await;
    })
    .await;

    assert!(
        message.contains("expected a dialog to answer, but none is open"),
        "{message}"
    );
}

const OPENER: &str = r#"
    <p>The opener</p>
    <a href="/other" target="_blank">Read more</a>
    <button onclick="helper = window.open('/other', 'helper', 'popup')">Open the helper</button>
    <button onclick="helper.close()">Close the helper</button>"#;

fn tabs() -> Application {
    routes(|route| {
        route.get("/", || async { Html(OPENER) });
        route.get("/other", || async { Html("<p>Another page</p>") });
    })
}

#[tokio::test]
async fn switch_to_tab_moves_between_the_tabs_a_test_opened() {
    let app = tabs();

    app.visit("/")
        .click("Read more")
        .assert_path_is("/other")
        .assert_tab_count(2)
        .switch_to_tab(0)
        .assert_path_is("/")
        .assert_see("The opener")
        .switch_to_tab(1)
        .assert_see("Another page")
        .await;
}

#[tokio::test]
async fn the_opener_may_close_a_window_the_test_left() {
    let app = tabs();

    app.visit("/")
        .press("Open the helper")
        .assert_see("Another page")
        .switch_to_tab(0)
        .press("Close the helper")
        .assert_tab_count(1)
        .assert_see("The opener")
        .await;
}

#[tokio::test]
async fn switching_to_a_tab_that_isnt_open_fails() {
    let app = tabs();

    let page = app.visit("/").await;
    let (message, _) = crate::support::browser::failure(async move {
        page.switch_to_tab(1).await;
    })
    .await;

    assert!(
        message.contains("`switch_to_tab(1)` failed: expected a tab at index 1, but 1 tab is open"),
        "{message}"
    );
}

#[tokio::test]
async fn double_click_sends_two_clicks_and_a_double_click() {
    let app = html(
        r#"<h1 id="title" onclick="log.textContent += 'click '" ondblclick="log.textContent += 'double'">Title</h1><p id="log"></p>"#,
    );

    app.visit("/")
        .double_click("Title")
        .assert_see_in("#log", "click click double")
        .await;
}

#[tokio::test]
async fn a_middle_click_opens_a_link_in_a_new_tab() {
    let app = routes(|route| {
        route.get("/", || async { Html(r#"<a href="/report">Open report</a>"#) });
        route.get("/report", || async { Html("<h1>Report</h1>") });
    });

    app.visit("/")
        .middle_click("Open report")
        .assert_path_is("/report")
        .assert_tab_count(2)
        .switch_to_tab(0)
        .assert_path_is("/")
        .await;
}

const MAP: &str = r#"<div id="map" style="width: 3000px; height: 3000px" onclick="log.textContent = `${event.offsetX}, ${event.offsetY}`"></div>
    <p id="log" style="position: fixed; top: 0; right: 0; pointer-events: none"></p>"#;

#[tokio::test]
async fn click_at_clicks_a_position_in_an_element_larger_than_the_window() {
    let app = html(MAP);

    app.visit("/")
        .click_at("#map", 40, 120)
        .assert_see_in("#log", "40, 120")
        .click_at("#map", 2900, 2500)
        .assert_see_in("#log", "2900, 2500")
        .await;
}

#[tokio::test]
async fn a_click_at_a_position_scrolls_it_out_from_under_a_fixed_bar() {
    let app = html(
        r#"<nav style="position: fixed; top: 0; left: 0; right: 0; height: 60px; background: #fff">Tabs</nav>
        <div id="box" style="height: 300px; margin-top: 100px" onclick="this.textContent = `${event.offsetX}, ${event.offsetY}`"></div>
        <div style="height: 2000px"></div>"#,
    );

    app.visit("/")
        .execute("scrollTo(0, 100)")
        .click_at("#box", 10, 20)
        .assert_see_in("#box", "10, 20")
        .await;
}

#[tokio::test]
async fn a_click_follows_an_element_that_moves_when_the_pointer_leaves_a_hint() {
    let app = html(
        r#"<style>#hint:hover::after { content: 'Released to a few users first'; display: block; height: 80px }</style>
        <p id="hint">Rollout</p>
        <button onclick="this.textContent = 'Opened'">Open</button>"#,
    );

    app.visit("/").hover("#hint").click("Open").assert_see("Opened").await;
}

#[tokio::test]
async fn a_click_at_a_position_outside_the_element_fails() {
    let app = html(MAP);

    let page = app.visit("/").await;
    let (message, _) = crate::support::browser::failure(page.click_at("#map", 40, 3005)).await;

    assert!(
        message.contains("`click_at(\"#map\", 40, 3005)` failed: a click would miss the element"),
        "{message}"
    );
    page.assert_see_nothing_in("#log").await;
}

const HELD: &str = r#"<button id="row">Row</button><input name="code"><button id="ask" onclick="confirm('Sure?')">Ask</button><p id="log"></p>
    <script>
        const pressed = (event) => ['altKey', 'shiftKey'].filter((key) => event[key]).join('+') || 'none';
        row.onclick = (event) => log.textContent += `click ${pressed(event)}, `;
        for (const kind of ['keydown', 'keyup']) addEventListener(kind, (event) => log.textContent += `${kind} ${event.key} ${pressed(event)}, `);
    </script>"#;

#[tokio::test]
async fn with_key_down_holds_the_key_while_other_steps_run() {
    let app = html(HELD);

    app.visit("/")
        .with_key_down("Shift", |page| {
            page.click("Row")
                .with_key_down("Alt", |page| page.click("Row"))
                .click("Row")
        })
        .click("Row")
        .assert_see_in(
            "#log",
            "keydown Shift shiftKey, click shiftKey, keydown Alt altKey+shiftKey, click altKey+shiftKey, \
             keyup Alt shiftKey, click shiftKey, keyup Shift none, click none,",
        )
        .await;
}

#[tokio::test]
async fn a_held_key_changes_the_keys_pressed_with_it() {
    let app = html(HELD);

    app.visit("/")
        .with_key_down("Shift", |page| page.keys("code", ["a", "1"]))
        .keys("code", "b")
        .assert_value("code", "A!b")
        .await;
}

#[tokio::test]
async fn a_dialog_may_open_while_a_key_is_held() {
    let app = html(HELD);

    app.visit("/")
        .with_key_down("Shift", |page| page.click("Ask"))
        .accept_dialog()
        .click("Row")
        .assert_see_in("#log", "click none")
        .await;
}

#[tokio::test]
#[should_panic(expected = "`with_key_down(\"Shfit\")` failed: `Shfit` isn't a key to hold")]
async fn holding_an_unknown_key_fails() {
    let app = html(HELD);

    app.visit("/").with_key_down("Shfit", |page| page.click("Row")).await;
}

#[tokio::test]
async fn wait_pauses_for_the_given_time() {
    let app =
        html(r#"<button onclick="setTimeout(() => log.textContent = 'saved', 200)">Save</button><p id="log"></p>"#);

    let page = app.visit("/").press("Save").wait(500.milliseconds()).await;
    assert_eq!(page.text("#log").await, "saved");
}

fn requests(script: &'static str) -> Application {
    routes(move |route| {
        route.get("/", move || async move { Html(script) });
        route.get("/slow", || async {
            tokio::time::sleep(Duration::from_millis(700)).await;
            "slow"
        });
        route.get("/stuck", || async {
            tokio::time::sleep(Duration::from_secs(30)).await;
            "stuck"
        });
    })
}

#[tokio::test]
async fn wait_for_network_idle_waits_until_the_requests_finish() {
    let app = requests(
        r#"<button onclick="setTimeout(search, 200)">Search</button><p id="log"></p>
        <script>
            async function search() {
                await fetch('/slow');
                await fetch('/slow');
                log.textContent += 'done ';
            }
            search();
            new Worker(URL.createObjectURL(new Blob([''])));
        </script>"#,
    );

    let page = app.visit("/").wait_for_network_idle().await;
    assert_eq!(page.text("#log").await, "done ");

    page.click("Search").wait_for_network_idle().await;
    assert_eq!(page.text("#log").await, "done done ");
}

#[tokio::test]
async fn an_idle_network_includes_the_requests_of_workers() {
    let app = requests(
        r#"<p id="log"></p>
        <script>
            const start = (script) => new Worker(URL.createObjectURL(new Blob([script.replaceAll('/', location.origin + '/')])));
            start("fetch('/slow').then(() => postMessage('done'))").onmessage = ({ data }) => { log.textContent = data; };
            const stopped = start("fetch('/stuck'); postMessage('started')");
            stopped.onmessage = () => setTimeout(() => stopped.terminate(), 100);
        </script>"#,
    );

    let page = app.visit("/").wait_for_network_idle().await;
    assert_eq!(page.text("#log").await, "done");
}

#[tokio::test]
async fn waiting_for_an_idle_network_names_the_request_that_does_not_finish() {
    let app = requests("<script>fetch('/stuck')</script>");

    let page = app.visit("/").await;
    let origin = page.script::<String>("location.origin").await;
    let (message, _) = failure(page.wait_for_network_idle()).await;

    assert!(
        message.contains(&format!(
            "`wait_for_network_idle()` failed: expected the network to be idle, but `{origin}/stuck` hasn't finished"
        )),
        "{message}"
    );
}

const CONNECTION: &str = r#"<p id="connection"></p><p id="log"></p><button onclick="ping()">Ping</button><a href="about:blank" target="_blank">Open</a>
    <script>
        const show = () => connection.textContent = navigator.onLine ? 'connected' : 'disconnected';
        addEventListener('online', show);
        addEventListener('offline', show);
        show();
        const ping = () => fetch('/ping').then(() => log.textContent = 'reached', () => log.textContent = 'failed');
    </script>"#;

#[tokio::test]
async fn a_page_goes_offline_and_back_online() {
    let app = html(CONNECTION);

    app.visit("/")
        .assert_see_in("#connection", "connected")
        .offline()
        .assert_see_in("#connection", "disconnected")
        .click("Ping")
        .assert_see_in("#log", "failed")
        .online()
        .assert_dont_see_in("#connection", "disconnected")
        .click("Ping")
        .assert_see_in("#log", "reached")
        .await;
}

#[tokio::test]
async fn a_web_worker_goes_offline_with_its_page() {
    let app = html(
        r#"<button onclick="worker.postMessage(location.origin)">Ping</button><p id="log"></p>
        <script>
            const ping = "onmessage = ({ data }) => fetch(data).then(() => postMessage('reached'), () => postMessage('failed'))";
            const worker = new Worker(URL.createObjectURL(new Blob([ping])));
            worker.onmessage = ({ data }) => log.textContent = data;
        </script>"#,
    );

    app.visit("/")
        .click("Ping")
        .assert_see_in("#log", "reached")
        .offline()
        .click("Ping")
        .assert_see_in("#log", "failed")
        .online()
        .click("Ping")
        .assert_see_in("#log", "reached")
        .await;
}

#[tokio::test]
async fn a_service_worker_shows_its_offline_page() {
    let app = routes(|route| {
        route.get("/", || async {
            Html(
                r#"<h1 id="title">Home</h1><p id="log"></p>
                <script>
                    navigator.serviceWorker.oncontrollerchange = () => log.textContent = 'ready';
                    navigator.serviceWorker.register('/worker.js');
                </script>"#,
            )
        });
        route.get("/worker.js", || async {
            (
                [("content-type", "text/javascript")],
                r#"const page = () => new Response('<h1 id="title">Offline</h1>', { headers: { 'content-type': 'text/html' } });
                onactivate = (event) => event.waitUntil(clients.claim());
                onfetch = (event) => event.respondWith(fetch(event.request).catch(page));"#,
            )
        });
    });

    app.visit("/")
        .assert_see_in("#log", "ready")
        .offline()
        .navigate("/")
        .assert_see_in("#title", "Offline")
        .online()
        .navigate("/")
        .assert_see_in("#title", "Home")
        .await;
}

/// Chrome fires `online` on the page that a reload replaces, and lets its requests out. A synchronous one leaves before the
/// page is gone.
#[tokio::test]
async fn a_page_that_reloads_offline_never_reaches_the_application() {
    let sent = Arc::new(AtomicUsize::new(0));
    let app = {
        let sent = Arc::clone(&sent);
        routes(move |route| {
            route.get("/", || async {
                Html(
                    r#"<h1 id="title">Home</h1><p id="log"></p>
                    <script>
                        navigator.serviceWorker.oncontrollerchange = () => log.textContent = 'ready';
                        navigator.serviceWorker.register('/worker.js');
                        addEventListener('online', () => {
                            const request = new XMLHttpRequest();
                            request.open('GET', '/sync', false);
                            request.send();
                        });
                    </script>"#,
                )
            });
            route.get("/worker.js", || async {
                (
                    [("content-type", "text/javascript")],
                    r#"const page = () => new Response('<h1 id="title">Offline</h1>', { headers: { 'content-type': 'text/html' } });
                    onactivate = (event) => event.waitUntil(clients.claim());
                    onfetch = (event) => event.request.mode === 'navigate' && event.respondWith(fetch(event.request).catch(page));"#,
                )
            });
            route.get("/sync", move || {
                sent.fetch_add(1, Ordering::SeqCst);
                async { "Synced" }
            });
        })
    };

    let page = app
        .visit("/")
        .assert_see_in("#log", "ready")
        .offline()
        .refresh()
        .assert_see_in("#title", "Offline")
        .await;
    assert_eq!(sent.load(Ordering::SeqCst), 0);

    page.online().refresh().assert_see_in("#title", "Home").await;
}

#[tokio::test]
async fn a_shared_worker_that_starts_while_offline_is_offline() {
    let app = html(
        r#"<button onclick="start()">Start</button><p id="log"></p>
        <script>
            const ping = "onconnect = ({ ports: [port] }) => port.onmessage = ({ data }) => fetch(data).then(() => port.postMessage('reached'), () => port.postMessage('failed'))";
            const start = () => {
                const { port } = new SharedWorker(URL.createObjectURL(new Blob([ping])));
                port.onmessage = ({ data }) => log.textContent = data;
                port.postMessage(location.origin);
            };
        </script>"#,
    );

    app.visit("/")
        .offline()
        .click("Start")
        .assert_see_in("#log", "failed")
        .online()
        .click("Start")
        .assert_see_in("#log", "reached")
        .await;
}

#[tokio::test]
async fn every_tab_of_a_visit_goes_offline() {
    let app = html(CONNECTION);

    let other = app.visit("/").await;
    app.visit("/")
        .click("Open")
        .offline()
        .switch_to_tab(0)
        .click("Ping")
        .assert_see_in("#log", "failed")
        .click("Open")
        .assert_tab_count(3)
        .assert_script("navigator.onLine", false)
        .await;

    other.click("Ping").assert_see_in("#log", "reached").await;
}

#[tokio::test]
async fn a_tab_behind_a_dialog_goes_offline_once_it_is_answered() {
    let app = html(CONNECTION);

    for current in [0, 1] {
        app.visit("/")
            .click("Open")
            .assert_tab_count(2)
            .switch_to_tab(0)
            .execute("setTimeout(() => confirm('Still there?'))")
            .assert_dialog_opened("Still there?")
            .switch_to_tab(current)
            .offline()
            .switch_to_tab(1)
            .assert_script("navigator.onLine", false)
            .switch_to_tab(0)
            .accept_dialog()
            .assert_script("navigator.onLine", false)
            .await;
    }
}

const COVERED: &str = r#"
    <style>#cover { position: fixed; inset: 0; }</style>
    <button id="go" onclick="log.textContent = 'button'" oncontextmenu="log.textContent = 'button'; return false">Go</button>
    <p id="log">nothing</p>
    <div id="cover" onclick="log.textContent = 'cover'" oncontextmenu="log.textContent = 'cover'; return false"></div>"#;

#[tokio::test]
async fn a_right_click_on_a_covered_element_fails_without_clicking_the_cover() {
    let app = html(COVERED);

    let page = app.visit("/").await;
    let (message, _) = crate::support::browser::failure(page.right_click("#go")).await;

    assert!(
        message.contains("`right_click(\"#go\")` failed: a click would miss the element, and land on `<div#cover>`"),
        "{message}"
    );
    assert_eq!(page.text("#log").await, "nothing");
}

#[tokio::test]
async fn a_click_on_an_element_that_ignores_the_mouse_fails() {
    let app = html(
        r#"<div id="behind" onclick="log.textContent = 'behind'"><button id="go" style="pointer-events: none">Go</button></div>
        <p id="log">nothing</p>"#,
    );

    let page = app.visit("/").await;
    let (message, _) = crate::support::browser::failure(page.click("#go")).await;

    assert!(message.contains("and land on `<div#behind>` instead"), "{message}");
    assert_eq!(page.text("#log").await, "nothing");
}

/// A page has its elements before it runs its `defer` and module scripts, as Vite's are.
#[tokio::test]
async fn a_step_after_a_navigation_waits_for_the_scripts_of_the_page() {
    let app = routes(|route| {
        route.get("/", || async {
            Html(r#"<a href="/edit">Edit</a><form action="/edit"><input name="title"></form>"#)
        });
        route.get("/edit", || async {
            let page = r#"<script type="module" src="/edit.js"></script>
                <input id="body"><button id="save">Save</button><p id="state"></p><a href="/">Home</a>"#;
            ([("cache-control", "no-store")], Html(page))
        });
        route.get("/edit.js", || async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let script = "document.getElementById('body').value = 'Saved';
                document.getElementById('save').onclick = () => (document.getElementById('state').textContent = 'Done');";
            ([("content-type", "text/javascript"), ("cache-control", "no-store")], script)
        });
    });

    let page = app.visit("/").click("Edit").await;
    page.append("body", " text")
        .assert_value("body", "Saved text")
        .press("Save")
        .assert_see("Done")
        .await;

    page.click("Home")
        .keys("title", "Enter")
        .press("Save")
        .assert_see("Done")
        .await;

    page.click("Home").back().press("Save").assert_see("Done").await;
}

#[tokio::test]
async fn a_click_waits_for_what_covers_its_element_to_go_away() {
    let app = html(
        r#"<style>#cover { position: fixed; inset: 0; }</style>
        <button id="go" onclick="log.textContent += 'clicked;'" oncontextmenu="log.textContent += 'right clicked;'; return false">Go</button>
        <p id="log"></p>
        <script>
            const cover = () => {
                const element = document.body.appendChild(document.createElement("div"));
                element.id = "cover";
                setTimeout(() => element.remove(), 1000);
            };
            cover();
        </script>"#,
    );

    let page = app.visit("/").await;
    page.click("#go")
        .execute("cover()")
        .press("Go")
        .execute("cover()")
        .right_click("#go")
        .await;
    assert_eq!(page.text("#log").await, "clicked;clicked;right clicked;");
}

#[tokio::test]
async fn an_unknown_key_fails_before_any_key_is_pressed() {
    let app = html(r#"<input id="input">"#);

    let page = app.visit("/").await;
    for key in ["{Control}", "secret", "Control+secret", "Hyper+a", "F25", ""] {
        let (message, _) = crate::support::browser::failure(page.keys("#input", ["a", key])).await;

        assert!(message.contains(&format!("failed: `{key}` isn't a key")), "{message}");
    }
    assert_eq!(page.value("#input").await, "");
}

#[tokio::test]
async fn keys_accepts_named_keys_chords_and_characters() {
    let app = html(r#"<input id="input" value="old">"#);

    let page = app.visit("/").await;
    page.keys(
        "#input",
        ["ControlOrMeta+a", "x", "Shift+KeyB", "+", "Space", "é", "Digit1"],
    )
    .await;
    assert_eq!(page.value("#input").await, "xB+ é1");

    page.keys("#input", ["ControlOrMeta+a", "Backspace"]).await;
    assert_eq!(page.value("#input").await, "");
}

#[tokio::test]
async fn a_menu_key_opens_the_context_menu_of_the_focused_element() {
    let app = html(
        r#"<button id="save">Save</button><script>
            window.opened = [];
            addEventListener('contextmenu', ({ target }) => opened.push(target.id));
        </script>"#,
    );

    let page = app
        .visit("/")
        .keys("#save", "ContextMenu")
        .assert_script("opened", ["save"])
        .await;
    // Chrome on macOS has no such shortcut...
    if !cfg!(target_os = "macos") {
        page.keys("#save", "Shift+F10")
            .assert_script("opened", ["save", "save"])
            .await;
    }
}

#[tokio::test]
async fn a_newline_presses_enter_and_a_tab_presses_tab() {
    let app = html(
        r#"<input id="name"><textarea id="notes"></textarea><script>
            window.pressed = [];
            addEventListener('keydown', ({ key }) => pressed.push(key));
        </script>"#,
    );

    app.visit("/")
        .keys("#name", ["a", "\t", "b", "\n", "c"])
        .assert_value("#name", "a")
        .assert_value("#notes", "b\nc")
        .assert_script("pressed", ["a", "Tab", "b", "Enter", "c"])
        .await;
}

#[tokio::test]
async fn a_character_without_a_key_goes_to_the_focused_element() {
    let app = html(
        r#"<input id="name" value="abc"><div id="cell" tabindex="0">Cell</div><script>
            window.events = [];
            for (const type of ['keydown', 'keyup']) cell.addEventListener(type, ({ key }) => events.push(`${type} ${key}`));
        </script>"#,
    );

    app.visit("/")
        .keys("#name", "End")
        .keys("#cell", ["é", "🎉"])
        .assert_script("events", ["keydown é", "keyup é", "keydown 🎉", "keyup 🎉"])
        .assert_focused("#cell")
        .assert_value("#name", "abc")
        .await;
}

#[tokio::test]
async fn selecting_a_disabled_option_fails() {
    let app = html(
        r#"<select name="plan">
            <option value="free">Free</option>
            <option value="pro" disabled>Pro</option>
            <optgroup label="Legacy" disabled><option value="gold">Gold</option></optgroup>
        </select>"#,
    );

    let page = app.visit("/").await;
    for option in ["pro", "Gold"] {
        let (message, _) = crate::support::browser::failure(page.select("plan", option)).await;

        assert!(
            message.contains(&format!("the option `{option}` is disabled")),
            "{message}"
        );
    }
    assert_eq!(page.value("plan").await, "free");
}

#[tokio::test]
async fn a_script_may_end_in_a_semicolon_or_have_several_statements() {
    let app = html("<title>Home</title>");

    let page = app.visit("/").await;
    page.assert_script("document.title;", "Home")
        .execute("window.scrollTo(0, 0);")
        .execute("window.runs = (window.runs ?? 0) + 1; window.last = 'second';")
        .execute("if (window.runs === 1) { window.branch = true }")
        .assert_script(
            "[window.runs, window.last, window.branch]",
            serde_json::json!([1, "second", true]),
        )
        .await;

    assert_eq!(page.script::<u32>("const a = 1; a + 1").await, 2);
    assert_eq!(page.script::<u32>("const a = 2; a + 1; // again").await, 3);
}

#[tokio::test]
async fn execute_runs_a_script_whose_value_is_not_json() {
    let app = html("<title>Home</title>");

    let page = app.visit("/").await;
    page.execute("window")
        .execute("return window")
        .execute("const page = window; page")
        .execute("new Promise((resolve) => setTimeout(() => resolve(window.waited = window), 100))")
        .assert_script("window.waited === window", true)
        .execute("window.open('/')")
        .assert_tab_count(2)
        .await;

    let (message, _) = crate::support::browser::failure(page.execute("Promise.reject(new Error('broke'))")).await;
    assert!(message.contains("the script failed: Error: broke"), "{message}");
}

#[tokio::test]
async fn a_script_that_throws_a_syntax_error_runs_only_once() {
    let app = html("<script>window.runs = 0;</script>");

    let page = app.visit("/").await;
    for (runs, throws) in [
        (1, "JSON.parse('{')"),
        (2, "document.querySelector('!')"),
        (3, "(() => { throw 'SyntaxError: broke' })()"),
    ] {
        let script = format!("(window.runs += 1, {throws})");
        let (message, _) = crate::support::browser::failure(page.execute(&script)).await;

        assert!(message.contains("SyntaxError"), "{message}");
        assert_eq!(page.script::<u32>("window.runs").await, runs, "{throws}");
    }
}

#[tokio::test]
async fn scripts_run_on_a_page_whose_policy_forbids_eval() {
    let app = routes(|route| {
        route.get("/", || async {
            (
                [("content-security-policy", "script-src 'self'")],
                Html("<title>Strict</title>"),
            )
        });
    });

    app.visit("/")
        .assert_script("document.title", "Strict")
        .assert_script("const title = document.title; title + '!'", "Strict!")
        .await;
}

#[tokio::test]
async fn hovering_opens_a_menu_styled_for_devices_with_a_mouse() {
    let app = html(
        r#"<style>
            #menu { display: none; }
            @media (hover: hover) and (pointer: fine) { #account:hover #menu { display: block; } }
        </style>
        <div id="account">Account<p id="menu">Log out</p></div>"#,
    );

    app.visit("/")
        .assert_dont_see("Log out")
        .hover("#account")
        .assert_see("Log out")
        .await;
}

#[tokio::test]
async fn a_label_finds_its_field_below_a_heading_with_the_same_text() {
    let app = html(
        r#"<meta name="summary" content="A page">
        <h2 tabindex="-1">Notes</h2><label>Notes <textarea></textarea></label>
        <h2>Terms</h2><label>Terms <input type="checkbox"></label>
        <h2>Avatar</h2><label>Avatar <input type="file" id="avatar"></label>
        <h2>Email</h2><label>Email <input disabled></label>
        <input name="summary" value="Short">"#,
    );

    let page = app
        .visit("/")
        .fill("Notes", "Hi")
        .assert_value("Notes", "Hi")
        .check("Terms")
        .assert_checked("Terms")
        .uncheck("Terms")
        .assert_not_checked("Terms")
        .attach("Avatar", "Cargo.toml")
        .assert_script("avatar.files.length", 1)
        .assert_disabled("Email")
        .assert_value("summary", "Short")
        .await;
    let (message, _) = failure(page.assert_enabled("Email")).await;

    assert!(
        message.contains("expected `Email` to be enabled, but it's disabled"),
        "{message}"
    );
}

#[tokio::test]
async fn checking_by_a_label_waits_until_its_checkbox_is_enabled() {
    let app = html(
        r#"<label><input type="checkbox" id="terms" disabled> Terms</label>
        <label><input type="checkbox" checked disabled> News</label>
        <script>setTimeout(() => terms.disabled = false, 500)</script>"#,
    );

    let page = app.visit("/").check("Terms").assert_checked("Terms").await;
    let (message, _) = failure(page.uncheck("News")).await;

    assert!(
        message.contains("the element matching `News` isn't visible and enabled"),
        "{message}"
    );
}

#[tokio::test]
async fn checking_by_a_label_never_clicks_a_link_inside_it() {
    let app = html(
        r#"<p><label><input type="checkbox" id="shown"> Agree to <a href="/terms">the terms of payment</a></label></p>
        <p><label><input type="checkbox" id="styled" style="display: none"><span>Accept <a href="/terms">the terms of payment</a></span></label></p>"#,
    );

    app.visit("/")
        .check("Agree to the terms of payment")
        .check("Accept the terms of payment")
        .assert_path_is("/")
        .assert_checked("shown")
        .assert_checked("styled")
        .uncheck("Agree to the terms of payment")
        .assert_path_is("/")
        .assert_not_checked("shown")
        .await;
}

#[tokio::test]
async fn steps_find_a_field_by_its_labels_text() {
    let app = html(
        r#"<label for="email">Email</label><input id="email" value="taylor">
        <label><span>Country</span> <select id="country"><option value="us">US</option><option value="ca">Canada</option></select></label>
        <label for="avatar">Avatar</label><input type="file" id="avatar">"#,
    );

    let page = app.visit("/").await;
    page.append("Email", "@laravel.com")
        .select("Country", "ca")
        .attach("Avatar", "Cargo.toml")
        .assert_script("avatar.files[0].name", "Cargo.toml")
        .await;

    assert_eq!(page.value("Email").await, "taylor@laravel.com");
    assert_eq!(page.value("country").await, "ca");
}

#[tokio::test]
async fn steps_reach_inside_open_shadow_roots() {
    let app = html(
        r#"<div><template shadowrootmode="open">
            <input name="note"><input type="checkbox" name="agree">
            <select name="size"><option>S</option><option>M</option></select>
            <input type="file" name="cover">
            <span id="tip" onmouseover="this.textContent = 'Tip shown'">Hover me</span>
            <button data-test="save" onclick="document.getElementById('log').textContent += 'saved;'"
                oncontextmenu="document.getElementById('log').textContent += 'menu;'; return false">Save</button>
        </template></div>
        <p id="log"></p>"#,
    );

    let page = app.visit("/").await;
    page.fill("note", "hello")
        .keys("note", "End")
        .type_in_slowly("note", "!")
        .check("agree")
        .assert_checked("agree")
        .uncheck("agree")
        .assert_not_checked("agree")
        .select("size", "M")
        .assert_selected("size", "M")
        .hover("#tip")
        .assert_see("Tip shown")
        .click("@save")
        .press("Save")
        .right_click("@save")
        .assert_see_in("#log", "saved;saved;menu;")
        .await;
    assert_eq!(page.value("note").await, "hello!");

    // A path is relative to the application's directory, not to Chrome's...
    page.attach("cover", "Cargo.toml").await;
    assert!(page.value("cover").await.ends_with("Cargo.toml"));
}

#[tokio::test]
async fn a_chord_presses_and_releases_its_modifiers_around_its_key() {
    let app = html(
        r#"<input id="input" value="old"><script>
            window.keys = [];
            for (const type of ['keydown', 'keyup']) {
                addEventListener(type, ({ key, location, ctrlKey, shiftKey }) => keys.push([type, key, location, ctrlKey, shiftKey]));
            }
        </script>"#,
    );

    app.visit("/")
        .keys("#input", "Control+Shift+k")
        .assert_script(
            "keys",
            serde_json::json!([
                ["keydown", "Control", 1, true, false],
                ["keydown", "Shift", 1, true, true],
                ["keydown", "K", 0, true, true],
                ["keyup", "K", 0, true, true],
                ["keyup", "Shift", 1, true, false],
                ["keyup", "Control", 1, false, false],
            ]),
        )
        .await;
}

#[tokio::test]
async fn filling_a_field_replaces_its_value_without_emptying_it_first() {
    let app = html(
        r#"<input id="input" value="old"><div id="editor" contenteditable><p>old</p></div><script>
            window.values = [];
            document.addEventListener('input', ({ target }) => values.push(target.value ?? target.textContent));
        </script>"#,
    );

    app.visit("/")
        .fill("#input", "new")
        .fill("#editor", "newer")
        .assert_script("values", ["new", "newer"])
        .await;
}

#[tokio::test]
async fn fill_sets_thousands_of_lines_in_a_textarea() {
    let lines = (1..=5_000)
        .map(|line| format!("line {line}"))
        .collect::<Vec<_>>()
        .join("\n");

    let app = html(
        r#"<textarea id="list">old</textarea><textarea id="short" maxlength="5"></textarea><script>
            window.changed = [];
            addEventListener('change', ({ target }) => changed.push([target.id, target.value.length]));
        </script>"#,
    );

    let page = app.visit("/").fill("list", &lines).fill("short", "ab\ncdef").await;

    assert_eq!(page.value("list").await, lines);
    page.assert_value("short", "ab\ncd")
        .assert_script("changed", json!([["list", lines.len()]]))
        .await;
}

#[tokio::test]
async fn a_visually_hidden_radio_button_that_its_label_shows_is_selected() {
    let app = html(
        r#"<style>
            .hidden { position: absolute; width: 1px; height: 1px; margin: -1px; overflow: hidden; clip-path: inset(50%); }
        </style>
        <label><input class="hidden" type="radio" name="size" value="s"> Small</label>
        <input class="hidden" type="radio" name="size" value="m" id="medium"><p>Choose a size</p><label for="medium">Medium</label>"#,
    );

    app.visit("/")
        .radio("size", "s")
        .assert_radio_selected("size", "s")
        .radio("size", "m")
        .assert_radio_selected("size", "m")
        .await;
}

#[tokio::test]
async fn type_in_slowly_types_at_the_end_of_every_kind_of_field() {
    let app = html(
        r#"<label for="name">Name</label><input id="name" value="ab"><input id="email" type="email" value="ab">
        <input id="count" type="number" value="12"><textarea id="notes">one
two</textarea>
        <div id="editor" contenteditable><p>one</p><p>two</p></div><p>After the editor</p>"#,
    );

    let page = app
        .visit("/")
        .type_in_slowly("Name", "cd")
        .type_in_slowly("email", "cd")
        .type_in_slowly("count", "34")
        .type_in_slowly("notes", "!")
        .type_in_slowly("editor", "!")
        .await;

    assert_eq!(page.value("name").await, "abcd");
    assert_eq!(page.value("email").await, "abcd");
    assert_eq!(page.value("count").await, "1234");
    assert_eq!(page.value("notes").await, "one\ntwo!");
    page.assert_source_in_has("editor", "<p>one</p><p>two!</p>").await;
}

#[tokio::test]
async fn filling_an_input_with_a_value_it_cannot_hold_fails_and_keeps_its_value() {
    let app = html(
        r##"<input id="count" type="number" value="7"><input id="volume" type="range" min="0" max="10" step="5" value="5">
        <input id="shade" type="color" value="#ff0000">"##,
    );

    let page = app
        .visit("/")
        .fill("count", "-1.5")
        .fill("volume", "10")
        .fill("shade", "#000000")
        .await;

    for (field, value, kind) in [
        ("count", "abc", "number"),
        ("count", "12abc", "number"),
        ("count", "1,234", "number"),
        ("volume", "500", "range"),
        ("volume", "7", "range"),
        ("volume", "abc", "range"),
        ("shade", "nonsense", "color"),
    ] {
        let (message, _) = failure(page.fill(field, value)).await;

        assert!(
            message.contains(&format!(
                "`{value}` isn't a valid value for an input of the type `{kind}`"
            )),
            "{message}"
        );
    }

    page.assert_value("count", "-1.5")
        .assert_value("volume", "10")
        .assert_value("shade", "#000000")
        .await;
}

#[tokio::test]
async fn submit_clicks_the_first_button_that_submits_a_form() {
    const LISTENER: &str = "<script>addEventListener('submit', (event) => { event.preventDefault(); document.title = event.submitter.id; })</script>";

    let app = routes(|route| {
        route.get("/untyped", || async {
            Html(format!(
                r#"<button id="menu">Menu</button>
                <form><button type="button" id="add">Add</button><button type="reset" id="reset">Reset</button>
                <button id="save">Save</button><button type="submit" id="delete">Delete</button></form>{LISTENER}"#
            ))
        });
        route.get("/outside", || async {
            Html(format!(
                r#"<button form="post" id="publish">Publish</button><form id="post"></form>{LISTENER}"#
            ))
        });
        route.get("/image", || async {
            Html(format!(
                r#"<form><input type="image" alt="Go" width="20" height="20" id="go"></form>{LISTENER}"#
            ))
        });
    });

    app.visit("/untyped")
        .submit()
        .assert_title("save")
        .navigate("/outside")
        .submit()
        .assert_title("publish")
        .navigate("/image")
        .submit()
        .assert_title("go")
        .await;
}

const EDITOR: &str = r#"<label id="label">Body</label>
<div id="editor" contenteditable aria-labelledby="label" oninput="inputs++"><p>Hello <b>bold</b></p><p>Second<br>line</p></div>
<div id="empty" contenteditable style="min-height: 20px"></div>
<div id="plain" contenteditable="plaintext-only">One</div>
<p id="fixed">Fixed</p>
<script>let inputs = 0</script>"#;

#[tokio::test]
async fn rich_text_has_a_value_with_its_line_breaks() {
    let app = html(EDITOR);

    let page = app.visit("/").await;
    assert_eq!(page.value("#editor").await, "Hello bold\n\nSecond\nline");
    page.assert_value("empty", "")
        .assert_value("plain", "One")
        .assert_value_is_not("plain", "Two")
        .fill("#editor", "One\nTwo ")
        // The editor has paragraphs, which a blank line separates...
        .assert_value("#editor", "One\n\nTwo ")
        .fill("empty", "One\nTwo ")
        .assert_value("empty", "One\nTwo ")
        .clear("#editor")
        .assert_value("#editor", "")
        .await;

    let ((differs, _), (is, _), (fixed, _)) = tokio::join!(
        failure(page.assert_value("plain", "Two")),
        failure(page.assert_value_is_not("plain", "One")),
        failure(page.assert_value("#fixed", "Fixed")),
    );
    assert!(
        differs.contains("expected `plain` to have the value `Two`, but it has `One`"),
        "{differs}"
    );
    assert!(is.contains("expected `plain` not to have the value `One`"), "{is}");
    assert!(fixed.contains("its content isn't editable"), "{fixed}");
}

#[tokio::test]
async fn append_keeps_the_formatting_of_rich_text() {
    let app = html(EDITOR);

    app.visit("/")
        .append("#editor", " again")
        .assert_value("#editor", "Hello bold\n\nSecond\nline again")
        .assert_source_in_has("#editor", "<b>bold</b>")
        .assert_script("inputs", 1)
        // The caret goes to the end of the paragraph, not of the whole editor...
        .append("#editor p:first-child", "er")
        .assert_see_in("#editor p:first-child", "Hello bolder")
        .append("empty", "First")
        .append("empty", " words")
        .assert_value("empty", "First words")
        .append("plain", " Two")
        .assert_value("plain", "One Two")
        .await;
}

#[rstest]
#[case::editable_page(r#"<p id="first">Hello</p><p>Second</p><script>document.designMode = "on"</script>"#)]
#[case::nested_editors(r#"<div contenteditable><div id="first" contenteditable>Hello</div><p>Second</p></div>"#)]
#[tokio::test]
async fn fill_replaces_rich_text_that_takes_the_focus_through_the_editor_around_it(#[case] page: &'static str) {
    let app = html(page);

    app.visit("/")
        .fill("#first", "Replaced")
        .assert_see_in("#first", "Replaced")
        .assert_see("Second")
        .await;
}

#[tokio::test]
async fn a_page_may_use_the_clipboard() {
    let app = html(
        r#"<button onclick="navigator.clipboard.writeText('From the page').then(() => { this.textContent = 'Copied' })">Copy</button>
        <button onclick="navigator.clipboard.readText().then((text) => { this.textContent = `Read ${text}` })">Read</button>
        <input name="note" value="From a field"><textarea name="pasted"></textarea>"#,
    );

    app.visit("/")
        .press("Copy")
        .assert_see("Copied")
        .keys("pasted", "ControlOrMeta+v")
        .assert_value("pasted", "From the page")
        .keys("note", ["ControlOrMeta+a", "ControlOrMeta+c"])
        .press("Read")
        .assert_see("Read From a field")
        // The clipboard is all that a visit grants...
        .assert_script(
            "navigator.permissions.query({ name: 'geolocation' }).then(({ state }) => state === 'granted')",
            false,
        )
        .await;
}

#[tokio::test]
async fn two_clicks_are_not_a_double_click() {
    let app = html(
        r#"<b id="cell" onclick="log.textContent += 'click '" ondblclick="log.textContent += 'double'">Cell</b><p id="log"></p>"#,
    );

    let page = app.visit("/").click("#cell").click("#cell").await;
    assert_eq!(page.text("#log").await.trim(), "click click");
}

#[tokio::test]
async fn an_element_is_found_by_the_text_it_shows() {
    let app = html(
        r##"<a href="#glossary">Glossary<span hidden>Updated</span></a>
        <button onclick="document.title = 'cleared'"><svg width="9" height="9"><title>Bin</title></svg> Clear basket</button>
        <button onclick="document.title = 'closed'"><svg width="9" height="9"><title>Close</title></svg></button>
        <p hidden>Draft</p>"##,
    );

    app.visit("/")
        .assert_see_link("Glossary")
        .click("Glossary")
        .assert_script("location.hash", "#glossary")
        .press("Clear basket")
        .assert_title("cleared")
        .press("Close")
        .assert_title("closed")
        .assert_present("Draft")
        .await;
}

#[tokio::test]
async fn the_text_of_a_label_leaves_out_the_field_it_wraps() {
    let app = html(
        r#"<label>Bed <select><option>Double</option><option>Twin</option></select></label>
        <label>Notes <textarea>Late arrival</textarea></label>"#,
    );

    app.visit("/")
        .select("Bed", "Twin")
        .assert_selected("Bed", "Twin")
        .append("Notes", " by train")
        .assert_value("Notes", "Late arrival by train")
        .await;
}

/// Moving the caret, even to where it is, makes the browser forget a style that was just turned on.
#[tokio::test]
async fn typing_at_the_end_of_rich_text_keeps_a_style_that_was_just_turned_on() {
    let app = html(
        r#"<button onmousedown="event.preventDefault()" onclick="document.execCommand('bold')">Bold</button>
        <div id="editor" contenteditable><p>One</p><p>Two</p></div>
        <div id="empty" contenteditable><p><br></p></div>"#,
    );

    app.visit("/")
        .append("#editor", " ")
        .press("Bold")
        .append("#editor", "bold")
        .press("Bold")
        .type_in_slowly("#editor", " plain")
        .assert_script(
            "document.getElementById('editor').innerHTML.replace(/&nbsp;/g, ' ')",
            "<p>One</p><p>Two <b>bold</b> plain</p>",
        )
        .keys("#empty", "Home")
        .press("Bold")
        .type_in_slowly("#empty", "bold")
        .assert_script("document.getElementById('empty').innerHTML", "<p><b>bold</b></p>")
        // A caret anywhere else still goes to the end...
        .click("#editor p:first-child")
        .append("#editor", "!")
        .keys("#editor", ["Enter", "ArrowUp"])
        .append("#editor", "End")
        .assert_value("#editor", "One\n\nTwo bold plain!\n\nEnd")
        .await;
}
