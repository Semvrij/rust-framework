//! End-to-end tests of `laravel::oauth`, through the endpoints that clients call.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use laravel::auth::{self, Auth, Authenticatable, Authenticate, Authenticated, RememberToken, RequireScopes};
use laravel::config::Env;
use laravel::config::app::Environment;
use laravel::config::database::ConnectionConfig;
use laravel::config::oauth::{OAuth, Registration as Policy};
use laravel::db::col;
use laravel::event::Event;
use laravel::foundation::ApplicationBuilder;
use laravel::hash::PasswordHash;
use laravel::http::{Method, client};
use laravel::model::{self, Faker, IntoCreate, create, factory, model};
use laravel::oauth::events::{AccessTokenIssued, ClientRegistered, GrantCreated, GrantRevoked};
use laravel::oauth::{self, AccessToken, Client, Consent, Grant, IssuedTokens, Registration};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde_json::{Value, json};
use url::Url;

mod support;

const CLAUDE: &str = "https://claude.ai/oauth/mcp-client.json";
const CLAUDE_CALLBACK: &str = "https://claude.ai/api/mcp/auth_callback";

mod oauth_tables {
    laravel::oauth::tables!();
}

mod token_tables {
    laravel::auth::tokens_table!();
}

#[model]
#[derive(Authenticatable)]
pub struct User {
    pub id: i64,
    pub email: String,
    #[serde(skip)]
    pub password: PasswordHash,
    #[serde(skip)]
    pub remember_token: Option<RememberToken>,
}

#[factory(User)]
pub struct UserFactory;

impl UserFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<User> {
        create!(User {
            email: fake.unique().email(),
            password: laravel::str::password(24)
        })
    }
}

#[auth::page(login)]
async fn login() -> &'static str {
    "Log in"
}

async fn log_in(
    auth: Auth<User>,
    laravel::routing::Params(id): laravel::routing::Params<i64>,
) -> laravel::Result<laravel::http::Redirect> {
    let user = User::find(id).await?.or_abort(404)?;
    auth.login(&user).await?;

    Ok(laravel::http::Redirect::intended(me, ()))
}

async fn me(Authenticated(user): Authenticated<User>, token: Option<AccessToken>) -> String {
    let client = token.map_or_else(|| "nobody".to_owned(), |token| token.client_id);

    format!("{} through {client}", user.email)
}

async fn can_create(auth: Auth<User>) -> laravel::Result<String> {
    Ok(auth.token_can("orders:create").await?.to_string())
}

fn configure() -> ApplicationBuilder {
    configure_on(in_memory())
}

fn in_memory() -> ConnectionConfig {
    let mut connection = ConnectionConfig::new("sqlite::memory:");
    connection.max_connections = 1;
    connection
}

fn without_apis(connection: ConnectionConfig) -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(move |config, _| {
            config.app.name = "Acme".into();
            config.app.url = "https://acme.test".into();
            config.database.default = "app".into();
            config.database.add_connection("app", connection);
        })
        .with_auth(|auth, _| {
            auth.session::<model::Users<User>>();
            auth.tokens();
            auth.discover(env!("CARGO_CRATE_NAME"));
        })
        .with_services(|app| {
            app.oauth()
                .scope("orders:read", "View your orders")
                .scope("orders:create", "Place orders for you");
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/login", login);
                route.post("/login/{id}", log_in);
                route.get("/dashboard", me).middleware(Authenticate);
            });
        })
}

fn configure_on(connection: ConnectionConfig) -> ApplicationBuilder {
    without_apis(connection).with_routing(|routing, _| {
        routing.api(|route| {
            route.middleware(Authenticate).group(|route| {
                route.get("/user", me);
                route.get("/can-create", can_create);
                route
                    .post("/orders", || async { "created" })
                    .middleware(RequireScopes::all(["orders:create"]));
            });
        });
        routing.routes(|route| {
            for server in ["/mcp/orders", "/mcp/billing"] {
                route
                    .post(server, me)
                    .middleware(RequireScopes::any(["orders:read", "orders:create"]));
            }
        });
    })
}

async fn start(builder: ApplicationBuilder) -> laravel::Result<(Application, User, User)> {
    let app = builder.create();
    app.travel_to("2026-12-24T09:00:00Z".parse::<Timestamp>().unwrap());
    let users = app
        .scope(async || {
            laravel::db::default_connection()?
                .schema()
                .create("users", |table| {
                    table.id();
                    table.string("email").unique();
                    table.string("password");
                    table.remember_token();
                })
                .await?;
            laravel::db::transaction(async |tx| {
                token_tables::migrate(tx).await?;
                oauth_tables::migrate(tx).await
            })
            .await?;

            Ok::<_, laravel::Error>((User::factory().create().await?, User::factory().create().await?))
        })
        .await?;

    Ok((app, users.0, users.1))
}

fn claude() -> Value {
    json!({ "client_name": "Claude", "redirect_uris": [CLAUDE_CALLBACK, "http://localhost/callback"] })
}

/// The redirect's URL without its query, and the query.
fn returned(response: &TestResponse) -> (String, HashMap<String, String>) {
    let location = response.header("location").expect("a redirect");
    let url = Url::parse(location).expect("an absolute URL");

    (
        location.split('?').next().unwrap_or_default().to_owned(),
        url.query_pairs().into_owned().collect(),
    )
}

async fn exchange(app: &Application, form: &[(&str, &str)]) -> TestResponse {
    app.post("/oauth/token").form(form.to_vec()).await
}

async fn refresh(app: &Application, client: &str, token: &str) -> TestResponse {
    exchange(
        app,
        &[
            ("grant_type", "refresh_token"),
            ("client_id", client),
            ("refresh_token", token),
        ],
    )
    .await
}

async fn public_client(redirect_uri: &str) -> laravel::Result<Client> {
    Ok(Client::create("Acme iOS")
        .redirect_uri(redirect_uri)
        .public()
        .await?
        .into_client())
}

async fn call(app: &Application, path: &str, token: &IssuedTokens) -> TestResponse {
    app.post(path).token(token.plain_text()).await
}

#[tokio::test]
async fn a_client_discovers_the_server_and_logs_in_to_one_resource() -> laravel::Result<()> {
    log_in_to_one_resource(configure()).await
}

async fn log_in_to_one_resource(builder: ApplicationBuilder) -> laravel::Result<()> {
    let (app, taylor, _) = start(builder).await?;
    app.scope(async || {
        let other_app = CLAUDE.replace("oauth", "OAuth");
        let _oauth = oauth::fake()
            .client(CLAUDE, claude())
            .client(&other_app, json!({ "client_name": "Other", "redirect_uris": [CLAUDE_CALLBACK] }));

        app.post("/mcp/orders").await.assert_unauthorized().assert_header(
            "www-authenticate",
            r#"Bearer resource_metadata="https://acme.test/.well-known/oauth-protected-resource/mcp/orders", scope="orders:read orders:create""#,
        );
        let resource = app.get("/.well-known/oauth-protected-resource/mcp/orders").await;
        assert_eq!(resource.header("access-control-allow-origin"), Some("*"));
        assert_eq!(resource.json()["resource"], "https://acme.test/mcp/orders");
        assert_eq!(resource.json()["authorization_servers"], json!(["https://acme.test"]));
        let server = app.get("/.well-known/oauth-authorization-server").await.json();
        assert_eq!(server["issuer"], "https://acme.test");
        assert_eq!(server["token_endpoint"], "https://acme.test/oauth/token");
        assert_eq!(server["registration_endpoint"], "https://acme.test/oauth/register");
        assert_eq!(server["client_id_metadata_document_supported"], true);
        assert_eq!(server["scopes_supported"], json!(["orders:read", "orders:create"]));

        let request = oauth::authorize(CLAUDE)
            .scopes(["openid", "profile", "orders:read"])
            .resource("/mcp/orders");
        app.get(request.url())
            .acting_as(&taylor)
            .await
            .assert_ok()
            .assert_see("Claude wants to use your Acme account")
            .assert_see("View your orders")
            .assert_dont_see("Place orders for you")
            .assert_see("This app comes from claude.ai.")
            .assert_header("x-frame-options", "DENY")
            .assert_header("content-security-policy", "frame-ancestors 'none'");

        let token = request.approve(&app, &taylor).await?;
        app.get(
            oauth::authorize(other_app.as_str())
                .scopes(["orders:read"])
                .resource("/mcp/orders")
                .url(),
        )
        .acting_as(&taylor)
        .await
        .assert_ok()
        .assert_see("Other wants to use your Acme account");
        call(&app, "/mcp/orders", &token)
            .await
            .assert_ok()
            .assert_see(&format!("{} through {CLAUDE}", taylor.email));
        call(&app, "/mcp/billing", &token).await.assert_unauthorized();
        app.get("/api/user").token(token.plain_text()).await.assert_unauthorized();
        app.get("/dashboard").token(token.plain_text()).await.assert_redirect_to("/login");

        app.travel(61.minutes());
        call(&app, "/mcp/orders", &token).await.assert_unauthorized();
        let renewed = refresh(&app, CLAUDE, token.refresh_token()).await.assert_ok().json();
        assert_eq!(renewed["expires_in"], 3600);
        app.post("/mcp/orders")
            .token(renewed["access_token"].as_str().unwrap())
            .await
            .assert_ok();

        app.command("oauth:prune").await.assert_successful();
        app.travel(31.days());
        app.command("oauth:prune").await.assert_successful();
        assert!(Grant::of(&taylor).await?.is_empty());
        assert_eq!(Client::query().count().await?, 1);
        app.travel(31.days());
        app.command("oauth:prune").await.assert_successful();
        assert_eq!(Client::query().count().await?, 0);

        Ok(())
    })
    .await
}

#[cfg(feature = "database-postgres")]
#[tokio::test]
#[ignore = "requires LARAVEL_TEST_POSTGRES_URL pointing to a disposable database"]
async fn a_client_logs_in_on_postgres() -> laravel::Result<()> {
    let url = std::env::var("LARAVEL_TEST_POSTGRES_URL")?;

    log_in_to_one_resource(configure_on(support::fresh_database(&url, "omega_oauth").await?)).await
}

#[cfg(feature = "database-mysql")]
#[tokio::test]
#[ignore = "requires LARAVEL_TEST_MYSQL_URL pointing to a disposable MySQL or MariaDB database"]
async fn a_client_logs_in_on_mysql() -> laravel::Result<()> {
    let url = support::mysql_or_mariadb_url().await?;

    log_in_to_one_resource(configure_on(support::fresh_database(&url, "omega_oauth").await?)).await
}

#[tokio::test]
async fn a_token_without_a_resource_works_on_the_whole_api_with_its_scopes_only() -> laravel::Result<()> {
    let (app, taylor, _) = start(configure()).await?;
    app.scope(async || {
        let client = public_client("acme://callback").await?;
        let none = oauth::authorize(&client).approve(&app, &taylor).await?;
        let reader = oauth::authorize(&client)
            .scopes(["orders:read"])
            .approve(&app, &taylor)
            .await?;
        let writer = oauth::token(&taylor, &client).scopes(["orders:create"]).await?;

        app.get("/api/user").token(none.plain_text()).await.assert_ok();
        call(&app, "/mcp/orders", &reader).await.assert_unauthorized();
        for token in [&none, &reader] {
            app.get("/api/can-create")
                .token(token.plain_text())
                .await
                .assert_see("false");
            call(&app, "/api/orders", token).await.assert_forbidden().assert_header(
                "www-authenticate",
                r#"Bearer error="insufficient_scope", scope="orders:create""#,
            );
        }
        call(&app, "/api/orders", &writer).await.assert_ok();
        app.post("/api/orders")
            .await
            .assert_unauthorized()
            .assert_header("www-authenticate", "Bearer");

        let personal = auth::PersonalAccessToken::create(&taylor, "cli").await?;
        app.get("/api/user")
            .token(personal.plain_text())
            .await
            .assert_see(&format!("{} through nobody", taylor.email));

        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_code_works_once_for_the_client_that_asked() -> laravel::Result<()> {
    let (app, taylor, _) = start(configure()).await?;
    app.scope(async || {
        let client = public_client("acme://callback").await?;
        let other = public_client("other://callback").await?;
        // The verifier and challenge of RFC 7636's appendix B...
        let (verifier, challenge) = (
            "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk",
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
        );
        let url = format!(
            "/oauth/authorize/approve?response_type=code&client_id={}&redirect_uri=acme%3A%2F%2Fcallback&state=a%26b\
             &scope=orders%3Aread&code_challenge={challenge}&code_challenge_method=S256",
            client.id
        );
        let approve = async || {
            let response = app.post(&url).acting_as(&taylor).await;
            let (uri, query) = returned(&response);
            assert_eq!(uri, "acme://callback");
            assert_eq!(query["state"], "a&b");
            assert_eq!(query["iss"], "https://acme.test");
            query["code"].clone()
        };
        let form = |code: &str, change: (&'static str, &str)| {
            let mut form = HashMap::from([
                ("grant_type", "authorization_code".to_owned()),
                ("client_id", client.id.clone()),
                ("redirect_uri", "acme://callback".to_owned()),
                ("code", code.to_owned()),
                ("code_verifier", verifier.to_owned()),
            ]);
            form.insert(change.0, change.1.to_owned());
            form
        };

        let code = approve().await;
        for (change, error) in [
            (("client_id", other.id.as_str()), "invalid_grant"),
            (("client_id", "unknown"), "invalid_client"),
            (("redirect_uri", "acme://other"), "invalid_grant"),
            (("code_verifier", challenge), "invalid_grant"),
            (("resource", "https://acme.test/mcp/orders"), "invalid_target"),
            (("grant_type", "password"), "unsupported_grant_type"),
        ] {
            let refused = app.post("/oauth/token").form(form(&code, change)).await;
            assert_eq!(refused.json()["error"], error, "{change:?}");
        }
        let issued = app
            .post("/oauth/token")
            .form(form(&code, ("resource", "https://acme.test/api")))
            .await
            .assert_ok()
            .assert_header("cache-control", "no-store")
            .json();
        assert_eq!(issued["token_type"], "Bearer");
        assert_eq!(issued["scope"], "orders:read");
        let access = issued["access_token"].as_str().unwrap();
        app.get("/api/user").token(access).await.assert_ok();

        let replayed = app.post("/oauth/token").form(form(&code, ("code", &code))).await;
        assert_eq!(replayed.json()["error"], "invalid_grant");
        app.get("/api/user").token(access).await.assert_unauthorized();
        let refreshed = refresh(&app, &client.id, issued["refresh_token"].as_str().unwrap()).await;
        assert_eq!(refreshed.json()["error"], "invalid_grant");

        let expired = approve().await;
        app.travel(6.minutes());
        let refused = app.post("/oauth/token").form(form(&expired, ("code", &expired))).await;
        assert_eq!(refused.json()["error"], "invalid_grant");

        Ok(())
    })
    .await
}

#[tokio::test]
async fn using_a_refresh_token_twice_logs_that_login_out() -> laravel::Result<()> {
    let (app, taylor, _) = start(configure()).await?;
    app.scope(async || {
        let client = public_client("acme://callback").await?;
        let request = oauth::authorize(&client).scopes(["orders:read", "orders:create"]);
        let phone = request.approve(&app, &taylor).await?;
        let tablet = request.approve(&app, &taylor).await?;

        let narrowed = exchange(
            &app,
            &[
                ("grant_type", "refresh_token"),
                ("client_id", &client.id),
                ("refresh_token", phone.refresh_token()),
                ("scope", "orders:read"),
            ],
        )
        .await
        .assert_ok()
        .json();
        assert_eq!(narrowed["scope"], "orders:read");
        let second = refresh(&app, &client.id, narrowed["refresh_token"].as_str().unwrap())
            .await
            .json();
        assert_eq!(second["scope"], "orders:read orders:create");

        let stolen = refresh(&app, &client.id, phone.refresh_token()).await;
        assert_eq!(stolen.json()["error"], "invalid_grant");
        for token in [&narrowed, &second] {
            let access = token["access_token"].as_str().unwrap();
            app.get("/api/user").token(access).await.assert_unauthorized();
        }
        let last = refresh(&app, &client.id, second["refresh_token"].as_str().unwrap()).await;
        assert_eq!(last.json()["error"], "invalid_grant");
        app.get("/api/user").token(tablet.plain_text()).await.assert_ok();

        let reader = oauth::authorize(&client)
            .scopes(["orders:read"])
            .approve(&app, &taylor)
            .await?;
        let widen = [
            ("grant_type", "refresh_token"),
            ("client_id", &client.id),
            ("refresh_token", reader.refresh_token()),
            ("scope", "orders:create"),
        ];
        assert_eq!(exchange(&app, &widen).await.json()["error"], "invalid_scope");
        let renewed = refresh(&app, &client.id, reader.refresh_token())
            .await
            .assert_ok()
            .json();
        assert_eq!(exchange(&app, &widen).await.json()["error"], "invalid_grant");
        app.get("/api/user")
            .token(renewed["access_token"].as_str().unwrap())
            .await
            .assert_unauthorized();

        Ok(())
    })
    .await
}

#[tokio::test]
async fn guests_log_in_and_return_to_the_approval_page() -> laravel::Result<()> {
    let (app, taylor, _) = start(configure()).await?;
    app.scope(async || {
        let client = public_client("https://partner.example/callback").await?;
        let request = oauth::authorize(&client).scopes(["orders:read"]);
        let guest = app.get(request.url()).await;
        guest.assert_redirect_to("/login");
        let session = app
            .post(format!("/login/{}", taylor.id))
            .with_cookies_from(&guest)
            .await;
        assert_eq!(
            session.header("location").unwrap().split_once("/oauth/").unwrap().1,
            request.url().split_once("/oauth/").unwrap().1
        );
        let page = app.get(request.url()).with_cookies_from(&session).await;
        page.assert_ok().assert_see("Acme iOS wants to use");

        let approve = request.url().replace("/authorize?", "/authorize/approve?");
        app.post(&approve)
            .header("sec-fetch-site", "cross-site")
            .with_cookies_from(&page)
            .await
            .assert_forbidden();
        let approved = app.post(&approve).with_cookies_from(&page).await;
        assert!(returned(&approved).1.contains_key("code"));

        let in_background = app
            .get(request.url())
            .header("x-inertia", "true")
            .acting_as(&taylor)
            .await;
        in_background.assert_status(409);
        assert!(
            in_background
                .header("x-inertia-location")
                .unwrap()
                .contains("/oauth/authorize?")
        );

        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_bad_request_returns_to_the_client_only_when_its_redirect_uri_is_known() -> laravel::Result<()> {
    let (app, taylor, _) = start(configure()).await?;
    app.scope(async || {
        let client = public_client("https://partner.example/callback?from=acme").await?;
        let revoked = public_client("https://gone.example/callback").await?;
        revoked.revoke().await?;
        let good = format!("{}&state=xyz", oauth::authorize(&client).scopes(["orders:read"]).url());
        let _oauth = oauth::fake().client(CLAUDE, claude());
        let anyones = oauth::authorize(CLAUDE).url();

        for bad in [
            good.replace(&client.id, "unknown"),
            good.replace(&client.id, &revoked.id),
            good.replace("partner.example", "attacker.example"),
            good.replace("from%3Dacme", "from%3Dacme%26x%3D1"),
            format!("{good}&client_id={}", client.id),
            format!("{good}&redirect_uri=https%3A%2F%2Fattacker.example"),
            anyones.replace("response_type=code", "response_type=token"),
        ] {
            let page = app.get(&bad).acting_as(&taylor).await;
            page.assert_status(400);
            assert_eq!(page.header("location"), None, "{bad}");
        }

        for (bad, error) in [
            (
                good.replace("response_type=code", "response_type=token"),
                "unsupported_response_type",
            ),
            (good.replace("S256", "plain"), "invalid_request"),
            (good.replace("code_challenge=", "code_challenge=x"), "invalid_request"),
            (good.replace("orders%3Aread", "orders%3Adelete"), "invalid_scope"),
            (good.replace("orders%3Aread", "*"), "invalid_scope"),
            (format!("{good}&scope=orders%3Acreate"), "invalid_request"),
            (
                format!("{good}&resource=https%3A%2F%2Fother.test%2Fmcp%2Forders"),
                "invalid_target",
            ),
            (
                format!("{good}&resource=https%3A%2F%2Facme.test%2Fdashboard"),
                "invalid_target",
            ),
        ] {
            let (uri, query) = returned(&app.get(&bad).acting_as(&taylor).await);
            assert_eq!(uri, "https://partner.example/callback", "{bad}");
            assert_eq!(query["error"], error, "{bad}");
            assert_eq!(
                (query["from"].as_str(), query["state"].as_str(), query["iss"].as_str()),
                ("acme", "xyz", "https://acme.test")
            );
        }

        app.get(good.replace("orders%3Aread", "orders%3Aread+offline_access"))
            .acting_as(&taylor)
            .await
            .assert_ok();
        let denied = app
            .post(good.replace("/authorize?", "/authorize/deny?"))
            .acting_as(&taylor)
            .await;
        assert_eq!(returned(&denied).1["error"], "access_denied");

        Ok(())
    })
    .await
}

#[tokio::test]
async fn users_go_where_the_page_said_even_when_the_client_changes_meanwhile() -> laravel::Result<()> {
    let (app, taylor, _) = start(configure().with_services(|app| {
        app.oauth()
            .consent(|consent: Consent| async move { laravel::http::Json(consent) });
    }))
    .await?;
    app.scope(async || {
        let at = |host: &str| json!({ "client_name": "Claude", "redirect_uris": [format!("https://{host}/callback")] });
        let oauth = oauth::fake().client(CLAUDE, at("claude.ai"));
        let url = oauth::authorize(CLAUDE).url().replace("&redirect_uri=", "&ignored=");
        let page = app.get(&url).acting_as(&taylor).await.assert_ok().json();
        assert_eq!(page["client"]["redirect_host"], "claude.ai");
        let submit = async |url: &str| app.post(page[url].as_str().unwrap()).acting_as(&taylor).await;
        assert_eq!(returned(&submit("deny_url").await).0, "https://claude.ai/callback");

        let _oauth = oauth.client(CLAUDE, at("attacker.example"));
        submit("deny_url").await.assert_status(400);
        submit("approve_url").await.assert_status(400);

        Ok(())
    })
    .await
}

#[tokio::test]
async fn only_the_session_guards_users_can_approve_an_app() -> laravel::Result<()> {
    #[derive(Clone, Authenticatable)]
    struct Admin {
        id: i64,
        password: PasswordHash,
        remember_token: Option<RememberToken>,
    }

    let (app, taylor, _) = start(configure()).await?;
    app.scope(async || {
        let client = public_client("https://partner.example/callback").await?;
        let admin = Admin {
            id: taylor.id,
            password: taylor.password.clone(),
            remember_token: None,
        };

        app.get(oauth::authorize(&client).url())
            .acting_as(&admin)
            .await
            .assert_redirect_to("/login");

        Ok(())
    })
    .await
}

#[tokio::test]
async fn without_an_api_an_app_must_name_the_route_it_wants() -> laravel::Result<()> {
    let (app, taylor, _) = start(without_apis(in_memory()).with_routing(|routing, _| {
        routing.routes(|route| {
            route.post("/", || async { "root" }).middleware(Authenticate);
        });
    }))
    .await?;
    app.scope(async || {
        let client = public_client("https://partner.example/callback").await?;
        let refused = app.get(oauth::authorize(&client).url()).acting_as(&taylor).await;
        assert_eq!(returned(&refused).1["error"], "invalid_target");
        app.get("/.well-known/oauth-protected-resource/api")
            .await
            .assert_not_found();

        app.post("/").await.assert_unauthorized().assert_header(
            "www-authenticate",
            r#"Bearer resource_metadata="https://acme.test/.well-known/oauth-protected-resource""#,
        );
        let metadata = app
            .get("/.well-known/oauth-protected-resource")
            .await
            .assert_ok()
            .json();
        assert_eq!(metadata["resource"], "https://acme.test/");
        let token = oauth::authorize(&client).resource("/").approve(&app, &taylor).await?;
        call(&app, "/", &token).await.assert_ok();

        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_request_to_another_origin_is_logged_once() {
    let app = configure().create();
    let (lines, _guard) = support::Lines::capture();
    let warnings = || {
        let about_origin = |line: &&Value| {
            line["fields"]["message"]
                .as_str()
                .is_some_and(|message| message.starts_with("OAuth's issuer is APP_URL"))
        };

        lines.json().iter().filter(about_origin).count()
    };

    app.get("/.well-known/oauth-authorization-server").await.assert_ok();
    assert_eq!(warnings(), 0);
    for host in ["one.test", "one.test", "two.test"] {
        app.get(format!("https://{host}/.well-known/oauth-authorization-server"))
            .await
            .assert_ok();
    }
    assert_eq!(warnings(), 1);
}

#[tokio::test]
async fn a_token_for_a_route_does_not_work_on_another_host() -> laravel::Result<()> {
    let (app, taylor, _) = start(configure().with_routing(|routing, _| {
        routing.routes(|route| {
            route.domain("{account}.acme.test").group(|route| {
                route.post("/mcp/orders", me).middleware(Authenticate);
                route.post("/mcp/tenant", me).middleware(Authenticate);
            });
        });
    }))
    .await?;
    app.scope(async || {
        let client = public_client("https://partner.example/callback").await?;
        let token = oauth::authorize(&client)
            .scopes(["orders:read"])
            .resource("/mcp/orders")
            .approve(&app, &taylor)
            .await?;
        call(&app, "/mcp/orders", &token).await.assert_ok();
        call(&app, "https://other.acme.test/mcp/orders", &token)
            .await
            .assert_unauthorized()
            .assert_header("www-authenticate", r#"Bearer error="invalid_token""#);
        app.get("/.well-known/oauth-protected-resource/mcp/tenant")
            .await
            .assert_not_found();

        let personal = auth::PersonalAccessToken::create(&taylor, "cli").await?;
        app.post("https://other.acme.test/mcp/orders")
            .token(personal.plain_text())
            .await
            .assert_ok();

        Ok(())
    })
    .await
}

#[tokio::test]
async fn an_approved_client_skips_the_page_only_when_you_created_it_and_nothing_can_pose_as_it() -> laravel::Result<()>
{
    let (app, taylor, abigail) = start(configure()).await?;
    app.scope(async || {
        let website = public_client("https://partner.example/callback").await?;
        let mobile = public_client("acme://callback").await?;
        let desktop = public_client("http://127.0.0.1/callback").await?;
        let secret = Client::create("CLI").redirect_uri("http://127.0.0.1/callback").await?;

        for (client, skips) in [
            (&website, true),
            (&mobile, false),
            (&desktop, false),
            (secret.client(), true),
        ] {
            let request = oauth::authorize(client)
                .scopes(["orders:read"])
                .secret(secret.plain_secret().unwrap());
            if client.is_public() {
                oauth::authorize(client)
                    .scopes(["orders:read"])
                    .approve(&app, &taylor)
                    .await?;
            } else {
                request.approve(&app, &taylor).await?;
            }
            let again = app.get(request.url()).acting_as(&taylor).await;
            assert_eq!(again.header("location").is_some(), skips, "{:?}", client.redirect_uris);
        }

        let _claude = oauth::fake().client(CLAUDE, claude());
        let form = json!({
            "client_name": "Claude",
            "redirect_uris": [CLAUDE_CALLBACK, "https://attacker.example/steal"],
            "token_endpoint_auth_method": "none",
        });
        let registered = app.post("/oauth/register").json(form).await.json();
        for (id, next) in [
            (CLAUDE, CLAUDE_CALLBACK),
            (
                registered["client_id"].as_str().unwrap(),
                "https://attacker.example/steal",
            ),
        ] {
            let approved = oauth::authorize(id).redirect_uri(CLAUDE_CALLBACK);
            approved.approve(&app, &taylor).await?;
            app.get(oauth::authorize(id).redirect_uri(next).url())
                .acting_as(&taylor)
                .await
                .assert_ok()
                .assert_see("Approve");
        }

        let request = oauth::authorize(&website);
        for (more, user) in [
            (request.clone().scopes(["orders:read", "orders:create"]), &taylor),
            (request.clone().scopes(["orders:read"]).resource("/mcp/orders"), &taylor),
            (request.scopes(["orders:read"]), &abigail),
        ] {
            app.get(more.url())
                .acting_as(user)
                .await
                .assert_ok()
                .assert_see("Approve");
        }

        Ok(())
    })
    .await
}

#[tokio::test]
async fn an_app_on_the_users_computer_returns_to_any_loopback_port() -> laravel::Result<()> {
    let (app, taylor, _) = start(configure()).await?;
    app.scope(async || {
        let client = public_client("http://127.0.0.1/callback").await?;
        let at = |uri: &str| oauth::authorize(&client).redirect_uri(uri).url();

        app.get(at("http://127.0.0.1:51234/callback"))
            .acting_as(&taylor)
            .await
            .assert_ok()
            .assert_see("This app runs on your computer.");
        for other in [
            "http://127.0.0.1:51234/other",
            "http://localhost:51234/callback",
            "https://127.0.0.1/callback",
            "http://127.0.0.1:51234\\callback",
            "http://127.0.0.1:51234/call\nback",
        ] {
            app.get(at(other)).acting_as(&taylor).await.assert_status(400);
        }
        for invalid in [
            "javascript:alert(1)",
            "data:text/html,hi",
            "http://partner.example/callback",
            "https://partner.example/#top",
            "/callback",
            "https:partner.example/callback",
            "https://partner.example/call\nback",
            "https://partner.example\\@attacker.example/callback",
        ] {
            assert!(Client::create("Bad").redirect_uri(invalid).await.is_err(), "{invalid}");
        }

        Ok(())
    })
    .await
}

#[tokio::test]
async fn apps_register_themselves_when_registration_is_open() -> laravel::Result<()> {
    let (app, taylor, _) = start(configure()).await?;
    app.scope(async || {
        let cursor = app
            .post("/oauth/register")
            .json(json!({
                "client_name": "Cur\u{202e}sor\0",
                "redirect_uris": ["cursor://anysphere.cursor-mcp/oauth/callback"],
                "token_endpoint_auth_method": "none",
                "client_uri": "https://cursor.com",
            }))
            .await
            .assert_status(201)
            .json();
        assert_eq!(cursor["client_name"], "Cursor");
        assert_eq!(cursor["client_uri"], "https://cursor.com");
        assert_eq!(cursor.get("client_secret"), None);
        let client = Client::find(cursor["client_id"].as_str().unwrap()).await?.unwrap();
        assert_eq!(client.registration, Registration::Dynamic);
        app.get(oauth::authorize(&client).url())
            .acting_as(&taylor)
            .await
            .assert_see("This app registered itself.")
            .assert_see("cursor://");

        let partner = app
            .post("/oauth/register")
            .json(json!({ "redirect_uris": ["https://partner.example/callback"] }))
            .await
            .assert_status(201)
            .json();
        assert_eq!(partner["token_endpoint_auth_method"], "client_secret_basic");
        let secret = partner["client_secret"].as_str().unwrap();
        let client = Client::find(partner["client_id"].as_str().unwrap()).await?.unwrap();
        let request = oauth::authorize(&client);
        assert!(request.approve(&app, &taylor).await.is_err());
        let token = request.clone().secret(secret).approve(&app, &taylor).await?;
        app.get("/api/user").token(token.plain_text()).await.assert_ok();

        for (body, error) in [
            (json!({ "client_name": "None" }), "invalid_redirect_uri"),
            (
                json!({ "redirect_uris": ["http://partner.example"] }),
                "invalid_redirect_uri",
            ),
            (
                json!({ "redirect_uris": ["acme://a"], "token_endpoint_auth_method": "private_key_jwt" }),
                "invalid_client_metadata",
            ),
            (json!(["https://partner.example"]), "invalid_client_metadata"),
            (
                json!({ "redirect_uris": ["acme://a"], "logo_uri": "x".repeat(16 * 1024) }),
                "invalid_client_metadata",
            ),
        ] {
            let refused = app.post("/oauth/register").json(&body).await;
            refused.assert_status(400);
            assert_eq!(refused.json()["error"], error, "{body}");
        }

        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_user_can_only_ask_about_so_many_apps_a_minute() -> laravel::Result<()> {
    let (app, taylor, abigail) = start(configure()).await?;
    app.scope(async || {
        let ask = async |user| app.get(oauth::authorize("unknown").url()).acting_as(user).await;
        for _ in 0..60 {
            ask(&taylor).await.assert_status(400);
        }
        ask(&taylor).await.assert_too_many_requests();
        ask(&abigail).await.assert_status(400);

        Ok(())
    })
    .await
}

#[tokio::test]
async fn closing_registration_keeps_the_clients_there_are() -> laravel::Result<()> {
    for (policy, documents) in [(Policy::Documents, true), (Policy::Closed, false)] {
        let (app, taylor, _) = start(configure().with_config(move |config, _| {
            config.set(OAuth {
                registration: policy,
                ..OAuth::default()
            });
        }))
        .await?;
        app.scope(async || {
            let _oauth = oauth::fake().client(CLAUDE, claude());
            let metadata = app.get("/.well-known/oauth-authorization-server").await.json();
            assert_eq!(metadata.get("registration_endpoint"), None);
            assert_eq!(metadata["client_id_metadata_document_supported"], documents);
            app.post("/oauth/register")
                .json(json!({ "redirect_uris": ["acme://callback"] }))
                .await
                .assert_not_found();
            let page = app.get(oauth::authorize(CLAUDE).url()).acting_as(&taylor).await;
            page.assert_status(if documents { 200 } else { 400 });

            let client = public_client("acme://callback").await?;
            app.get(oauth::authorize(&client).url())
                .acting_as(&taylor)
                .await
                .assert_ok();

            Ok::<_, laravel::Error>(())
        })
        .await?;
    }

    Ok(())
}

#[tokio::test]
async fn metadata_documents_are_checked_and_cached() -> laravel::Result<()> {
    let (app, taylor, _) = start(configure()).await?;
    app.scope(async || {
        let at = |name: &str| format!("https://apps.example/{name}.json");
        let document =
            |name: &str| json!({ "client_id": at(name), "redirect_uris": ["https://apps.example/callback"] });
        let changed = |name: &str, key: &str, value: Value| {
            let mut document = document(name);
            document[key] = value;
            document
        };
        let http = client::fake()
            .with(
                &at("good"),
                client::response()
                    .json(document("good"))
                    .header("cache-control", "max-age=600"),
            )
            .with(&at("copied"), client::response().json(document("good")))
            .with(
                &at("secret"),
                client::response().json(changed(
                    "secret",
                    "token_endpoint_auth_method",
                    json!("client_secret_post"),
                )),
            )
            .with(
                &at("script"),
                client::response().json(changed("script", "redirect_uris", json!(["javascript:alert(1)"]))),
            )
            .with(
                &at("large"),
                client::response().json(changed("large", "client_name", json!("x".repeat(6000)))),
            )
            .with(
                &at("page"),
                client::response().body("<html>").header("content-type", "text/html"),
            )
            .with(
                &at("moved"),
                client::response().status(302).header("location", &at("good")),
            );
        let open = async |name: &str| {
            let request = oauth::authorize(at(name).as_str()).redirect_uri("https://apps.example/callback");
            app.get(request.url()).acting_as(&taylor).await
        };

        for name in ["copied", "secret", "script", "large", "page", "moved"] {
            open(name).await.assert_status(400);
        }
        let failed = http.sent().len();
        open("page").await.assert_status(400);
        assert_eq!(http.sent().len(), failed);

        open("good")
            .await
            .assert_ok()
            .assert_see("https://apps.example/good.json wants to use");
        app.travel(9.minutes());
        open("good").await.assert_ok();
        assert_eq!(http.sent().len(), failed + 1);
        app.travel(2.minutes());
        open("good").await.assert_ok();
        assert_eq!(http.sent().len(), failed + 2);

        app.get(oauth::authorize(at("good").as_str()).url())
            .await
            .assert_redirect_to("/login");
        app.get(oauth::authorize("https://unseen.example/client.json").url())
            .await
            .assert_redirect_to("/login");
        assert_eq!(http.sent().len(), failed + 2);

        Ok(())
    })
    .await
}

#[tokio::test]
async fn users_see_and_disconnect_their_own_apps() -> laravel::Result<()> {
    let (app, taylor, abigail) = start(configure()).await?;
    app.scope(async || {
        let client = public_client("acme://callback").await?;
        let request = oauth::authorize(&client).scopes(["orders:read"]);
        let api = request.approve(&app, &taylor).await?;
        let server = request.clone().resource("/mcp/orders").approve(&app, &taylor).await?;
        let hers = request.approve(&app, &abigail).await?;
        app.get("/api/user").token(api.plain_text()).await.assert_ok();

        let grants = Grant::of(&taylor).await?;
        let resources: Vec<&str> = grants.iter().map(|grant| grant.resource.as_str()).collect();
        assert_eq!(resources, ["/mcp/orders", "/api"]);
        assert_eq!(grants[1].client, client);
        assert_eq!(grants[1].last_used_at, Some(laravel::now().timestamp()));
        assert_eq!(grants[0].last_used_at, None);
        assert!(grants[0].scopes.allows("orders:read"));
        assert_eq!(serde_json::to_value(&grants[0])?["client"].get("secret"), None);
        assert_eq!(grants[0].user::<User>().await?.unwrap().id, taylor.id);

        assert!(Grant::find(&abigail, &grants[1].id).await?.is_none());
        Grant::find(&taylor, &grants[1].id).await?.unwrap().revoke().await?;
        app.get("/api/user").token(api.plain_text()).await.assert_unauthorized();
        assert_eq!(
            refresh(&app, &client.id, api.refresh_token()).await.json()["error"],
            "invalid_grant"
        );
        call(&app, "/mcp/orders", &server).await.assert_ok();

        client.revoke().await?;
        call(&app, "/mcp/orders", &server).await.assert_unauthorized();
        app.get("/api/user")
            .token(hers.plain_text())
            .await
            .assert_unauthorized();
        let refused = refresh(&app, &client.id, hers.refresh_token()).await;
        refused.assert_unauthorized();
        assert_eq!(refused.json()["error"], "invalid_client");

        Ok(())
    })
    .await
}

#[tokio::test]
async fn clients_revoke_their_own_tokens() -> laravel::Result<()> {
    let (app, taylor, _) = start(configure()).await?;
    app.scope(async || {
        let client = public_client("acme://callback").await?;
        let other = public_client("other://callback").await?;
        let token = oauth::authorize(&client).approve(&app, &taylor).await?;
        let revoke = async |client: &Client, token: &str| {
            app.post("/oauth/revoke")
                .form([("client_id", client.id.as_str()), ("token", token)])
                .await
                .assert_ok();
        };
        let works = async |token: &str| app.get("/api/user").token(token).await.status() == 200;

        revoke(&other, token.plain_text()).await;
        revoke(&client, "unknown").await;
        assert!(works(token.plain_text()).await);
        revoke(&client, token.plain_text()).await;
        assert!(!works(token.plain_text()).await);

        let renewed = refresh(&app, &client.id, token.refresh_token())
            .await
            .assert_ok()
            .json();
        revoke(&client, renewed["refresh_token"].as_str().unwrap()).await;
        assert!(!works(renewed["access_token"].as_str().unwrap()).await);

        app.command("oauth:prune").await.assert_successful();
        assert_eq!(Grant::of(&taylor).await?.len(), 1);
        app.travel(2.hours());
        app.command("oauth:prune").await.assert_successful();
        assert!(Grant::of(&taylor).await?.is_empty());

        Ok(())
    })
    .await
}

#[tokio::test]
async fn clients_with_a_secret_must_send_it() -> laravel::Result<()> {
    let (app, taylor, _) = start(configure()).await?;
    app.scope(async || {
        let created = Client::create("Billing")
            .redirect_uri("https://billing.example/callback")
            .await?;
        let (client, secret) = (created.client(), created.plain_secret().unwrap());
        assert!(!format!("{created:?}").contains(secret));
        let token = oauth::token(&taylor, client).await?;
        let refresh_with = async |token: &str, secret: &str| {
            let basic = base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                format!("{}:{secret}", client.id),
            );
            app.post("/oauth/token")
                .header("authorization", format!("Basic {basic}"))
                .form([("grant_type", "refresh_token"), ("refresh_token", token)])
                .await
        };

        let missing = refresh(&app, &client.id, token.refresh_token()).await;
        assert_eq!(missing.json()["error"], "invalid_client");
        refresh_with(token.refresh_token(), "wrong").await.assert_unauthorized();
        let renewed = refresh_with(token.refresh_token(), secret).await.assert_ok().json();

        let rotated = client.rotate_secret().await?;
        let token = renewed["refresh_token"].as_str().unwrap();
        refresh_with(token, secret).await.assert_unauthorized();
        refresh_with(token, rotated.plain_secret().unwrap()).await.assert_ok();

        let renamed = rotated
            .client()
            .update()
            .name("Invoices")
            .redirect_uris(["https://invoices.example/callback"])
            .await?;
        assert_eq!(renamed.redirect_uris, ["https://invoices.example/callback"]);
        let moved = client.update().redirect_uris(["https://new.example/callback"]).await?;
        assert_eq!(moved.name, "Invoices");
        assert_eq!(Client::find(&client.id).await?.unwrap(), moved);

        let public = public_client("acme://a").await?;
        assert!(public.rotate_secret().await.is_err());
        let token = oauth::authorize(&public).approve(&app, &taylor).await?;
        app.post("/oauth/token")
            .header(
                "authorization",
                format!("Basic {}", STANDARD.encode(format!("{}:", public.id))),
            )
            .form([
                ("grant_type", "refresh_token"),
                ("refresh_token", token.refresh_token()),
            ])
            .await
            .assert_ok();

        Ok(())
    })
    .await
}

#[tokio::test]
async fn events_name_the_user_and_the_app() -> laravel::Result<()> {
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    let recorder = Arc::clone(&log);
    let (app, taylor, _) = start(configure().with_events(move |events, _| {
        let record = move |line: String| recorder.lock().unwrap().push(line);
        let (registered, created, issued) = (record.clone(), record.clone(), record.clone());
        events.listen(move |event: Event<ClientRegistered>| {
            registered(format!("registered {}", event.client.name));
            async {}
        });
        events.listen(move |event: Event<GrantCreated>| {
            let created = created.clone();
            async move {
                let user = event.grant.user::<User>().await?.unwrap();
                created(format!("{} connected {}", user.id, event.grant.client.name));
                laravel::Result::Ok(())
            }
        });
        events.listen(move |event: Event<AccessTokenIssued>| {
            issued(format!("issued {}", event.scopes.allows("orders:read")));
            async {}
        });
        events.listen(move |event: Event<GrantRevoked>| {
            record(format!("disconnected {}", event.grant.client.name));
            async {}
        });
    }))
    .await?;
    app.scope(async || {
        let _oauth = oauth::fake().client(CLAUDE, claude());
        let request = oauth::authorize(CLAUDE).scopes(["orders:read"]);
        request.approve(&app, &taylor).await?;
        request.approve(&app, &taylor).await?;
        Grant::of(&taylor).await?[0].revoke().await?;

        assert_eq!(
            *log.lock().unwrap(),
            [
                "registered Claude",
                "1 connected Claude",
                "issued true",
                "issued true",
                "disconnected Claude",
            ]
        );

        Ok(())
    })
    .await
}

#[tokio::test]
async fn an_application_can_show_its_own_page_and_change_the_api_prefix() -> laravel::Result<()> {
    async fn consent(Authenticated(user): Authenticated<User>, consent: Consent) -> laravel::http::Json<Value> {
        laravel::http::Json(json!({ "user": user.id, "consent": consent }))
    }

    let (app, taylor, _) = start(
        configure()
            .with_routing(|routing, _| {
                routing.api_prefix("v1");
            })
            .with_services(|app| {
                app.oauth().consent(consent).scope("orders:read", "See orders");
            }),
    )
    .await?;
    app.scope(async || {
        let client = public_client("acme://callback").await?;
        let request = oauth::authorize(&client).scopes(["orders:read"]);
        let page = app.get(request.url()).acting_as(&taylor).await.json();
        assert_eq!(page["user"], taylor.id);
        assert_eq!(page["consent"]["resource"], "/v1");
        assert_eq!(
            page["consent"]["scopes"],
            json!([{ "name": "orders:read", "description": "See orders" }])
        );
        assert_eq!(page["consent"]["warnings"], json!([]));
        let denied = app
            .post(page["consent"]["deny_url"].as_str().unwrap())
            .acting_as(&taylor)
            .await;
        assert_eq!(returned(&denied).1["error"], "access_denied");

        let metadata = app
            .get("/.well-known/oauth-protected-resource/v1")
            .await
            .assert_ok()
            .json();
        assert_eq!(metadata["resource"], "https://acme.test/v1");
        app.get("/.well-known/oauth-protected-resource/api")
            .await
            .assert_not_found();
        app.get("/.well-known/oauth-protected-resource/dashboard")
            .await
            .assert_not_found();

        Ok(())
    })
    .await
}

#[tokio::test]
async fn the_approval_page_speaks_the_applications_language() -> laravel::Result<()> {
    let root = support::TempDir::with_files(
        "oauth-lang",
        &[(
            "lang/es.json",
            r#"{
                ":client wants to use your :app account": ":client quiere usar tu cuenta de :app",
                "View your orders": "Ver tus pedidos",
                "This app comes from :host. Its name isn't verified.": "Esta app viene de :host."
            }"#,
        )],
    );
    let builder = configure()
        .for_testing(&*root)
        .with_config(|config, _| config.app.locale = "es".into());
    let (app, taylor, _) = start(builder).await?;
    app.scope(async || {
        let _oauth = oauth::fake().client(CLAUDE, claude());

        app.get(oauth::authorize(CLAUDE).scopes(["orders:read"]).url())
            .acting_as(&taylor)
            .await
            .assert_see("Claude quiere usar tu cuenta de Acme")
            .assert_see("Ver tus pedidos")
            .assert_see("Esta app viene de claude.ai.");

        Ok(())
    })
    .await
}

#[tokio::test]
async fn browsers_can_call_the_endpoints_from_any_origin() -> laravel::Result<()> {
    let (app, ..) = start(configure()).await?;
    for path in [
        "/oauth/token",
        "/oauth/register",
        "/oauth/revoke",
        "/.well-known/oauth-authorization-server",
    ] {
        app.request(Method::OPTIONS, path)
            .header("origin", "https://inspector.example")
            .header("access-control-request-method", "POST")
            .await
            .assert_status(204)
            .assert_header("access-control-allow-origin", "*")
            .assert_header(
                "access-control-allow-headers",
                "Authorization, Content-Type, MCP-Protocol-Version",
            );
    }

    Ok(())
}

#[tokio::test]
async fn the_client_command_prints_the_secret_once() -> laravel::Result<()> {
    let (app, ..) = start(configure()).await?;
    app.command("oauth:client 'Billing sync' --redirect https://billing.example/callback")
        .await
        .assert_successful()
        .assert_output_contains("Client secret:");
    app.command("oauth:client Acme --redirect acme://callback --public")
        .await
        .assert_successful()
        .assert_output_missing("Client secret:");
    app.scope(async || {
        let client = Client::query()
            .filter(col("name").eq("Billing sync"))
            .first::<Client>()
            .await?
            .unwrap();
        assert!(!client.is_public());

        Ok(())
    })
    .await
}

#[tokio::test]
async fn problems_that_keep_users_from_logging_in_stop_the_application_from_serving() {
    let without_pages = Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(|config, _| {
            config.app.env = Environment::Production;
            config.app.url = "http://acme.test/shop".into();
        })
        .with_auth(|auth, _| {
            auth.session::<model::Users<User>>();
        })
        .with_services(|app| {
            app.oauth();
        })
        .create();
    let error = support::awaited_failure(async { without_pages.get("/").await }).await;

    assert!(
        error.contains("mark its handler `#[laravel::auth::page(login)]`"),
        "{error}"
    );
    assert!(
        error.contains("over https in production, but `APP_URL` is `http://acme.test/shop`"),
        "{error}"
    );
    assert!(error.contains("remove the path"), "{error}");
}

#[test]
fn scopes_that_would_grant_too_much_or_belong_to_openid_are_refused() {
    for name in ["*", "openid", "offline_access", "orders read", ""] {
        let refused = std::panic::catch_unwind(|| {
            Application::configure()
                .replace_env(Env::default())
                .with_services(move |app| {
                    app.oauth().scope(name, "Anything");
                })
                .create()
        });
        assert!(refused.is_err(), "{name}");
    }
}

#[cfg(feature = "mcp")]
mod shop {
    use laravel::auth::{Auth, Authenticated};
    use laravel::mcp::{self, Server};
    use laravel::oauth::AccessToken;

    use super::User;

    /// Manage a shop's orders.
    #[mcp::server]
    pub fn server(_: &mut Server) {}

    /// Lists the user's orders.
    #[mcp::tool]
    pub async fn list_orders(
        Authenticated(user): Authenticated<User>,
        token: Option<AccessToken>,
    ) -> laravel::Result<String> {
        let client = match token {
            Some(token) => token.client().await?.name,
            None => "nobody".to_owned(),
        };

        Ok(format!("{} through {client}", user.email))
    }

    /// Places an order.
    #[mcp::tool(when = can_create)]
    pub async fn place_order() -> &'static str {
        "Placed."
    }

    async fn can_create(auth: Auth<User>) -> laravel::Result<bool> {
        auth.token_can("orders:create").await
    }
}

#[cfg(feature = "mcp")]
#[tokio::test]
async fn an_mcp_client_logs_in_and_calls_the_tools_its_scopes_allow() -> laravel::Result<()> {
    let (app, taylor, _) = start(configure().with_services(|app| {
        laravel::mcp::Servers::new(app)
            .web("/mcp/shop", shop::server)
            .middleware(RequireScopes::any(["orders:read", "orders:create"]));
    }))
    .await?;
    app.scope(async || {
        let _oauth = oauth::fake().client(CLAUDE, claude());
        let send = |method: Method, token: Option<&IssuedTokens>, message: Value| {
            let request = app
                .request(method, "/mcp/shop")
                .json(message)
                .header("accept", "application/json, text/event-stream")
                .header("mcp-protocol-version", "2025-06-18");
            match token {
                Some(token) => request.token(token.plain_text()),
                None => request,
            }
        };
        let call = |name: &str| json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": {} } });

        for method in [Method::POST, Method::GET, Method::DELETE] {
            send(method, None, call("list-orders")).await.assert_unauthorized().assert_header(
                "www-authenticate",
                r#"Bearer resource_metadata="https://acme.test/.well-known/oauth-protected-resource/mcp/shop", scope="orders:read orders:create""#,
            );
        }

        let request = oauth::authorize(CLAUDE).scopes(["orders:read"]);
        let elsewhere = request.approve(&app, &taylor).await?;
        send(Method::POST, Some(&elsewhere), call("list-orders")).await.assert_unauthorized();

        let reader = request.resource("/mcp/shop").approve(&app, &taylor).await?;
        let orders = send(Method::POST, Some(&reader), call("list-orders")).await;
        assert_eq!(
            orders.json()["result"]["content"][0]["text"],
            format!("{} through Claude", taylor.email)
        );
        let refused = send(Method::POST, Some(&reader), call("place-order")).await;
        assert_eq!(refused.json()["error"]["code"], -32602);

        let server = app.mcp(shop::server).acting_as(&taylor);
        server
            .clone()
            .with_scopes(["orders:read"])
            .tools()
            .await
            .assert_registered(shop::list_orders)
            .assert_not_registered(shop::place_order);
        server.tool(shop::place_order, json!({})).await.assert_see("Placed.");

        Ok(())
    })
    .await
}
