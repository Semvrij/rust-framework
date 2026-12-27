use std::fmt::Debug;
use std::sync::{Mutex, PoisonError};

use laravel::Application;
use laravel::auth::{
    Auth, Authenticatable, Authenticate, Authenticated, RedirectIfAuthenticated, TwoFactor, TwoFactorAuthenticatable,
    TwoFactorCredentials, TwoFactorUpdate, UserProvider,
};
use laravel::axum::response::Html;
use laravel::container::Inject;
use laravel::foundation::ApplicationBuilder;
use laravel::hash::PasswordHash;
use laravel::http::{Redirect, Request};
use laravel::routing::Params;
use laravel::session::Session;
use laravel::testing::InteractsWithBrowser;
use rstest::rstest;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::support::TempDir;
use crate::support::browser::configure;

trait Id: Serialize + DeserializeOwned + Clone + Debug + PartialEq + Send + Sync + 'static {}

impl<T: Serialize + DeserializeOwned + Clone + Debug + PartialEq + Send + Sync + 'static> Id for T {}

#[derive(Clone, Debug)]
struct User<I = u64> {
    id: I,
    name: String,
    password: Option<PasswordHash>,
    two_factor: Option<TwoFactorCredentials>,
    remember_token: Option<String>,
}

impl<I> User<I> {
    fn new(id: I, name: &str) -> Self {
        Self {
            id,
            name: name.to_owned(),
            password: None,
            two_factor: None,
            remember_token: None,
        }
    }
}

impl<I: Id> Authenticatable for User<I> {
    type Id = I;

    fn auth_id(&self) -> I {
        self.id.clone()
    }

    fn auth_password(&self) -> Option<&PasswordHash> {
        self.password.as_ref()
    }

    fn remember_token(&self) -> Option<&str> {
        self.remember_token.as_deref()
    }

    fn two_factor(&self) -> Option<&TwoFactorCredentials> {
        self.two_factor.as_ref()
    }
}

impl<I: Id> TwoFactorAuthenticatable for User<I> {
    fn two_factor_account(&self) -> &str {
        &self.name
    }
}

struct Users<I = u64>(Mutex<Vec<User<I>>>);

impl<I: Id> Users<I> {
    fn get(&self, id: &I) -> Option<User<I>> {
        let users = self.0.lock().unwrap_or_else(PoisonError::into_inner);

        users.iter().find(|user| user.id == *id).cloned()
    }

    fn save(&self, user: &User<I>) {
        self.delete(&user.id);
        self.0.lock().unwrap_or_else(PoisonError::into_inner).push(user.clone());
    }

    fn delete(&self, id: &I) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|user| user.id != *id);
    }
}

impl<I: Id> UserProvider for Users<I> {
    type User = User<I>;

    async fn find(&self, id: &I) -> laravel::Result<Option<User<I>>> {
        Ok(self.get(id))
    }

    async fn find_for_login(&self, _: &str) -> laravel::Result<Option<User<I>>> {
        Ok(None)
    }

    async fn update_password(&self, _: &User<I>, _: &PasswordHash) -> laravel::Result<()> {
        Ok(())
    }

    async fn update_remember_token(&self, user: &User<I>, token: &str) -> laravel::Result<()> {
        self.save(&User {
            remember_token: Some(token.to_owned()),
            ..user.clone()
        });

        Ok(())
    }

    async fn update_two_factor(&self, user: &User<I>, update: TwoFactorUpdate<'_>) -> laravel::Result<Option<User<I>>> {
        let mut user = user.clone();
        match update {
            TwoFactorUpdate::Store(credentials) => user.two_factor = Some(credentials.clone()),
            TwoFactorUpdate::Disable(token) => {
                user.two_factor = None;
                user.remember_token = Some(token.as_str().to_owned());
            }
        }
        self.save(&user);

        Ok(Some(user))
    }
}

#[laravel::auth::page(login)]
pub(crate) async fn show_login() -> Html<&'static str> {
    Html("<h1>Log in</h1>")
}

async fn dashboard<I: Id>(user: Authenticated<User<I>>, request: Request) -> Html<String> {
    Html(format!(
        r#"<p id="user">{}</p><p id="theme">{}</p>
        <form method="post" action="/two-factor/off"><button>Turn off two-factor</button></form>
        <form method="post" action="/recovery-codes"><button>Replace recovery codes</button></form>
        <form method="post" action="/logout"><button>Log out</button></form>"#,
        user.name,
        request.cookie("theme").unwrap_or_default()
    ))
}

async fn show_session(session: Session) -> Html<String> {
    let login = session.get::<Value>("_auth.web").unwrap_or_default();

    Html(format!(
        r#"<script type="application/json" id="login">{login}</script>"#
    ))
}

async fn login_as(auth: Auth<User>, users: Inject<Users>, Params(id): Params<u64>) -> laravel::Result<Redirect> {
    auth.login(&users.get(&id).unwrap()).await?;

    Ok(Redirect::to("/session"))
}

async fn turn_off_two_factor<I: Id>(two_factor: TwoFactor<User<I>>) -> laravel::Result<Redirect> {
    two_factor.disable().await?;

    Ok(Redirect::to("/dashboard"))
}

async fn replace_recovery_codes<I: Id>(two_factor: TwoFactor<User<I>>) -> laravel::Result<Redirect> {
    two_factor.regenerate_recovery_codes().await?;

    Ok(Redirect::to("/dashboard"))
}

async fn logout<I: Id>(auth: Auth<User<I>>) -> laravel::Result<Redirect> {
    auth.logout().await?;

    Ok(Redirect::to("/login"))
}

fn with_users<I: Id>(application: ApplicationBuilder, users: &[User<I>]) -> Application {
    let users = users.to_vec();

    application
        .with_services(|services| {
            services.instance(Users(Mutex::new(users)));
        })
        .with_auth(|auth, _| {
            auth.session::<Users<I>>().discover(env!("CARGO_CRATE_NAME"));
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/login", show_login);
                route
                    .get("/register", || async { Html("<h1>Register</h1>") })
                    .middleware(RedirectIfAuthenticated);
                route.get("/", || async { Html("<h1>Home</h1>") });
                route.get("/session", show_session);
                route.get("/login-as/{id}", login_as);
                route.post("/logout", logout::<I>);
                route.middleware(Authenticate).group(|route| {
                    route.get("/dashboard", dashboard::<I>);
                    route.post("/two-factor/off", turn_off_two_factor::<I>);
                    route.post("/recovery-codes", replace_recovery_codes::<I>);
                });
            });
        })
        .create()
}

fn every_kind_of_user() -> Vec<User> {
    let mut users = Vec::new();
    for (password_name, password) in [
        ("no password", None),
        ("a password", Some(PasswordHash::from("$2y$04$hash"))),
    ] {
        for (two_factor_name, two_factor) in [
            ("no authenticator", None),
            ("an authenticator", Some(TwoFactorCredentials::generate().unwrap())),
        ] {
            for (token_name, remember_token) in [
                ("no token", None),
                ("an empty token", Some(String::new())),
                ("a token", Some("t".repeat(60))),
                ("a token with a colon", Some(format!("short:{}", "t".repeat(54)))),
                (
                    "a token of a generation",
                    Some(format!("{}:{}", "g".repeat(20), "t".repeat(39))),
                ),
            ] {
                let id = users.len() as u64 + 1;
                users.push(User {
                    password: password.clone(),
                    two_factor: two_factor.clone(),
                    remember_token,
                    ..User::new(id, &format!("{id}: {password_name}, {two_factor_name}, {token_name}."))
                });
            }
        }
    }

    users
}

#[tokio::test]
async fn acting_as_logs_in_every_kind_of_user() {
    let users = every_kind_of_user();
    assert_eq!(users.len(), 20);

    let app = with_users(configure(), &users);

    for user in &users {
        app.visit("/dashboard")
            .acting_as(user)
            .assert_path_is("/dashboard")
            .assert_see_in("#user", &user.name)
            .refresh()
            .assert_path_is("/dashboard")
            .assert_see_in("#user", &user.name)
            .await;
    }
}

#[tokio::test]
async fn acting_as_stores_the_same_login_as_logging_in() {
    let users = every_kind_of_user();

    let app = with_users(configure(), &users);

    for user in &users {
        let acting = app.visit("/session").acting_as(user).await;
        let logged_in = app.visit(format!("/login-as/{}", user.id)).await;
        let login = logged_in.assert_path_is("/session").await.text("#login").await;

        assert!(login.contains("fingerprint"), "{}: {login}", user.name);
        assert_eq!(acting.text("#login").await, login, "{}", user.name);
    }
}

#[tokio::test]
async fn acting_as_ends_when_the_users_credentials_change() {
    let taylor = User::new(1u64, "Taylor");
    let with_password = User {
        password: Some(PasswordHash::from("$2y$04$old")),
        ..taylor.clone()
    };
    let with_two_factor = User {
        two_factor: Some(TwoFactorCredentials::generate().unwrap()),
        ..taylor.clone()
    };
    let without_two_factor = User {
        remember_token: Some(format!("{}:{}", "g".repeat(20), "t".repeat(39))),
        ..taylor.clone()
    };

    let changes = [
        ("adds a password", &taylor, with_password.clone()),
        ("removes the password", &with_password, taylor.clone()),
        (
            "changes the password",
            &with_password,
            User {
                password: Some(PasswordHash::from("$2y$04$new")),
                ..taylor.clone()
            },
        ),
        ("turns on two-factor authentication", &taylor, with_two_factor.clone()),
        (
            "turns two-factor authentication back on",
            &without_two_factor,
            with_two_factor.clone(),
        ),
        (
            "turns off two-factor authentication",
            &with_two_factor,
            without_two_factor.clone(),
        ),
        (
            "changes the authenticator",
            &with_two_factor,
            User {
                two_factor: Some(TwoFactorCredentials::generate().unwrap()),
                ..taylor.clone()
            },
        ),
        (
            "turned two-factor authentication on and off again",
            &without_two_factor,
            User {
                remember_token: Some(format!("{}:{}", "h".repeat(20), "t".repeat(39))),
                ..taylor.clone()
            },
        ),
    ];

    let app = with_users(configure(), std::slice::from_ref(&taylor));

    let users = app.resolve::<Users>().await;
    for (change, before, after) in changes {
        users.save(before);
        let page = app.visit("/dashboard").acting_as(before).await;
        assert_eq!(page.text("#user").await, "Taylor", "before a user {change}");

        users.save(&after);
        page.refresh().await;
        assert!(page.url().await.ends_with("/login"), "after a user {change}");

        // The test may also hold a user that it loaded before the change...
        let page = app.visit("/dashboard").acting_as(before).await;
        assert!(
            page.url().await.ends_with("/login"),
            "an old copy of a user who {change}"
        );
        let page = app.visit("/dashboard").acting_as(&after).await;
        assert_eq!(page.text("#user").await, "Taylor", "a new copy of a user who {change}");
    }
}

#[tokio::test]
async fn acting_as_lasts_when_other_details_of_the_user_change() {
    let taylor = User::new(1u64, "Taylor");
    let with_two_factor = User {
        two_factor: Some(TwoFactorCredentials::generate().unwrap()),
        ..taylor.clone()
    };
    let changes = [
        ("name", taylor.clone(), User::new(1, "Taylor Otwell")),
        (
            "remember token",
            User {
                remember_token: Some("t".repeat(60)),
                ..taylor.clone()
            },
            User {
                remember_token: Some("u".repeat(60)),
                ..taylor.clone()
            },
        ),
        (
            "remember token of the same generation",
            User {
                remember_token: Some(format!("{}:{}", "g".repeat(20), "t".repeat(39))),
                ..taylor.clone()
            },
            User {
                remember_token: Some(format!("{}:{}", "g".repeat(20), "u".repeat(39))),
                ..taylor.clone()
            },
        ),
        (
            "remember token's generation behind an authenticator",
            with_two_factor.clone(),
            User {
                remember_token: Some(format!("{}:{}", "g".repeat(20), "t".repeat(39))),
                ..with_two_factor
            },
        ),
    ];

    let app = with_users(configure(), &[taylor]);

    let users = app.resolve::<Users>().await;
    for (detail, before, after) in changes {
        users.save(&before);
        let page = app.visit("/dashboard").acting_as(&before).await;
        users.save(&after);
        page.refresh().await;

        assert!(page.url().await.ends_with("/dashboard"), "a new {detail}");
        assert_eq!(page.text("#user").await, after.name, "a new {detail}");
    }
}

#[tokio::test]
async fn acting_as_follows_a_user_who_turns_two_factor_authentication_off() {
    let taylor = User {
        two_factor: Some(TwoFactorCredentials::generate().unwrap()),
        ..User::new(1u64, "Taylor")
    };
    let app = with_users(configure(), std::slice::from_ref(&taylor));

    let users = app.resolve::<Users>().await;
    let laptop = app.visit("/dashboard").acting_as(&taylor).await;
    let phone = app.visit("/dashboard").acting_as(&taylor).await;

    laptop
        .press("Replace recovery codes")
        .assert_path_is("/dashboard")
        .await;
    phone.refresh().assert_path_is("/dashboard").await;
    let with_new_codes = users.get(&1).unwrap();
    app.visit("/dashboard")
        .acting_as(&with_new_codes)
        .assert_path_is("/dashboard")
        .await;

    laptop.press("Turn off two-factor").assert_path_is("/dashboard").await;
    phone.refresh().assert_path_is("/login").await;
    let without_two_factor = users.get(&1).unwrap();
    assert!(without_two_factor.two_factor.is_none());
    let page = app
        .visit("/dashboard")
        .acting_as(&without_two_factor)
        .assert_path_is("/dashboard")
        .await;

    // Logging out replaces the remember token, but keeps its generation...
    page.press("Log out")
        .assert_path_is("/login")
        .navigate("/dashboard")
        .assert_path_is("/login")
        .await;
    let logged_out = users.get(&1).unwrap();
    assert_ne!(logged_out.remember_token, without_two_factor.remember_token);
    app.visit("/dashboard")
        .acting_as(&logged_out)
        .assert_path_is("/dashboard")
        .await;
}

#[tokio::test]
async fn acting_as_a_user_the_application_cannot_find_is_a_guest() {
    let taylor = User::new(1u64, "Taylor");
    let abigail = User::new(2u64, "Abigail");
    let app = with_users(configure(), std::slice::from_ref(&taylor));

    app.visit("/dashboard")
        .acting_as(&abigail)
        .assert_path_is("/login")
        .await;

    let page = app.visit("/dashboard").acting_as(&taylor).await;
    page.assert_path_is("/dashboard").await;
    app.resolve::<Users>().await.delete(&1);
    page.refresh().assert_path_is("/login").await;
}

#[rstest]
#[case::unsigned(vec![0, 1, u64::MAX])]
#[case::signed(vec![i64::MIN, -1, i64::MAX])]
#[case::text(["", "1", "01981f2e-7c1a-7cc0-9d0e-6f1f3c2b8a55", "Zoë \"<b>\" ; \\ 渋谷"].map(str::to_owned).to_vec())]
#[case::composite(vec![("acme".to_owned(), 1), ("globex".to_owned(), 1)])]
#[tokio::test]
async fn acting_as_accepts_ids_of_every_type<I: Id>(#[case] ids: Vec<I>) {
    let users: Vec<_> = ids
        .into_iter()
        .enumerate()
        .map(|(index, id)| User::new(id, &format!("User {index}.")))
        .collect();
    let app = with_users(configure(), &users);

    for user in &users {
        let page = app.visit("/dashboard").acting_as(user).refresh().await;

        assert!(page.url().await.ends_with("/dashboard"), "{:?}", user.id);
        assert_eq!(page.text("#user").await, user.name, "{:?}", user.id);
    }
}

#[rstest]
#[case::memory("memory")]
#[case::file("file")]
#[case::cookie("cookie")]
#[tokio::test]
async fn acting_as_works_with_every_session_driver_that_needs_no_server(#[case] driver: &str) {
    let taylor = User::new(1u64, "Taylor");
    let directory = TempDir::new("browser-session");
    let app = Application::configure()
        .for_testing(&directory)
        .with_env("SESSION_DRIVER", driver);
    let app = with_users(app, std::slice::from_ref(&taylor));

    let page = app.visit("/dashboard").acting_as(&taylor).refresh().await;
    assert!(page.url().await.ends_with("/dashboard"));

    page.press("Log out").navigate("/dashboard").await;
    assert!(page.url().await.ends_with("/login"));
}

#[tokio::test]
async fn acting_as_keeps_the_last_user_and_combines_with_other_settings_in_any_order() {
    let taylor = User::new(1u64, "Taylor");
    let abigail = User::new(2u64, "Abigail");
    let users = [taylor.clone(), abigail.clone()];
    let app = with_users(configure(), &users);

    app.visit("/dashboard")
        .acting_as(&taylor)
        .acting_as(&abigail)
        .assert_see_in("#user", "Abigail")
        .await;

    for visit in [
        app.visit("/dashboard")
            .acting_as(&taylor)
            .cookie("theme", "dark")
            .host("admin.localhost"),
        app.visit("/dashboard")
            .host("admin.localhost")
            .cookie("theme", "dark")
            .acting_as(&taylor),
    ] {
        visit
            .assert_host_is("admin.localhost")
            .assert_see_in("#user", "Taylor")
            .assert_see_in("#theme", "dark")
            .await;
    }
}

#[tokio::test]
async fn acting_as_logs_in_on_pages_that_do_not_need_a_user() {
    let taylor = User::new(1u64, "Taylor");
    let app = with_users(configure(), std::slice::from_ref(&taylor));

    app.visit("/register").assert_path_is("/register").await;
    app.visit("/register").acting_as(&taylor).assert_path_is("/").await;
    app.visit("/")
        .acting_as(&taylor)
        .assert_see("Home")
        .navigate("/dashboard")
        .assert_see_in("#user", "Taylor")
        .await;
}

#[tokio::test]
#[should_panic(expected = "`acting_as` signs the user's session with `APP_KEY`")]
async fn acting_as_needs_an_encryption_key() {
    let taylor = User::new(1u64, "Taylor");
    let app = configure().with_config(|config, _| config.app.key = None);
    let app = with_users(app, std::slice::from_ref(&taylor));

    app.visit("/dashboard").acting_as(&taylor).await;
}
