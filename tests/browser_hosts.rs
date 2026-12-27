//! Tests of an application that answers on more than one host.

use std::sync::Arc;

use laravel::Application;
use laravel::axum::response::Html;
use laravel::http::{Redirect, Request};
use laravel::session::Session;
use laravel::testing::InteractsWithBrowser;
use rstest::rstest;
use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio_rustls::TlsAcceptor;

use crate::support::browser::{configure, failure};

async fn show(request: Request) -> Html<String> {
    let theme = request.cookie("theme").unwrap_or_default();

    Html(format!("<p>{} with theme [{theme}]</p>", request.full_url()))
}

async fn count_visits(session: Session) -> String {
    let visits = session.get::<u32>("visits").unwrap_or(0) + 1;
    session.put("visits", visits);

    format!("Visit {visits}")
}

fn shop(app_url: &str, session_domain: &str) -> Application {
    configure()
        .with_envs([("APP_URL", app_url), ("SESSION_DOMAIN", session_domain)])
        .with_routing(|routing, _| {
            routing.web(|route| {
                for domain in ["admin.localhost", "{account}.shop.test"] {
                    route.domain(domain).group(|route| {
                        route.get("/dashboard", show);
                    });
                }
                route.get("/", show);
                route.get("/about", show);
                route.get("/visits", count_visits);
            });
        })
        .create()
}

#[rstest]
#[case("http://localhost:8000", "http://admin.localhost/dashboard")]
#[case("http://localhost:8000", "http://admin.localhost:8000/dashboard")]
#[case("https://shop.test", "https://taylor.shop.test/dashboard")]
#[tokio::test]
async fn domain_routes_answer_on_their_hosts(#[case] app_url: &str, #[case] url: &str) {
    let app = shop(app_url, "null");

    app.visit("/")
        .navigate(url)
        .assert_url_is(url)
        .assert_see(&format!("{url} with"))
        .await;
}

#[rstest]
#[case("http://shop.test", "http://admin.shop.test/visits")]
#[case("https://shop.test", "https://admin.shop.test/visits")]
#[tokio::test]
async fn a_session_domain_shares_each_visits_session_between_hosts(#[case] app_url: &str, #[case] admin_url: &str) {
    let app = shop(app_url, ".shop.test");

    let first = app.visit("/visits").assert_see("Visit 1").await;
    let second = app.visit("/visits").assert_see("Visit 1").await;

    first.navigate(admin_url).assert_see("Visit 2").await;
    first.navigate("/visits").assert_see("Visit 3").await;
    second.navigate(admin_url).assert_see("Visit 2").await;
}

#[tokio::test]
async fn a_visit_opens_on_the_chosen_host() {
    let app = shop("http://localhost:8000", "null");

    app.visit("/")
        .host("blog.example.com")
        .assert_see("http://blog.example.com:8000/ with")
        .navigate("/about")
        .assert_see("http://blog.example.com:8000/about with")
        .navigate("http://localhost:8000/about")
        .assert_see("http://localhost:8000/about with")
        .await;
}

#[test]
#[should_panic(expected = "`http://admin.localhost` isn't a valid host, such as `admin.example.com`")]
fn a_chosen_host_may_not_be_a_url() {
    let _ = shop("http://localhost:8000", "null")
        .visit("/")
        .host("http://admin.localhost");
}

#[tokio::test]
async fn a_cookie_stays_on_the_host_the_visit_opens_on() {
    let app = shop("http://localhost:8000", "null");

    app.visit("http://admin.localhost:8000/dashboard")
        .cookie("theme", "dark")
        .assert_see("with theme [dark]")
        .navigate("/about")
        .assert_see("with theme []")
        .await;
    app.visit("/about")
        .host("admin.localhost")
        .cookie("theme", "dark")
        .assert_see("with theme [dark]")
        .await;
}

#[tokio::test]
async fn a_session_domain_shares_a_cookie_between_hosts() {
    let app = shop("http://shop.test", ".shop.test");

    app.visit("/about")
        .cookie("theme", "dark")
        .assert_see("with theme [dark]")
        .navigate("http://admin.shop.test/dashboard")
        .assert_see("with theme [dark]")
        .await;
}

#[tokio::test]
async fn a_cookie_reaches_a_host_that_the_session_domain_does_not_cover() {
    let app = shop("http://localhost:8000", ".shop.test");

    app.visit("/about")
        .cookie("theme", "dark")
        .assert_see("with theme [dark]")
        .await;
}

#[rstest]
#[case("https://shop.test", "shop.test", "https://shop.test/")]
#[case(
    "https://shop.test",
    "taylor.shop.test/dashboard",
    "https://taylor.shop.test/dashboard"
)]
#[case(
    "http://localhost:8000",
    "localhost/about?tab=1",
    "http://localhost:8000/about?tab=1"
)]
#[case("http://localhost:8000", "localhost:8000/about", "http://localhost:8000/about")]
#[case("http://localhost:8000", "about", "http://localhost:8000/about")]
#[case("http://about", "/about", "http://about/about")]
#[tokio::test]
async fn a_host_of_the_application_needs_no_scheme(#[case] app_url: &str, #[case] url: &str, #[case] opened: &str) {
    let app = shop(app_url, "null");

    app.visit(url).assert_see(&format!("{opened} with")).await;
}

#[tokio::test]
async fn application_pages_can_use_the_clipboard_as_soon_as_they_open() {
    async fn copy() -> Html<&'static str> {
        Html(
            r#"<script>
                navigator.permissions.query({ name: 'clipboard-read' }).then(p => document.title = p.state);
            </script>
            <a href="https://other.test/copy" target="_blank">Open</a>"#,
        )
    }

    let app = configure()
        .with_envs([("APP_URL", "https://shop.test")])
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/", || async { Redirect::to("https://admin.shop.test/copy") });
                route.domain("other.test").group(|route| {
                    route.get("/copy", copy);
                });
                route.get("/copy", copy);
            });
        })
        .create();

    app.visit("/")
        .assert_host_is("admin.shop.test")
        .assert_title("granted")
        .click("Open")
        .assert_tab_count(2)
        .assert_host_is("other.test")
        .assert_title("granted")
        .await;
}

async fn serve_another_site(certificate: CertificateDer<'static>, key: PrivateKeyDer<'static>) -> u16 {
    let config = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key)
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let mut stream = acceptor.accept(stream).await?;
                let _ = stream.read(&mut [0; 4096]).await?;
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 12\r\nconnection: close\r\n\r\nAnother site")
                    .await?;

                stream.shutdown().await
            });
        }
    });

    port
}

#[tokio::test]
async fn the_browser_rejects_another_sites_untrusted_certificate() {
    let app = shop("https://shop.test", "null");

    let certificate = CertificateDer::from_pem_file("crates/reverb/src/reverb/testdata/localhost.pem").unwrap();
    let key = PrivateKeyDer::from_pem_file("crates/reverb/src/reverb/testdata/localhost-key.pem").unwrap();
    let port = serve_another_site(certificate, key).await;

    let page = app.visit("/").assert_see("https://shop.test/").await;
    let (message, _) = failure(page.navigate(format!("https://localhost:{port}/"))).await;
    assert!(message.contains("net::ERR_CERT_AUTHORITY_INVALID"), "{message}");
}

#[tokio::test]
async fn another_site_on_the_same_host_does_not_get_the_applications_clipboard_permission() {
    let app = shop("https://localhost", "null");

    let certificate = CertificateDer::from_slice(include_bytes!("../src/testing/browser/certificate.der"));
    let key = PrivateKeyDer::try_from(include_bytes!("../src/testing/browser/certificate.key.der").as_slice()).unwrap();
    let port = serve_another_site(certificate, key).await;
    let permission = "navigator.permissions.query({name: 'clipboard-read'}).then(p => p.state === 'granted')";

    app.visit("/")
        .assert_script(permission, true)
        .navigate(format!("https://localhost:{port}/"))
        .assert_see("Another site")
        .assert_script(permission, false)
        .await;
}
