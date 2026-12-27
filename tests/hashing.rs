use laravel::Application;
use laravel::config::Env;
use laravel::config::hashing::{Argon, Driver, Hashing};
use laravel::hash::{self, Password, PasswordTooLong};
use laravel::http::StatusCode;
use laravel::routing::{Router, Routing};
use laravel::testing::MakesHttpRequests;
use laravel::validation::Valid;
use serde_json::json;

fn app(rounds: &str) -> Application {
    Application::configure()
        .replace_env(Env::from_iter([("BCRYPT_ROUNDS", rounds)]))
        .create()
}

fn argon_app(driver: &str, memory: &str, time: &str, threads: &str) -> Application {
    Application::configure()
        .replace_env(Env::from_iter([
            ("HASH_DRIVER", driver),
            ("ARGON_MEMORY", memory),
            ("ARGON_TIME", time),
            ("ARGON_THREADS", threads),
        ]))
        .create()
}

#[tokio::test]
async fn passwords_hash_as_2y_with_the_configured_rounds_and_check() {
    app("5")
        .scope(async || {
            let hash = hash::make("secret-password").await?;

            assert!(hash.as_str().starts_with("$2y$05$"), "{}", hash.as_str());
            assert_eq!(hash.as_str().len(), 60);
            assert!(hash::check("secret-password", &hash).await);
            assert!(!hash::check("secret-passwore", &hash).await);
            assert_ne!(hash::make("secret-password").await?, hash, "each hash has its own salt");
            Ok::<_, laravel::Error>(())
        })
        .await
        .unwrap();
}

fn random_secret() -> String {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).expect("OS randomness");
    hex::encode(bytes)
}

#[tokio::test]
async fn argon_drivers_hash_verify_and_detect_rehash() {
    for (driver, prefix, other_driver) in [
        ("argon", "$argon2i$v=19$m=1024,t=2,p=2$", "argon2id"),
        ("argon2id", "$argon2id$v=19$m=1024,t=2,p=2$", "argon"),
    ] {
        let configured = argon_app(driver, "1024", "2", "2");
        let secret = random_secret();
        let wrong = random_secret();
        let hash = configured
            .scope(async || {
                let first = hash::make(&secret).await?;
                let second = hash::make(&secret).await?;

                assert!(first.as_str().starts_with(prefix), "expected {driver} hash prefix");
                assert_ne!(first, second, "each hash has its own salt");
                assert!(hash::check(&secret, &first).await);
                assert!(!hash::check(&wrong, &first).await);
                assert!(!hash::needs_rehash(&first));
                Ok::<_, laravel::Error>(first)
            })
            .await
            .unwrap();

        argon_app(driver, "2048", "2", "2")
            .scope(async || assert!(hash::needs_rehash(&hash)))
            .await;
        argon_app(driver, "1024", "3", "2")
            .scope(async || assert!(hash::needs_rehash(&hash)))
            .await;
        argon_app(driver, "1024", "2", "1")
            .scope(async || assert!(hash::needs_rehash(&hash)))
            .await;
        argon_app(other_driver, "1024", "2", "2")
            .scope(async || assert!(hash::needs_rehash(&hash)))
            .await;
        app("4").scope(async || assert!(hash::needs_rehash(&hash))).await;
    }
}

#[tokio::test]
async fn hashes_need_rehashing_unless_they_are_2y_with_the_configured_rounds() {
    let hash = app("4")
        .scope(async || hash::make("secret-password").await)
        .await
        .unwrap();
    let as_2b = hash.as_str().replacen("$2y$", "$2b$", 1);

    app("4")
        .scope(async || {
            assert!(!hash::needs_rehash(&hash));
            assert!(hash::needs_rehash(&as_2b));
            assert!(hash::needs_rehash(""));
            assert!(hash::needs_rehash("secret-password"));
        })
        .await;
    app("5").scope(async || assert!(hash::needs_rehash(&hash))).await;
    argon_app("argon2id", "1024", "1", "1")
        .scope(async || assert!(hash::needs_rehash(&hash)))
        .await;
}

#[tokio::test]
async fn passwords_over_72_bytes_are_refused_only_for_bcrypt() {
    let at_limit = "é".repeat(36);
    let over_limit = format!("{at_limit}a");

    app("4")
        .scope(async || {
            let hash = hash::make(&at_limit).await.unwrap();
            assert!(hash::check(&at_limit, &hash).await);

            let error = hash::make(&over_limit).await.unwrap_err();
            assert!(error.is::<PasswordTooLong>());
            assert_eq!(error.status(), StatusCode::UNPROCESSABLE_ENTITY);
        })
        .await;

    for driver in ["argon", "argon2id"] {
        argon_app(driver, "1024", "1", "1")
            .scope(async || {
                let hash = hash::make(&over_limit).await.unwrap();
                assert!(hash::check(&over_limit, &hash).await);
                assert!(!hash::check(&at_limit, &hash).await);
            })
            .await;
    }
}

#[tokio::test]
async fn password_validation_allows_long_passwords_under_argon() {
    #[laravel::input]
    #[validate(anyone)]
    struct SignUp {
        #[validate(required)]
        password: Password,
    }

    async fn sign_up(Valid(form): Valid<SignUp>) -> laravel::Result<StatusCode> {
        let hashed = hash::make(&form.password).await?;
        assert!(hashed.as_str().starts_with("$argon2id$v=19$m=1024,t=1,p=1$"));
        assert!(hash::check(&form.password, &hashed).await);

        Ok(StatusCode::NO_CONTENT)
    }

    let app = Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("HASH_DRIVER", "argon2id")
        .with_routing(|routing: &mut Routing, _| {
            routing.api(|route: &mut Router| {
                route.post("/sign-up", sign_up);
            });
        })
        .create();

    let long_password = "a".repeat(100);
    app.post("/api/sign-up")
        .json(json!({ "password": long_password }))
        .await
        .assert_status(StatusCode::NO_CONTENT);
}

#[test]
fn hashing_config_defaults_and_validates_env_values() {
    let default = Hashing::default();
    assert_eq!(default.driver, Driver::Bcrypt);
    assert_eq!(default.bcrypt.rounds, 12);
    assert_eq!(
        default.argon,
        Argon {
            memory: 65_536,
            threads: 1,
            time: 4,
        }
    );
    assert_eq!(Hashing::from_env(&Env::default()), default);

    let configured = Hashing::from_env(&Env::from_iter([
        ("HASH_DRIVER", "ARGON2ID"),
        ("BCRYPT_ROUNDS", "10"),
        ("ARGON_MEMORY", "32768"),
        ("ARGON_THREADS", "2"),
        ("ARGON_TIME", "3"),
    ]));
    assert_eq!(configured.driver, Driver::Argon2id);
    assert_eq!(configured.bcrypt.rounds, 10);
    assert_eq!(
        configured.argon,
        Argon {
            memory: 32_768,
            threads: 2,
            time: 3,
        }
    );

    for (key, invalid) in [
        ("HASH_DRIVER", "md5"),
        ("BCRYPT_ROUNDS", "3"),
        ("BCRYPT_ROUNDS", "32"),
        ("BCRYPT_ROUNDS", "twelve"),
        ("ARGON_MEMORY", "4"),
        ("ARGON_MEMORY", "1000000"),
        ("ARGON_THREADS", "0"),
        ("ARGON_THREADS", "256"),
        ("ARGON_TIME", "0"),
        ("ARGON_TIME", "101"),
    ] {
        let env = Env::from_iter([(key, invalid)]);

        assert_eq!(Hashing::from_env(&env), default);
        assert!(env.validate().unwrap_err().to_string().contains(key));
    }

    let env = Env::from_iter([("ARGON_MEMORY", "8"), ("ARGON_THREADS", "2")]);
    assert_eq!(Hashing::from_env(&env).argon, default.argon);
    assert!(env.validate().unwrap_err().to_string().contains("ARGON_MEMORY"));
}

#[test]
fn invalid_hashing_settings_in_code_stop_the_application_from_starting() {
    let error = Application::configure()
        .replace_env(Env::default())
        .with_config(|config, _| config.hashing.bcrypt.rounds = 40)
        .try_create()
        .unwrap_err();

    assert_eq!(
        error.to_string(),
        "the application's password hashing is invalid: bcrypt's rounds must be between 4 and 31, not 40"
    );

    let argon_error = Application::configure()
        .replace_env(Env::default())
        .with_config(|config, _| {
            config.hashing.argon.memory = 8;
            config.hashing.argon.threads = 2;
        })
        .try_create()
        .unwrap_err();

    assert_eq!(
        argon_error.to_string(),
        "the application's password hashing is invalid: argon memory (8 KiB) must be at least 8 times threads (2)"
    );
}

#[cfg(feature = "database-sqlite")]
#[tokio::test]
async fn stored_hashes_bind_and_decode_as_text() -> laravel::Result<()> {
    use laravel::config::database::{ConnectionConfig, Database};
    use laravel::db::{self, DatabaseManager};
    use laravel::hash::PasswordHash;

    #[derive(db::FromRow)]
    struct User {
        password: PasswordHash,
        previous_password: Option<PasswordHash>,
    }

    let mut config = ConnectionConfig::new("sqlite::memory:");
    config.max_connections = 1;
    let connection = DatabaseManager::new(&Database::default(), "/tmp").connect(config)?;
    let password = PasswordHash::from("$2y$04$a00sXhTyLarJluVqJv6oIe39zZcRUDrmRAo3aeIuOn4SVlee0IjP2");
    let previous_password: Option<PasswordHash> = None;

    db::query!(
        connection,
        "CREATE TABLE users (password TEXT NOT NULL, previous_password TEXT)"
    )
    .statement()
    .await?;
    db::query!(connection, "INSERT INTO users VALUES ({password}, {previous_password})")
        .insert()
        .await?;
    let user = db::query!(connection, "SELECT * FROM users")
        .select_one_as::<User>()
        .await?
        .unwrap();
    let scalar: PasswordHash = db::query!(connection, "SELECT password FROM users")
        .scalar()
        .await?
        .unwrap();
    db::query!(connection, "INSERT INTO users (password) VALUES ({scalar})")
        .insert()
        .await?;
    let count: i64 = db::query!(connection, "SELECT COUNT(*) FROM users WHERE password = {scalar}")
        .scalar()
        .await?
        .unwrap();

    assert_eq!(user.password, password);
    assert_eq!(user.previous_password, None);
    assert_eq!(count, 2);
    Ok(())
}
