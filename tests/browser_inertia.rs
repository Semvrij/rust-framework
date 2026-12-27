use std::time::{Duration, Instant};

use laravel::Application;
use laravel::axum::response::Html;
use laravel::testing::{InteractsWithBrowser, Page};
use rstest::rstest;

use crate::support::browser::routes;

/// Do what `@inertiajs/core` does with the history, but save the first page late, as it does when the
/// component's own script takes long to load.
const APP: &str = r"
const first = JSON.parse(document.querySelector('script[data-page]').textContent);
let page = first;
const saving = setTimeout(() => {
    history.replaceState({ page }, '', page.url);
    document.dispatchEvent(new CustomEvent('inertia:navigate'));
}, 400);
const visit = (url) => {
    clearTimeout(saving);
    page = { ...page, url };
    history.pushState({ page }, '', url);
};
addEventListener('popstate', (event) => {
    if (event.state === null) {
        const url = new URL(page.url, location.href);
        url.hash = location.hash;
        history.replaceState({ page }, '', url);
    } else {
        page = event.state.page;
    }
});
document.querySelector('#register')?.addEventListener('click', (event) => {
    event.preventDefault();
    visit('/register');
});
";

fn page(url: &str, script: &str) -> Html<String> {
    Html(format!(
        r##"<script data-page="app" type="application/json">{{"component":"Home","props":{{}},"url":"{url}"}}</script>
        <div id="app">
            <a id="register" href="/register">Create your account</a>
            <a href="#privacy">Privacy</a>
            <a href="/about">About</a>
            <form action="/about"><button>Search</button></form>
            <p id="privacy">We keep your data private.</p>
        </div>
        {script}"##
    ))
}

fn app() -> Application {
    routes(|route| {
        route.get("/", || async {
            page("/", r#"<script type="module" src="/app.js"></script>"#)
        });
        route.get("/about", || async {
            page("/about", r#"<script type="module" src="/app.js"></script>"#)
        });
        route.get("/app.js", || async { ([("content-type", "text/javascript")], APP) });
        route.get("/plain", || async { Html("<h1>Plain</h1>") });
    })
}

#[tokio::test]
async fn going_back_returns_to_a_first_page_that_inertia_saves_late() {
    let app = app();

    app.visit("/")
        .press("Create your account")
        .assert_path_is("/register")
        .back()
        .assert_path_is("/")
        .await;
}

#[tokio::test]
async fn a_fragment_stays_in_the_url_of_a_page_that_inertia_saves_late() {
    let app = app();

    let page = app.visit("/").click("Privacy").assert_fragment_is("privacy").await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    page.assert_fragment_is("privacy").await;
}

/// Click a link to a fragment as soon as the page loads, and return once Inertia has saved the page.
///
/// The browser keeps the state of a page that it loads again, so only the URL tells whether the
/// click came too early.
async fn assert_keeps_fragment(page: &Page, load: &str) {
    page.click("Privacy").await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(page.script::<String>("location.hash").await, "#privacy", "{load}");
}

#[tokio::test]
async fn every_way_to_load_a_page_waits_for_inertia_to_save_it() {
    let app = app();

    let page = app.visit("/plain").await;

    page.navigate("/").await;
    assert_keeps_fragment(&page, "navigate").await;
    page.navigate("/plain").navigate("/").refresh().await;
    assert_keeps_fragment(&page, "refresh").await;
    page.click("About").await;
    assert_keeps_fragment(&page, "link").await;
    page.press("Search").await;
    assert_keeps_fragment(&page, "form").await;
    page.navigate("/").navigate("/plain").back().await;
    assert_keeps_fragment(&page, "back").await;
    page.navigate("/plain").navigate("/").back().forward().await;
    assert_keeps_fragment(&page, "forward").await;
}

async fn time_visit(script: &'static str) -> Duration {
    let app = routes(move |route| {
        route.get("/", move || async move { page("/", script) });
        route.get("/throws.js", || async {
            ([("content-type", "text/javascript")], "throw new Error('Boom')")
        });
    });

    let page = app.visit("/").await;
    let started = Instant::now();
    page.refresh().assert_see("Privacy").await;

    started.elapsed()
}

#[rstest]
#[case::no_script("")]
#[case::missing_script(r#"<script type="module" src="/missing.js"></script>"#)]
#[case::script_that_throws(r#"<script type="module" src="/throws.js"></script>"#)]
#[case::inline_script_that_rejects(r#"<script type="module">await Promise.reject(new Error("Boom"))</script>"#)]
#[tokio::test]
async fn a_page_without_a_working_inertia_doesnt_wait_for_it(#[case] script: &'static str) {
    let elapsed = time_visit(script).await;
    assert!(elapsed < Duration::from_secs(2), "the visit took {elapsed:?}");
}

#[tokio::test]
async fn a_page_whose_inertia_never_starts_still_runs_its_steps() {
    let elapsed = time_visit(r#"<script type="module">console.log("Hello")</script>"#).await;
    assert!(elapsed < Duration::from_secs(8), "the visit took {elapsed:?}");
}
