//! Tests of what a browser test does when Chrome, a page, or the test itself gives out.

use std::io::Read as _;
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::time::Duration;

use laravel::axum::response::Html;
use laravel::testing::InteractsWithBrowser;

use crate::support::browser::{failure, html, routes};

/// Set in a child process, whose only Chrome a test can kill without harm to the other tests.
const CHILD: &str = "LARAVEL_BROWSER_CRASH_CHILD";

fn child(test: &str, value: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", &format!("browser_crashes::{test}")])
        .env(CHILD, value)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    command
}

fn kill_chrome() {
    let parent = std::process::id();
    let status = if cfg!(windows) {
        let script = format!(
            "Get-CimInstance Win32_Process -Filter \"ParentProcessId={parent} AND Name LIKE 'chrome%'\" | ForEach-Object {{ Stop-Process -Force $_.ProcessId }}"
        );
        Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .status()
    } else {
        // With a window, Chrome is the child of the shell that watches it...
        Command::new("sh")
            .args(["-c", r#"pkill -KILL -P "$0,$(pgrep -d, -P "$0")""#, &parent.to_string()])
            .status()
    };

    assert!(status.unwrap().success());
}

#[tokio::test]
async fn a_crashed_tab_fails_its_test_and_no_other_visit() {
    let app = html("<p>Hello</p>");

    let other = app.visit("/").await;
    let page = app.visit("/").await;
    failure(page.navigate("chrome://crash")).await;

    let (message, elapsed) = failure(page.assert_see("Hello")).await;
    assert!(
        message.contains("`assert_see(\"Hello\")` failed: the tab crashed"),
        "{message}"
    );
    assert!(elapsed < Duration::from_secs(3), "took {elapsed:?}");

    other.assert_see("Hello").await;
    app.visit("/").assert_see("Hello").await;
}

#[tokio::test]
async fn a_killed_chrome_fails_its_test_and_the_next_one_starts_another() {
    if std::env::var_os(CHILD).is_none() {
        let output = child("a_killed_chrome_fails_its_test_and_the_next_one_starts_another", "")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{stdout}");

        return;
    }

    let app = html("<p>Hello</p>");

    let page = app.visit("/").await;
    let waiting = failure(page.execute("new Promise(() => {})"));
    let killing = tokio::task::spawn_blocking(|| {
        std::thread::sleep(Duration::from_millis(300));
        kill_chrome();
    });
    let ((message, elapsed), _) = tokio::join!(waiting, killing);
    assert!(message.contains("failed: Chrome quit"), "{message}");
    assert!(elapsed < Duration::from_secs(10), "took {elapsed:?}");

    let (message, elapsed) = failure(page.assert_see("Hello")).await;
    assert!(message.contains("failed: Chrome quit"), "{message}");
    assert!(elapsed < Duration::from_secs(3), "took {elapsed:?}");

    app.visit("/").assert_see("Hello").await;
}

#[tokio::test]
async fn chrome_quits_with_a_killed_test() {
    if let Ok(port) = std::env::var(CHILD) {
        let app = html("<p>Hello</p>");

        app.visit("/")
            .execute(&format!("void fetch('http://127.0.0.1:{port}/')"))
            .execute("while (true) {}")
            .await;

        return;
    }

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let debugging_port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut child = child("chrome_quits_with_a_killed_test", &port.to_string())
        .env("BROWSER_ARGS", format!("--remote-debugging-port={debugging_port}"))
        .spawn()
        .unwrap();
    listener.set_nonblocking(true).unwrap();
    while listener.accept().is_err() {
        assert!(
            child.try_wait().unwrap().is_none(),
            "the test ended before its page asked for anything"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut chrome = TcpStream::connect(("127.0.0.1", debugging_port)).unwrap();
    child.kill().unwrap();
    child.wait().unwrap();

    // The connection stays open for as long as Chrome runs, since nothing is sent on it...
    chrome.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    match chrome.read(&mut [0]) {
        Ok(0) => {}
        Ok(_) => panic!("Chrome sent an answer that nothing asked for"),
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
        Err(error) => panic!("Chrome still runs: {error}"),
    }
}

#[tokio::test]
async fn a_page_that_never_loads_fails_its_test() {
    let app = routes(|route| {
        route.get("/", || async { Html("<p>Hello</p>") });
        route.get("/never", || async { std::future::pending::<Html<&str>>().await });
        route.get("/endless", || async { Html("<script>while (true) {}</script>") });
    });

    let page = app.visit("/").await;
    let ((never, _), (endless, _)) = tokio::join!(failure(page.navigate("/never")), failure(app.visit("/endless")));
    for message in [never, endless] {
        assert!(message.contains("failed: the page didn't load within 15s"), "{message}");
    }

    app.visit("/").assert_see("Hello").await;
}

#[tokio::test]
async fn a_script_that_never_ends_fails_its_test() {
    let app = html("<p>Hello</p>");

    let page = app.visit("/").await;
    let (message, elapsed) = failure(page.execute("while (true) {}")).await;
    assert!(
        message.contains("failed: Chrome didn't answer `Runtime.evaluate` within 15s"),
        "{message}"
    );
    assert!(elapsed < Duration::from_secs(20), "took {elapsed:?}");

    app.visit("/").assert_see("Hello").await;
}
