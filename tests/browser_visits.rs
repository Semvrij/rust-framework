#[cfg(unix)]
use std::os::unix::fs::symlink as symlink_dir;
#[cfg(windows)]
use std::os::windows::fs::symlink_dir;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use laravel::Application;
use laravel::axum::response::Html;
use laravel::http::Request;
use laravel::testing::{City, Device, InteractsWithBrowser};
use rstest::rstest;
use serde_json::json;

use crate::support::TempDir;
use crate::support::browser::{configure, failure, html, routes};

#[tokio::test]
async fn a_page_keeps_working_after_a_second_visit() {
    let app = routes(|route| {
        route.get("/first", || async {
            Html(r#"<title>First</title><input name="note">"#)
        });
        route.get("/second", || async {
            Html(r#"<title>Second</title><input name="note">"#)
        });
    });

    let first = app.visit("/first").fill("note", "one").await;
    let second = app.visit("/second").fill("note", "two").await;

    first.append("note", "!").assert_title("First").await;
    second.append("note", "?").assert_title("Second").await;

    assert_eq!(first.value("note").await, "one!");
    assert_eq!(second.value("note").await, "two?");
}

#[tokio::test]
async fn cookies_and_storage_stay_with_their_visit() {
    let app = routes(|route| {
        route.get("/", |request: Request| async move {
            Html(format!("<p>Theme: {}</p>", request.cookie("theme").unwrap_or_default()))
        });
    });

    let dark = app.visit("/").cookie("theme", "dark").assert_see("Theme: dark").await;
    dark.execute("[document.cookie = 'seen=yes', localStorage.setItem('cart', 'full')]")
        .await;
    let plain = app.visit("/").assert_dont_see("dark").await;

    plain
        .assert_script("document.cookie.includes('seen=yes')", false)
        .assert_script("localStorage.getItem('cart')", ())
        .await;
    dark.refresh()
        .assert_see("Theme: dark")
        .assert_script("document.cookie.includes('seen=yes')", true)
        .assert_script("localStorage.getItem('cart')", "full")
        .await;
}

#[tokio::test]
async fn a_new_visit_forgets_a_page_the_test_dropped() {
    let app = html("<p>Hello</p>");

    app.visit("/")
        .execute("[document.cookie = 'seen=yes', localStorage.setItem('cart', 'full')]")
        .await;

    app.visit("/")
        .assert_script("document.cookie.includes('seen=yes')", false)
        .assert_script("localStorage.getItem('cart')", ())
        .assert_tab_count(1)
        .await;
}

#[tokio::test]
async fn the_application_never_sees_the_cookie_that_tells_visits_apart() {
    // The `api` group leaves a request's cookies as the browser sent them...
    let app = configure()
        .with_routing(|routing, _| {
            routing.api(|route| {
                route.get("/cookies", |request: Request| async move {
                    let cookies = request
                        .headers()
                        .get("cookie")
                        .map(|value| value.to_str().unwrap().to_owned());
                    Html(format!(
                        "<p>Cookies: {}.</p>",
                        cookies.unwrap_or_else(|| "none".to_owned())
                    ))
                });
            });
        })
        .create();

    app.visit("/api/cookies")
        .assert_see("Cookies: none.")
        .execute("document.cookie = 'seen=yes'")
        .refresh()
        .assert_see("Cookies: seen=yes.")
        .await;
}

#[tokio::test]
async fn a_link_from_one_visit_keeps_the_person_who_opens_it() {
    let app = routes(|route| {
        route.get("/", |request: Request| async move {
            Html(format!("<p>Theme: {}</p>", request.cookie("theme").unwrap_or_default()))
        });
    });

    let dark = app.visit("/").cookie("theme", "dark").await;
    let light = app.visit("/").cookie("theme", "light").await;
    let link = dark.url().await;

    light
        .execute(&format!("location.href = '{link}?shared=1'"))
        .assert_query_string_has("shared", "1")
        .assert_see("Theme: light")
        .await;
}

#[tokio::test]
async fn tabs_stay_with_their_visit() {
    let app = routes(|route| {
        route.get("/", || async {
            Html(r#"<title>Opener</title><button onclick="window.open('/popup')">Open</button>"#)
        });
        route.get("/popup", || async { Html("<title>Popup</title>") });
    });

    let first = app.visit("/").await;
    let second = app.visit("/").await;

    first.press("Open").assert_title("Popup").assert_tab_count(2).await;
    second.assert_title("Opener").assert_tab_count(1).await;
    first.switch_to_tab(0).assert_title("Opener").await;
}

#[tokio::test]
async fn dialogs_stay_with_their_visit() {
    let app = html(
        r#"<p>Outside</p>
        <button onclick="this.textContent = confirm('Sure?') ? 'Yes' : 'No'">Ask</button>"#,
    );

    let first = app.visit("/").await;
    let second = app.visit("/").await;

    first.press("Ask").assert_dialog_opened("Sure?").await;
    second.assert_see("Outside").await;
    first.accept_dialog().assert_see("Yes").await;
    second.assert_see("Ask").await;
}

#[tokio::test]
async fn console_messages_and_javascript_errors_stay_with_their_visit() {
    let app = html("<p>Hello</p>");

    let noisy = app.visit("/").await;
    let quiet = app.visit("/").await;
    noisy
        .execute("[console.log('from noisy'), setTimeout(() => { throw new Error('noisy broke') })]")
        .execute("new Promise((resolve) => setTimeout(resolve, 100))")
        .await;

    quiet.assert_no_console_logs().assert_no_javascript_errors().await;
    let (logs, _) = failure(noisy.assert_no_console_logs()).await;
    assert!(logs.contains("from noisy"), "{logs}");
    let (errors, _) = failure(noisy.assert_no_javascript_errors()).await;
    assert!(errors.contains("noisy broke"), "{errors}");
}

#[tokio::test]
async fn a_failure_reports_only_its_own_visit() {
    let app = routes(|route| {
        route.get("/fine", || async { Html("<title>Fine</title><p>Fine</p>") });
        route.get("/broken", || async {
            Err::<Html<&str>, _>(laravel::Error::msg("the ledger is unbalanced"))
        });
    });

    let fine = app.visit("/fine").await;
    let broken = app.visit("/broken").await;
    broken.execute("console.error('from broken')").await;

    let (message, _) = failure(fine.navigate("/fine?again").assert_title("Missing")).await;
    assert!(message.contains("/fine?again (Fine)"), "{message}");
    assert!(!message.contains("the ledger is unbalanced"), "{message}");
    assert!(!message.contains("from broken"), "{message}");

    let (message, _) = failure(broken.assert_title("Missing")).await;
    assert!(message.contains("/broken"), "{message}");
    assert!(message.contains("the ledger is unbalanced"), "{message}");
    assert!(message.contains("from broken"), "{message}");
}

#[tokio::test]
async fn visits_may_start_together() {
    let app = html("<p>Hello</p>");

    let (first, second) = tokio::join!(app.visit("/").into_future(), app.visit("/").into_future());

    first.assert_see("Hello").await;
    second.assert_see("Hello").await;
}

#[tokio::test]
async fn applications_may_be_visited_together() {
    let (blog, shop) = (html("<p>Blog</p>"), html("<p>Shop</p>"));

    let (first, second) = tokio::join!(blog.visit("/").into_future(), shop.visit("/").into_future());

    first.assert_see("Blog").await;
    second.assert_see("Shop").await;
}

#[rstest]
#[case::two_visits("visits_may_start_together")]
#[case::two_applications("applications_may_be_visited_together")]
fn a_test_takes_one_slot(#[case] test: &str) {
    // A home of its own keeps the child's only slot apart from the ones this process's tests hold...
    let home = TempDir::new("b");
    let real = std::env::home_dir().expect("the user should have a home directory");
    std::fs::create_dir(home.join(".laravel")).unwrap();
    symlink_dir(real.join(".laravel/browsers"), home.join(".laravel/browsers")).unwrap();

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("browser_visits::{test}")])
        .env(if cfg!(windows) { "USERPROFILE" } else { "HOME" }, &*home)
        .env("BROWSER_MAX_SESSIONS", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if started.elapsed() > Duration::from_secs(60) {
            child.kill().unwrap();
            panic!("`{test}` still waits for a slot after a minute");
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("1 passed"), "{stdout}");
}

#[tokio::test]
async fn a_new_visit_forgets_the_size_of_a_page_the_test_dropped() {
    let app = html("<p>Hello</p>");

    app.visit("/")
        .resize(400, 700)
        .assert_script("[innerWidth, innerHeight]", [400, 700])
        .await;

    app.visit("/")
        .assert_script("[innerWidth, innerHeight]", [1280, 720])
        .await;
}

#[tokio::test]
async fn visits_share_one_clipboard() {
    let app = html("<p>Hello</p>");

    let first = app.visit("/").await;
    let second = app.visit("/").await;

    first.execute("navigator.clipboard.writeText('From the first')").await;
    second
        .assert_script("navigator.clipboard.readText()", "From the first")
        .execute("navigator.clipboard.writeText('From the second')")
        .await;
    first
        .assert_script("navigator.clipboard.readText()", "From the second")
        .await;
}

#[tokio::test]
async fn pages_have_the_same_time_zone_language_and_color_scheme_on_every_machine() {
    const DARK: &str = "--blink-settings=preferredColorScheme=0";

    // Chrome reads the machine's settings when it starts, so run this test again in a process with others...
    if std::env::var("BROWSER_ARGS").as_deref() != Ok(DARK) {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "browser_visits::pages_have_the_same_time_zone_language_and_color_scheme_on_every_machine",
            ])
            .env("BROWSER_ARGS", DARK)
            .env("TZ", "Asia/Tokyo")
            .env("LANGUAGE", "de")
            .env("LC_ALL", "de_DE.UTF-8")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("1 passed"), "{stdout}");

        return;
    }

    const SETTINGS: &str = "[
        Intl.DateTimeFormat().resolvedOptions().timeZone,
        navigator.language,
        (1234.5).toLocaleString(),
        document.body.dataset.language,
        matchMedia('(prefers-color-scheme: light)').matches,
    ]";
    let app = routes(|route| {
        route.get("/", |request: Request| async move {
            let language = request.header("accept-language").unwrap_or_default();
            Html(format!(
                r#"<body data-language="{language}"><button onclick="window.open('/')">Open</button>"#
            ))
        });
    });

    let expected = json!(["UTC", "en-US", "1,234.5", "en-US", true]);
    app.visit("/")
        .assert_script(SETTINGS, expected.clone())
        .press("Open")
        .assert_tab_count(2)
        .assert_script(SETTINGS, expected)
        .await;
}

#[tokio::test]
async fn a_visit_in_dark_mode_is_dark_from_its_first_load_and_in_new_tabs() {
    let app = html(
        r#"<script>const loadedDark = matchMedia('(prefers-color-scheme: dark)').matches;</script>
        <button onclick="window.open('/')">Open</button>
        <a href="/" target="_blank" rel="noopener">Link</a>"#,
    );

    let dark = app.visit("/").in_dark_mode().assert_script("loadedDark", true).await;
    let light = app.visit("/").assert_script("loadedDark", false).await;

    dark.press("Open")
        .assert_tab_count(2)
        .assert_script("loadedDark", true)
        .switch_to_tab(0)
        .click("Link")
        .assert_tab_count(3)
        .assert_script("loadedDark", true)
        .await;
    light
        .press("Open")
        .assert_tab_count(2)
        .assert_script("loadedDark", false)
        .await;
}

fn settings() -> Application {
    routes(|route| {
        route.get("/", |request: Request| async move {
            let header = |name| request.header(name).unwrap_or_default().to_owned();
            Html(format!(
                r#"<body data-language="{}" data-agent="{}">
                <button onclick="window.open('/')">Open</button>
                <a href="/" target="_blank" rel="noopener">Link</a>
                <script>
                    const settings = [
                        Intl.DateTimeFormat().resolvedOptions().timeZone,
                        navigator.language,
                        (1234.5).toLocaleString(),
                        document.body.dataset.language,
                    ];
                    const agents = [navigator.userAgent, document.body.dataset.agent];
                </script>"#,
                header("accept-language"),
                header("user-agent"),
            ))
        });
        route.get("/worker.js", || async {
            let script =
                "onconnect = async ({ ports }) => ports[0].postMessage(await (await fetch('/headers')).text())";
            ([("content-type", "text/javascript")], script)
        });
        route.get("/headers", |request: Request| async move {
            let header = |name| request.header(name).unwrap_or_default().to_owned();
            format!("{} {}", header("user-agent"), header("accept-language"))
        });
    })
}

#[tokio::test]
async fn a_visit_may_choose_its_locale_timezone_and_user_agent() {
    let app = settings();

    let chosen = ["Asia/Tokyo", "pt-BR", "1.234,5", "pt-BR"];
    let agents = ["Bot/1.0", "Bot/1.0"];
    let worker = r#"new Promise((resolve) => {
        new SharedWorker('/worker.js').port.onmessage = ({ data }) => resolve(data);
    })"#;
    let page = app
        .visit("/")
        .locale("pt_BR")
        .timezone("asia/tokyo")
        .user_agent("Bot/1.0")
        .assert_script("settings", chosen)
        .assert_script("agents", agents)
        .assert_script(worker, "Bot/1.0 pt-BR")
        .await;
    app.visit("/")
        .assert_script("settings", ["UTC", "en-US", "1,234.5", "en-US"])
        .await;

    page.press("Open")
        .assert_tab_count(2)
        .assert_script("settings", chosen)
        .assert_script("agents", agents)
        .switch_to_tab(0)
        .click("Link")
        .assert_tab_count(3)
        .assert_script("settings", chosen)
        .assert_script("agents", agents)
        .await;
}

#[tokio::test]
async fn a_locale_alone_keeps_the_user_agent_of_the_browser() {
    let app = settings();

    app.visit("/")
        .locale("pt-BR")
        .assert_script("agents.every((agent) => agent.includes('Chrome/'))", true)
        .await;
}

#[tokio::test]
async fn a_user_agent_alone_keeps_the_default_language() {
    let app = settings();

    app.visit("/")
        .user_agent("Bot/1.0")
        .assert_script("settings", ["UTC", "en-US", "1,234.5", "en-US"])
        .await;
}

#[test]
#[should_panic(expected = "`Mars/Base` isn't a valid time zone, such as `Asia/Tokyo`")]
fn a_chosen_timezone_must_exist() {
    let _ = settings().visit("/").timezone("Mars/Base");
}

#[tokio::test]
async fn a_visit_with_an_invalid_locale_fails() {
    let app = settings();

    let (message, _) = failure(app.visit("/").locale("not a locale")).await;
    assert!(
        message.contains(r#"Invalid locale name: `{"locale":"not a locale"}`"#),
        "{message}"
    );
}

const SCREEN: &str = "[
    innerWidth,
    innerHeight,
    devicePixelRatio,
    navigator.maxTouchPoints > 0,
    matchMedia('(pointer: coarse)').matches,
]";

#[tokio::test]
async fn a_visit_on_a_device_has_its_screen_and_touch() {
    let app = html(
        r#"<meta name="viewport" content="width=device-width">
        <button onclick="window.open('/')">Open</button>
        <a href="/" target="_blank" rel="noopener">Link</a>"#,
    );

    let phone = json!([393, 852, 3, true, true]);
    let page = app
        .visit("/")
        .on(Device::IPhone15)
        .assert_script(SCREEN, phone.clone())
        .await;
    app.visit("/")
        .assert_script(SCREEN, json!([1280, 720, 1, false, false]))
        .await;
    app.visit("/")
        .on(Device::Desktop)
        .assert_script(SCREEN, json!([1728, 1117, 2, false, false]))
        .await;

    page.press("Open")
        .assert_tab_count(2)
        .assert_script(SCREEN, phone.clone())
        .switch_to_tab(0)
        .click("Link")
        .assert_tab_count(3)
        .assert_script(SCREEN, phone)
        .resize(852, 393)
        .assert_script(SCREEN, json!([852, 393, 3, true, true]))
        .await;
}

#[tokio::test]
async fn steps_work_on_a_phone_that_zooms_out_of_a_wide_page() {
    let app = html(
        r#"<style>body { margin: 0 } div { height: 1500px }</style>
        <button style="margin-left: 800px" onclick="this.textContent = 'Pressed'">Press</button>
        <div></div>
        <input name="email" style="margin-left: 700px">
        <button id="menu" style="margin-left: 600px" onmouseenter="this.textContent = 'Hovered'">Hover</button>"#,
    );

    app.visit("/")
        .on(Device::Mobile)
        // A phone lays out a page without a viewport tag as if it were 980 pixels wide...
        .assert_script("document.documentElement.clientWidth", 980)
        .press("Press")
        .assert_see("Pressed")
        .fill("email", "taylor@example.com")
        .assert_value("email", "taylor@example.com")
        .hover("#menu")
        .assert_see("Hovered")
        .await;
}

const POSITION: &str = "new Promise((resolve) => navigator.geolocation.getCurrentPosition(
    ({ coords }) => resolve([coords.latitude, coords.longitude]),
    (error) => resolve(error.message),
))";

#[tokio::test]
async fn a_visit_may_choose_its_geolocation() {
    let app = html(r#"<button onclick="window.open('/')">Open</button>"#);

    let page = app
        .visit("/")
        .geolocation(38.7223, -9.1393)
        .assert_script(POSITION, [38.7223, -9.1393])
        .await;
    app.visit("/").assert_script(POSITION, "User denied Geolocation").await;

    page.press("Open")
        .assert_tab_count(2)
        .assert_script(POSITION, [38.7223, -9.1393])
        .navigate("http://admin.localhost/")
        .assert_script(POSITION, [38.7223, -9.1393])
        .await;
}

#[tokio::test]
async fn a_visit_from_a_city_has_its_position_timezone_and_language() {
    let app = settings();

    app.visit("/")
        .from(City::Berlin)
        .assert_script(POSITION, [52.52, 13.405])
        .assert_script("settings", ["Europe/Berlin", "de-DE", "1.234,5", "de-DE"])
        .await;
    app.visit("/")
        .from(City::Berlin)
        .locale("en-US")
        .assert_script("settings", ["Europe/Berlin", "en-US", "1,234.5", "en-US"])
        .await;
}

#[tokio::test]
async fn a_visit_from_an_impossible_position_fails() {
    let app = settings();

    let (message, _) = failure(app.visit("/").geolocation(-118.2437, 34.0522)).await;
    assert!(message.contains("Invalid geolocation"), "{message}");
    assert!(message.contains("-118.2437"), "{message}");
}
