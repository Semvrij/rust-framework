use std::fs::File;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use laravel::Application;
use laravel::auth::{Auth, Authenticatable, Authenticate, Authenticated, TwoFactorCredentials, UserProvider};
use laravel::axum::response::Html;
use laravel::container::Inject;
use laravel::db;
use laravel::event;
use laravel::hash::PasswordHash;
use laravel::http::{Redirect, Request, UploadedFile};
use laravel::model::create;
use laravel::routing::Params;
use laravel::testing::{InteractsWithBrowser, MakesHttpRequests};
use laravel::validation::{Valid, Validate};
use rstest::rstest;
use serde::Deserialize;

use crate::browser_acting_as::show_login;
use crate::support::TempDir;
use crate::support::browser::{configure, failure, html, routes};

db::migrations!(fn users_table = "tests/fixtures/migrations/users");

mod rows {
    use laravel::model::model;

    #[model]
    pub struct User {
        pub id: i64,
        pub email: String,
    }
}

async fn list_members() -> laravel::Result<Html<String>> {
    let emails = rows::User::query()
        .order_by(rows::User::id)
        .pluck(rows::User::email)
        .await?;
    let items = emails
        .iter()
        .map(|email| format!("<li>{email}</li>"))
        .collect::<Vec<_>>()
        .join("");
    Ok(Html(format!("<ul id=\"members\">{items}</ul>")))
}

fn members() -> Application {
    configure()
        .with_envs([("DATABASE_URL", "sqlite::memory:")])
        .with_migrations(users_table())
        .refresh_database()
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/members", list_members);
            });
        })
        .create()
}

#[tokio::test]
async fn the_browser_sees_a_row_the_test_created_in_its_transaction() {
    let app = members();

    app.scope(async || {
        create!(rows::User {
            email: "taylor@laravel.com"
        })
        .await
        .unwrap();
        create!(rows::User {
            email: "abigail@laravel.com"
        })
        .await
        .unwrap();

        app.visit("/members")
            .assert_count("#members li", 2)
            .assert_see_in("#members", "taylor@laravel.com")
            .assert_see_in("#members", "abigail@laravel.com")
            .await;
    })
    .await;
}

#[tokio::test]
async fn every_visit_sees_a_row_the_test_created_in_its_transaction() {
    let app = members();

    app.scope(async || {
        let first = app.visit("/members").assert_count("#members li", 0).await;
        let second = app.visit("/members").assert_count("#members li", 0).await;
        create!(rows::User {
            email: "taylor@laravel.com"
        })
        .await
        .unwrap();

        first.refresh().assert_see_in("#members", "taylor@laravel.com").await;
        second.refresh().assert_see_in("#members", "taylor@laravel.com").await;
    })
    .await;
}

struct OrderPlaced {
    id: u64,
}

async fn place_order() -> laravel::Result<Redirect> {
    event::dispatch(OrderPlaced { id: 42 }).await?;
    Ok(Redirect::to("/placed"))
}

#[tokio::test]
async fn an_event_fake_records_what_a_browser_request_dispatched() {
    let app = routes(|route| {
        route.get("/", || async {
            Html(r#"<form method="post" action="/orders"><button>Place order</button></form>"#)
        });
        route.post("/orders", place_order);
        route.get("/placed", || async { Html("<p>Order placed</p>") });
    });

    app.scope(async || {
        let events = event::fake();
        app.visit("/")
            .press("Place order")
            .assert_path_is("/placed")
            .assert_see("Order placed")
            .await;
        events
            .assert_dispatched_times::<OrderPlaced>(1)
            .assert_dispatched_where::<OrderPlaced>(|event| event.id == 42);
    })
    .await;
}

#[derive(Default)]
struct Saves(AtomicUsize);

async fn save_slowly(saves: Inject<Saves>) -> Redirect {
    saves.0.fetch_add(1, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    Redirect::to("/saved")
}

async fn saved(saves: Inject<Saves>) -> Html<String> {
    Html(format!(
        "<p id=\"saves\">Saved {} times</p>",
        saves.0.load(Ordering::SeqCst)
    ))
}

#[tokio::test]
async fn a_click_on_a_slow_form_posts_once_to_a_swapped_service() {
    let app = configure()
        .with_services(|services| {
            services.instance(Saves::default());
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/", || async {
                    Html(r#"<form method="post" action="/save"><button>Save</button></form>"#)
                });
                route.post("/save", save_slowly);
                route.get("/saved", saved);
            });
        })
        .create();

    let saves = app.swap(Saves::default());
    let page = app.visit("/").await;
    page.click("Save").await;
    assert_eq!(page.script::<String>("location.pathname").await, "/saved");
    page.assert_see("Saved 1 times").await;
    assert_eq!(saves.0.load(Ordering::SeqCst), 1);
}

#[derive(Clone, Debug)]
struct User {
    id: u64,
    email: String,
    two_factor: Option<TwoFactorCredentials>,
}

impl Authenticatable for User {
    type Id = u64;

    fn auth_id(&self) -> u64 {
        self.id
    }

    fn auth_password(&self) -> Option<&PasswordHash> {
        None
    }

    fn remember_token(&self) -> Option<&str> {
        None
    }

    fn two_factor(&self) -> Option<&TwoFactorCredentials> {
        self.two_factor.as_ref()
    }
}

#[derive(Default)]
struct Users(Mutex<Vec<User>>);

impl UserProvider for Users {
    type User = User;

    async fn find(&self, id: &u64) -> laravel::Result<Option<User>> {
        let users = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(users.iter().find(|user| user.id == *id).cloned())
    }

    async fn find_for_login(&self, email: &str) -> laravel::Result<Option<User>> {
        let users = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(users.iter().find(|user| user.email == email).cloned())
    }

    async fn update_password(&self, _: &User, _: &PasswordHash) -> laravel::Result<()> {
        Ok(())
    }

    async fn update_remember_token(&self, _: &User, _: &str) -> laravel::Result<()> {
        Ok(())
    }
}

async fn dashboard(user: Authenticated<User>) -> Html<String> {
    Html(format!(
        r#"<p>Hello, {}</p><form method="post" action="/logout"><button>Log out</button></form>"#,
        user.email
    ))
}

async fn logout(auth: Auth<User>) -> laravel::Result<Redirect> {
    auth.logout().await?;
    Ok(Redirect::to("/goodbye"))
}

#[tokio::test]
async fn acting_as_reaches_a_protected_route_and_logging_out_signs_the_user_out() {
    let taylor = User {
        id: 1,
        email: "taylor@laravel.com".to_owned(),
        two_factor: None,
    };
    let users = vec![taylor.clone()];
    let app = configure()
        .with_services(|services| {
            services.instance(Users(Mutex::new(users)));
        })
        .with_auth(|auth, _| {
            auth.session::<Users>().discover(env!("CARGO_CRATE_NAME"));
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/login", show_login);
                route.get("/dashboard", dashboard).middleware(Authenticate);
                route.post("/logout", logout);
                route.get("/goodbye", || async { Html("<p>Goodbye</p>") });
            });
        })
        .create();

    app.visit("/dashboard")
        .acting_as(&taylor)
        .assert_path_is("/dashboard")
        .assert_see("Hello, taylor@laravel.com")
        .refresh()
        .assert_see("Hello, taylor@laravel.com")
        .press("Log out")
        .assert_path_is("/goodbye")
        .navigate("/dashboard")
        .assert_path_is("/login")
        .assert_see("Log in")
        .assert_dont_see("taylor@laravel.com")
        .await;
}

#[tokio::test]
async fn acting_as_signs_in_a_user_with_two_factor_authentication() {
    let user = User {
        id: 1,
        email: "taylor@laravel.com".to_owned(),
        two_factor: Some(TwoFactorCredentials::generate().unwrap()),
    };
    let users = vec![user.clone()];
    let app = configure()
        .with_services(|services| {
            services.instance(Users(Mutex::new(users)));
        })
        .with_auth(|auth, _| {
            auth.session::<Users>().discover(env!("CARGO_CRATE_NAME"));
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/login", show_login);
                route.get("/dashboard", dashboard).middleware(Authenticate);
            });
        })
        .create();

    app.visit("/dashboard")
        .acting_as(&user)
        .assert_path_is("/dashboard")
        .assert_see("Hello, taylor@laravel.com")
        .await;
}

#[tokio::test]
async fn acting_as_signs_the_user_in_on_the_host_the_visit_opens_on() {
    let taylor = User {
        id: 1,
        email: "taylor@laravel.com".to_owned(),
        two_factor: None,
    };
    let users = vec![taylor.clone()];
    let app = configure()
        .with_env("APP_URL", "http://localhost:8000")
        .with_services(|services| {
            services.instance(Users(Mutex::new(users)));
        })
        .with_auth(|auth, _| {
            auth.session::<Users>().discover(env!("CARGO_CRATE_NAME"));
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/login", show_login);
                route.get("/dashboard", dashboard).middleware(Authenticate);
            });
        })
        .create();

    let admin = app.visit("/dashboard").host("admin.localhost").acting_as(&taylor).await;
    let guest = app.visit("/dashboard").host("admin.localhost").await;

    admin.refresh().assert_see("Hello, taylor@laravel.com").await;
    guest.assert_path_is("/login").await;
    admin
        .navigate("http://localhost:8000/dashboard")
        .assert_path_is("/login")
        .await;
}

#[tokio::test]
async fn two_visits_stay_signed_in_as_their_own_users() {
    let taylor = User {
        id: 1,
        email: "taylor@laravel.com".to_owned(),
        two_factor: None,
    };
    let abigail = User {
        id: 2,
        email: "abigail@laravel.com".to_owned(),
        two_factor: None,
    };
    let users = vec![taylor.clone(), abigail.clone()];
    let app = configure()
        .with_services(|services| {
            services.instance(Users(Mutex::new(users)));
        })
        .with_auth(|auth, _| {
            auth.session::<Users>().discover(env!("CARGO_CRATE_NAME"));
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/login", show_login);
                route.get("/dashboard", dashboard).middleware(Authenticate);
                route.post("/logout", logout);
                route.get("/goodbye", || async { Html("<p>Goodbye</p>") });
            });
        })
        .create();

    let first = app.visit("/dashboard").acting_as(&taylor).await;
    let second = app.visit("/dashboard").acting_as(&abigail).await;
    let guest = app.visit("/dashboard").assert_path_is("/login").await;

    first.assert_see("Hello, taylor@laravel.com").await;
    second.assert_see("Hello, abigail@laravel.com").await;
    first.refresh().assert_see("Hello, taylor@laravel.com").await;
    first.press("Log out").assert_path_is("/goodbye").await;
    second.refresh().assert_see("Hello, abigail@laravel.com").await;
    guest.navigate("/dashboard").assert_path_is("/login").await;
}

fn tenant_dashboards(session_domain: Option<&'static str>, users: Vec<User>) -> Application {
    configure()
        .with_envs([("APP_URL", "http://app.localhost")])
        .with_envs(session_domain.map(|domain| ("SESSION_DOMAIN", domain)))
        .with_services(|services| {
            services.instance(Users(Mutex::new(users)));
        })
        .with_auth(|auth, _| {
            auth.session::<Users>().discover(env!("CARGO_CRATE_NAME"));
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.domain("{account}.app.localhost").group(|route| {
                    route
                        .get(
                            "/dashboard",
                            |Params(account): Params<String>, user: Authenticated<User>| async move {
                                Html(format!("<p>{} at {account}</p>", user.email))
                            },
                        )
                        .middleware(Authenticate);
                    route.get("/report", |Params(account): Params<String>| async move {
                        Err::<Html<&str>, _>(laravel::Error::msg(format!("{account} is unbalanced")))
                    });
                });
                route.get("/login", show_login);
            });
        })
        .create()
}

#[rstest]
#[case::session_of_one_host(None, "Log in")]
#[case::shared_session(Some("app.localhost"), "taylor@laravel.com at beta")]
#[tokio::test]
async fn acting_as_signs_the_user_in_to_the_first_host_unless_hosts_share_the_session(
    #[case] session_domain: Option<&'static str>,
    #[case] at_beta: &str,
) {
    let taylor = User {
        id: 1,
        email: "taylor@laravel.com".to_owned(),
        two_factor: None,
    };
    let app = tenant_dashboards(session_domain, vec![taylor.clone()]);

    app.visit("http://acme.app.localhost/dashboard")
        .acting_as(&taylor)
        .assert_see("taylor@laravel.com at acme")
        .refresh()
        .assert_see("taylor@laravel.com at acme")
        .navigate("http://beta.app.localhost/dashboard")
        .assert_see(at_beta)
        .await;
}

#[tokio::test]
async fn acting_as_survives_a_redirect_from_http_to_https() {
    let taylor = User {
        id: 1,
        email: "taylor@laravel.com".to_owned(),
        two_factor: None,
    };
    let users = vec![taylor.clone()];
    let app = configure()
        .with_envs([("APP_URL", "https://shop.test")])
        .with_services(|services| {
            services.instance(Users(Mutex::new(users)));
        })
        .with_auth(|auth, _| {
            auth.session::<Users>().discover(env!("CARGO_CRATE_NAME"));
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/", || async { Redirect::to("https://shop.test/dashboard") });
                route.get("/login", show_login);
                route.get("/dashboard", dashboard).middleware(Authenticate);
                route.post("/logout", logout);
                route.get("/goodbye", || async { Html("<p>Goodbye</p>") });
            });
        })
        .create();

    app.visit("http://shop.test/")
        .acting_as(&taylor)
        .assert_url_is("https://shop.test/dashboard")
        .assert_see("Hello, taylor@laravel.com")
        .press("Log out")
        .assert_path_is("/goodbye")
        .navigate("/dashboard")
        .assert_path_is("/login")
        .await;
}

#[tokio::test]
async fn two_visits_stay_apart_on_every_host() {
    let taylor = User {
        id: 1,
        email: "taylor@laravel.com".to_owned(),
        two_factor: None,
    };
    let abigail = User {
        id: 2,
        email: "abigail@laravel.com".to_owned(),
        two_factor: None,
    };
    let app = tenant_dashboards(None, vec![taylor.clone(), abigail.clone()]);

    let first = app
        .visit("http://acme.app.localhost/dashboard")
        .acting_as(&taylor)
        .await;
    let second = app
        .visit("http://beta.app.localhost/dashboard")
        .acting_as(&abigail)
        .await;
    first.refresh().assert_see("taylor@laravel.com at acme").await;
    second.refresh().assert_see("abigail@laravel.com at beta").await;

    // A script goes to a host that neither visit opened before...
    first
        .execute("location.host = location.host.replace('acme', 'gamma')")
        .assert_url_is("http://gamma.app.localhost/login")
        .navigate("http://gamma.app.localhost/report")
        .await;
    let ((first, _), (second, _)) = tokio::join!(
        failure(first.assert_title("Missing")),
        failure(second.assert_title("Missing"))
    );
    assert!(first.contains("gamma is unbalanced"), "{first}");
    assert!(!second.contains("is unbalanced"), "{second}");
}

#[tokio::test]
async fn a_guest_is_sent_to_the_login_page() {
    let app = configure()
        .with_services(|services| {
            services.instance(Users::default());
        })
        .with_auth(|auth, _| {
            auth.session::<Users>().discover(env!("CARGO_CRATE_NAME"));
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/login", show_login);
                route.get("/dashboard", dashboard).middleware(Authenticate);
            });
        })
        .create();

    app.visit("/dashboard").assert_path_is("/login").await;
}

#[tokio::test]
async fn the_application_reads_a_cookie_the_test_set() {
    let app = routes(|route| {
        route.get("/", |request: laravel::http::Request| async move {
            Html(format!("<p>Theme: {}</p>", request.cookie("theme").unwrap_or_default()))
        });
    });

    app.visit("/").cookie("theme", "dark").assert_see("Theme: dark").await;
}

#[tokio::test]
async fn the_application_reads_a_cookie_whose_value_looks_like_an_option() {
    let app = routes(|route| {
        route.get("/", |request: laravel::http::Request| async move {
            Html(format!("<p>Theme: {}</p>", request.cookie("theme").unwrap_or_default()))
        });
    });

    app.visit("/")
        .cookie("theme", "--headed")
        .assert_see("Theme: --headed")
        .await;
}

/// Find the users in the database, so a user is gone once the test's records are.
struct StoredUsers;

impl UserProvider for StoredUsers {
    type User = User;

    async fn find(&self, id: &u64) -> laravel::Result<Option<User>> {
        let users = rows::User::query().order_by(rows::User::id).get().await?;

        Ok(users
            .into_iter()
            .find(|user| user.id.unsigned_abs() == *id)
            .map(|user| User {
                id: *id,
                email: user.email,
                two_factor: None,
            }))
    }

    async fn find_for_login(&self, _: &str) -> laravel::Result<Option<User>> {
        Ok(None)
    }

    async fn update_password(&self, _: &User, _: &PasswordHash) -> laravel::Result<()> {
        Ok(())
    }

    async fn update_remember_token(&self, _: &User, _: &str) -> laravel::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct Reports {
    started: AtomicUsize,
    finished: AtomicUsize,
}

async fn wait_for(reports: &AtomicUsize, count: usize) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while reports.load(Ordering::SeqCst) < count {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("expected {count} reports, but only {reports:?} got there"));
}

async fn leave_during_a_report<F>(url: &str, report: fn() -> F)
where
    F: Future<Output = laravel::Result<()>> + Send + 'static,
{
    let app = configure()
        .with_envs([("DATABASE_URL", url)])
        .with_migrations(users_table())
        .refresh_database()
        .with_services(|services| {
            services.instance(StoredUsers);
            services.instance(Reports::default());
        })
        .with_auth(|auth, _| {
            auth.session::<StoredUsers>().discover(env!("CARGO_CRATE_NAME"));
        })
        .with_routing(move |routing, _| {
            routing.web(move |route| {
                route.get("/login", show_login);
                route
                    .get("/dashboard", || async {
                        Html("<h1>Dashboard</h1><script>fetch('/report')</script>")
                    })
                    .middleware(Authenticate);
                route.get("/settings", dashboard).middleware(Authenticate);
                route.get("/goodbye", || async { Html("<p>Goodbye</p>") });
                route.get("/report", move |reports: Inject<Reports>| async move {
                    reports.started.fetch_add(1, Ordering::SeqCst);
                    report().await?;
                    reports.finished.fetch_add(1, Ordering::SeqCst);

                    Ok::<_, laravel::Error>(Html("<p>Done</p>"))
                });
            });
        })
        .create();

    app.scope(async || {
        let user = create!(rows::User {
            email: "taylor@laravel.com"
        })
        .await
        .unwrap();
        let user = User {
            id: user.id.unsigned_abs(),
            email: user.email,
            two_factor: None,
        };
        let reports = app.resolve::<Reports>().await;

        let page = app.visit("/settings").acting_as(&user).await;
        for visit in 1..=5 {
            page.navigate("/dashboard").await;
            wait_for(&reports.started, visit).await;
            // The browser gives up the request once the next page answers, so go to one that needs no query...
            page.navigate("/goodbye")
                .navigate("/settings")
                .assert_path_is("/settings")
                .assert_see("Hello, taylor@laravel.com")
                .await;
            assert_eq!(rows::User::query().count().await.unwrap(), 1);
        }
        wait_for(&reports.finished, 5).await;
    })
    .await;
}

#[tokio::test]
async fn leaving_a_page_during_a_transaction_keeps_the_tests_records() {
    let files = TempDir::new("browser-left");
    let url = format!("sqlite://{}", files.join("database.sqlite").display());
    leave_during_a_report(&url, || async {
        db::transaction(async |tx| {
            tx.query(
                "WITH RECURSIVE numbers (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM numbers WHERE n < 1000000) \
                 SELECT COUNT(*) FROM numbers",
            )
            .scalar::<i64>()
            .await
        })
        .await
        .map(drop)
    })
    .await;
}

#[cfg(feature = "database-postgres")]
#[tokio::test]
#[ignore = "requires LARAVEL_TEST_POSTGRES_URL pointing to a disposable database"]
async fn leaving_a_page_between_queries_keeps_the_tests_records() {
    let url = std::env::var("LARAVEL_TEST_POSTGRES_URL").unwrap();
    leave_during_a_report(&url, || async {
        for _ in 0..200 {
            rows::User::query().count().await?;
        }

        Ok(())
    })
    .await;
}

async fn show_post(Params(id): Params<u64>) -> Html<String> {
    Html(format!("<h1>Post {id}</h1>"))
}

#[derive(Deserialize, Validate)]
#[validate(anyone)]
struct NewPost {
    #[validate(required)]
    title: String,
}

#[tokio::test]
async fn a_redirect_after_a_form_post_lands_on_the_named_route() {
    let app = routes(|route| {
        route.get("/posts/create", || async {
            Html(r#"<form method="post" action="/posts"><input name="title"><button>Create</button></form>"#)
        });
        route.post("/posts", |Valid(post): Valid<NewPost>| async move {
            Redirect::route(show_post, post.title.len() as u64).with("status", "Created")
        });
        route.get("/posts/{id}", show_post);
    });

    app.visit("/posts/create")
        .fill("title", "Hello, browser")
        .press("Create")
        .assert_path_is("/posts/14")
        .assert_route(show_post, 14)
        .assert_see("Post 14")
        .await;
}

#[derive(Deserialize, Validate)]
#[validate(anyone)]
struct Upload {
    label: String,
    avatar: UploadedFile,
}

async fn upload(Valid(upload): Valid<Upload>) -> laravel::Result<Html<String>> {
    let bytes = upload.avatar.bytes().await?;
    Ok(Html(format!(
        "<p>received {} ({} bytes, {}) labelled {}</p>",
        upload.avatar.client_name(),
        upload.avatar.size(),
        String::from_utf8_lossy(&bytes),
        upload.label,
    )))
}

#[tokio::test]
async fn an_attached_file_reaches_the_handler() {
    let app = routes(|route| {
        route.get("/", || async {
            Html(
                r#"<form method="post" action="/upload" enctype="multipart/form-data">
                    <input type="text" name="label" value="my avatar">
                    <input type="file" id="avatar" name="avatar" style="display: none">
                    <button type="submit">Upload</button>
                </form>"#,
            )
        });
        route.post("/upload", upload);
    });

    let files = TempDir::with_files("browser-upload", &[("avatar.txt", "test content")]);
    app.visit("/")
        .attach("avatar", files.join("avatar.txt"))
        .click("Upload")
        .assert_path_is("/upload")
        .assert_see("received avatar.txt (12 bytes, test content) labelled my avatar")
        .await;
}

#[tokio::test]
async fn a_failed_step_reports_the_step_and_the_page_after_five_seconds() {
    let app = html(
        r#"<html><head><title>Sign in</title></head><body style="height: 3000px"><h1>Sign in</h1><script>console.log("Hello from the page"); console.error("Boom from the page")</script></body></html>"#,
    );

    let page = app.visit("/").await;
    page.assert_see("Sign in").await;
    let (message, elapsed) = failure(async move {
        page.assert_see("Welcome back").await;
    })
    .await;

    assert!(
        message.starts_with(
            "the browser step `assert_see(\"Welcome back\")` failed: expected to see `Welcome back`, but it isn't on the page or isn't visible"
        ),
        "{message}"
    );
    assert!(message.contains("\nPage: http://localhost/ (Sign in)"), "{message}");
    assert!(message.contains("Console messages:"), "{message}");
    assert!(message.contains("[log] Hello from the page"), "{message}");
    assert!(message.contains("[error] Boom from the page"), "{message}");
    let screenshot = message
        .lines()
        .find_map(|line| line.strip_prefix("Screenshot: "))
        .unwrap_or_else(|| panic!("no screenshot in {message}"));
    let png = std::fs::read(screenshot).unwrap();
    // A PNG keeps its height in these bytes...
    let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
    assert!(height >= 3000, "the screenshot is only {height} pixels high");
    assert!(message.contains("browser_application.rs:"), "{message}");
    assert!(
        elapsed >= Duration::from_millis(4900) && elapsed < Duration::from_secs(9),
        "the failed assertion took {elapsed:?}, not about 5 seconds"
    );
}

#[tokio::test]
async fn each_project_keeps_its_own_screenshots_until_the_test_runs_again_or_for_a_week() {
    let screenshot_of = async |project: &TempDir| {
        let app = Application::configure().for_testing(project).create();

        let page = app.visit("/").await;
        let (message, _) = failure(page.execute("Promise.reject()")).await;
        let path = message.lines().find_map(|line| line.strip_prefix("Screenshot: "));

        PathBuf::from(path.unwrap_or_else(|| panic!("no screenshot in {message}")))
    };

    let (blog, shop) = (TempDir::new("blog"), TempDir::new("shop"));
    let (first, second) = (screenshot_of(&blog).await, screenshot_of(&shop).await);
    assert_ne!(first, second);
    assert_eq!(first.file_name(), second.file_name());

    let directory = first.parent().unwrap();
    for (name, days) in [("recent.png", 6), ("old.png", 8)] {
        let file = File::create(directory.join(name)).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_hours(24 * days))
            .unwrap();
    }
    assert_eq!(screenshot_of(&blog).await, first);
    assert!(first.exists() && second.exists());
    assert!(directory.join("recent.png").exists());
    assert!(!directory.join("old.png").exists());

    let name = first.file_name().unwrap().to_string_lossy();
    assert!(name.starts_with("browser--browser_application--each_project"), "{name}");
    let app = Application::configure().for_testing(&blog).create();
    let next_run = std::thread::Builder::new()
        .name(std::thread::current().name().unwrap().to_owned())
        .spawn(|| {
            tokio::runtime::Runtime::new()
                .unwrap()
                .block_on(async move { app.visit("/").await });
        })
        .unwrap();
    next_run.join().unwrap();
    assert!(!first.exists());
    assert!(second.exists() && directory.join("recent.png").exists());

    std::fs::remove_dir_all(directory).unwrap();
    std::fs::remove_dir_all(second.parent().unwrap()).unwrap();
}

#[tokio::test]
async fn a_failed_step_reports_errors_the_application_reported() {
    let app = routes(|route| {
        route.get("/", || async { Html(r#"<a href="/broken">Broken</a>"#) });
        route.get("/broken", || async {
            Err::<Html<&str>, _>(laravel::Error::msg("the ledger is unbalanced"))
        });
    });

    let page = app.visit("/").await;
    page.click("Broken").await;
    let (message, _) = failure(page.assert_see("Account settled")).await;
    assert!(message.contains("Errors the application reported:"), "{message}");
    assert!(message.contains("the ledger is unbalanced"), "{message}");
}

#[tokio::test]
async fn a_failed_step_names_a_missing_vite_manifest() {
    let directory = TempDir::new("vite-manifest");
    let app = Application::configure()
        .for_testing(&directory)
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/", || async { laravel::view::vite(["resources/js/app.ts"]) });
            });
        })
        .create();

    let page = app.visit("/").refresh().await;
    let (message, _) = failure(page.assert_see("Welcome")).await;
    assert_eq!(
        message
            .matches("manifest.json` is missing: run `npm run build`")
            .count(),
        1,
        "{message}"
    );

    app.get("/").await.assert_nothing_reported();
}

#[tokio::test]
async fn pages_use_the_built_assets_unless_vite_is_running() {
    let directory = TempDir::with_files(
        "vite-hot",
        &[
            (
                "public/build/.vite/manifest.json",
                r#"{"resources/js/app.js": {"file": "assets/app.js"}, "resources/js/chat.js": {"file": "assets/chat.js"}}"#,
            ),
            ("public/build/assets/chat.js", "document.body.append('Chat')"),
            ("public/build/assets/app.js", "document.body.append('Built')"),
        ],
    );
    let app = Application::configure()
        .for_testing(&directory)
        .with_env("APP_DEBUG", "true")
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/", || async {
                    Html(format!(
                        "{}\n{}\n{}",
                        laravel::view::vite_react_refresh(),
                        laravel::view::vite(["resources/js/app.js"]),
                        laravel::view::vite(["resources/js/chat.js"])
                    ))
                });
            });
        })
        .create();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    directory.write("public/hot", &format!("http://{address}"));
    let page = app
        .visit("/")
        .assert_see("Built")
        .assert_see("Chat")
        .assert_script(
            &format!("document.documentElement.outerHTML.includes('{address}')"),
            false,
        )
        .await;

    let vite = laravel::axum::Router::new().fallback(|| async {
        (
            [
                ("access-control-allow-origin", "*"),
                ("content-type", "text/javascript"),
            ],
            "document.body.append('Hot')",
        )
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    directory.write("public/hot", &format!("http://{}", listener.local_addr().unwrap()));
    tokio::spawn(laravel::axum::serve(listener, vite).into_future());
    page.refresh()
        .assert_see("Hot")
        .assert_script("document.documentElement.outerHTML.includes('/_laravel/reload')", false)
        .await;
}

#[tokio::test]
async fn the_application_may_compress_its_pages_without_vite() {
    let app = routes(|route| {
        route.get("/", |request: Request| async move {
            let encodings = request.headers().get("accept-encoding");
            Html(format!("<body>{encodings:?}</body>"))
        });
    });

    app.visit("/").assert_see("gzip").await;
}

#[tokio::test]
async fn a_server_error_shows_no_debug_details() {
    let app = routes(|route| {
        route.get("/broken", || async {
            Err::<Html<&str>, _>(laravel::Error::msg("the ledger is unbalanced"))
        });
        route.get("/json", || async {
            Html(
                "<body><script>
                    fetch('/broken', { headers: { Accept: 'application/json' } })
                        .then(response => response.text())
                        .then(json => document.body.textContent = json)
                </script></body>",
            )
        });
    });

    app.visit("/broken")
        .await
        .assert_see("Server Error")
        .assert_dont_see("the ledger is unbalanced")
        .await;
    app.visit("/json")
        .await
        .assert_see(r#"{"message":"Server Error"}"#)
        .await;
}
