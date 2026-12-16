use std::path::PathBuf;
use std::sync::Once;

use futago_laravel::legacy_auth::{LOGIN_KEY, RECALLER_COOKIE};
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php::{self, Key, Value};
use laravel::db;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::json;

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("php-app-dashboard");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("storage/framework/sessions")).unwrap();
        std::fs::write(
            root.join(".env"),
            "APP_NAME=\"Chirper TDD\"\nAPP_KEY=base64:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=\n",
        )
        .unwrap();
        // SAFETY: every test creates its app through this `Once` first, and only Rust code, which
        // locks the environment, reads it here.
        unsafe {
            std::env::set_var("FUTAGO_LEGACY_ENV", root.join(".env"));
            std::env::set_var("FUTAGO_LEGACY_STORAGE", root.join("storage"));
        }
    });
}

/// `printf 'v1.1.1700000000' | openssl dgst -sha256 -hmac secret`, accepted with a long max age.
const SIGNED_USER_1: &str =
    "v1.1.1700000000.23c666bffe3fc56aa87e33775011c98f64a7c8d838292c02ad9d3c8c39852bd9";
const CSRF: &str = "csrf-token-of-the-php-session";
const LOGGED_IN: &str = "You&#039;re logged in!";

/// Gives each test its own database, whose changes are rolled back.
fn create() -> Application {
    use_test_php_storage();
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_NAME", "Chirper TDD"),
            ("CACHE_STORE", "memory"),
            ("SESSION_DRIVER", "memory"),
            ("FUTAGO_IDENTITY_SECRET", "secret"),
            ("FUTAGO_IDENTITY_MAX_AGE", "4000000000"),
        ])
        .refresh_database()
        .create()
}

fn php_config() -> &'static LegacyConfig {
    legacy_session::config().expect("the test PHP app's .env")
}

/// A PHP session with these extra values: its id and the `Cookie` header naming it.
fn php_session(values: Vec<(Key, Value)>) -> (String, String) {
    let config = php_config();
    let id = laravel::str::random(40);
    let mut data = vec![(Key::from("_token"), Value::from(CSRF))];
    data.extend(values);
    std::fs::write(
        config.sessions().join(&id),
        php::serialize(&Value::Array(data)),
    )
    .unwrap();
    let cookie = format!(
        "{}={}",
        config.session_cookie,
        config.encrypt_cookie(&config.session_cookie, &id)
    );
    (id, cookie)
}

fn signed_in(user_id: i64) -> (Key, Value) {
    (Key::from(LOGIN_KEY), Value::Int(user_id))
}

fn read_php_session(id: &str) -> Value {
    php::unserialize(&std::fs::read(php_config().sessions().join(id)).unwrap()).unwrap()
}

fn intended(id: &str) -> Option<String> {
    let session = read_php_session(id);
    let url = session.get("url")?.get("intended")?.as_str()?;
    Some(url.to_owned())
}

/// The id of the PHP session the response leaves the browser on.
fn php_session_id(response: &TestResponse) -> Option<String> {
    let name = &php_config().session_cookie;
    response
        .headers()
        .get_all("set-cookie")
        .iter()
        .find_map(|line| {
            let (cookie, _) = line.to_str().ok()?.split_once(';')?;
            let payload = cookie.strip_prefix(name.as_str())?.strip_prefix('=')?;
            let payload = payload
                .replace("%2B", "+")
                .replace("%2F", "/")
                .replace("%3D", "=");
            php_config().decrypt_cookie(name, &payload)
        })
}

/// The PHP migration's `users` table, with user 1, verified, and user 2, not: this app has no
/// migrations, so a refreshed database is empty. The test's transaction is rolled back with it.
async fn create_users() {
    db::default_connection()
        .unwrap()
        .schema()
        .create("users", |table| {
            table.id();
            table.string("name");
            table.string("email").unique();
            table.timestamp("email_verified_at").nullable();
            table.string("password");
            table.string("remember_token").nullable();
            table.timestamp("created_at").use_current();
        })
        .await
        .unwrap();
    db::query!(
        "INSERT INTO users (id, name, email, email_verified_at, password, remember_token) VALUES
            (1, 'Signed <b>', 'one@example.com', now(), 'x', 'remember-token'),
            (2, 'Unverified', 'two@example.com', NULL, 'x', NULL)"
    )
    .insert()
    .await
    .unwrap();
}

#[laravel::test(app = create)]
async fn the_dashboard_is_shown_to_a_verified_user(app: Application) {
    create_users().await;

    let response = app
        .get("/dashboard")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await;

    response
        .assert_ok()
        .assert_see("<title>Chirper TDD</title>")
        .assert_see("<div>Signed &lt;b&gt;</div>")
        .assert_see("one@example.com")
        .assert_see_in_order(&[
            r#"<header class="bg-white shadow">"#,
            r#"<h2 class="font-semibold text-xl text-gray-800 leading-tight">"#,
            "Dashboard",
            "</h2>",
            "<main>",
            LOGGED_IN,
            "</main>",
        ]);
    assert_eq!(php_session_id(&response), None);
}

#[laravel::test(app = create)]
async fn the_dashboard_links_are_the_active_ones(app: Application) {
    create_users().await;

    let html = app
        .get("/dashboard")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await
        .text();

    let active: Vec<_> = html
        .split("<a ")
        .filter(|link| link.contains("border-indigo-400"))
        .collect();
    assert_eq!(active.len(), 2);
    for link in active {
        assert!(
            link.contains(r#"href="http://localhost/dashboard""#),
            "{link}"
        );
    }
}

#[laravel::test(app = create)]
async fn the_logout_forms_hold_the_csrf_token_of_the_php_session(app: Application) {
    create_users().await;
    let (id, cookie) = php_session(vec![signed_in(1)]);

    let response = app.get("/dashboard").header("cookie", &cookie).await;

    response
        .assert_ok()
        .assert_see(&format!(r#"<meta name="csrf-token" content="{CSRF}">"#));
    let field = format!(r#"name="_token" value="{CSRF}""#);
    assert_eq!(response.text().matches(&field).count(), 2);
    assert_eq!(php_session_id(&response).as_ref(), Some(&id));
    let session = read_php_session(&id);
    assert_eq!(session.get("_token").and_then(Value::as_str), Some(CSRF));
}

#[laravel::test(app = create)]
async fn the_signed_identity_wins_over_the_user_of_the_session(app: Application) {
    create_users().await;
    let (_, cookie) = php_session(vec![signed_in(2)]);

    app.get("/dashboard")
        .header("cookie", &cookie)
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await
        .assert_ok()
        .assert_see("one@example.com")
        .assert_dont_see("two@example.com");
}

#[laravel::test(app = create)]
async fn a_remembered_user_is_signed_into_a_php_session(app: Application) {
    create_users().await;
    let recaller = php_config().encrypt_cookie(RECALLER_COOKIE, "1|remember-token|x");

    let response = app
        .get("/dashboard")
        .header("cookie", format!("{RECALLER_COOKIE}={recaller}"))
        .await;

    response.assert_ok();
    let session = read_php_session(&php_session_id(&response).unwrap());
    assert_eq!(session.get(LOGIN_KEY), Some(&Value::Int(1)));
    let token = session.get("_token").and_then(Value::as_str).unwrap();
    response.assert_see(&format!(r#"name="_token" value="{token}""#));
}

#[laravel::test(app = create)]
async fn an_unverified_user_is_sent_to_the_verification_notice(app: Application) {
    create_users().await;
    let (id, cookie) = php_session(vec![signed_in(2)]);

    let response = app
        .get("/dashboard?from=mail")
        .header("cookie", &cookie)
        .await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost/verify-email");
    assert_eq!(php_session_id(&response).as_ref(), Some(&id));
    assert_eq!(
        intended(&id).as_deref(),
        Some("http://localhost/dashboard?from=mail")
    );

    app.get("/dashboard")
        .header("cookie", &cookie)
        .header("accept", "application/json")
        .await
        .assert_status(403)
        .assert_exact_json(json!({ "message": "Your email address is not verified." }));
}

#[laravel::test(app = create)]
async fn a_guest_is_sent_to_the_login_screen_and_back(app: Application) {
    let (id, cookie) = php_session(Vec::new());

    app.get("/dashboard?verified=1")
        .header("cookie", &cookie)
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    assert_eq!(
        intended(&id).as_deref(),
        Some("http://localhost/dashboard?verified=1")
    );

    let response = app.get("/dashboard").await;
    response
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    assert_eq!(php_session_id(&response), None);
}

#[laravel::test(app = create)]
async fn an_unsigned_or_forged_identity_is_treated_as_a_guest(app: Application) {
    create_users().await;
    for identity in ["1".to_owned(), SIGNED_USER_1.replacen(".23c6", ".23c7", 1)] {
        app.get("/dashboard")
            .header("X-Futago-Identity", identity)
            .await
            .assert_status(302)
            .assert_header("location", "http://localhost/login");
    }
}

#[laravel::test(app = create)]
async fn a_json_guest_gets_a_401(app: Application) {
    app.get("/dashboard")
        .header("accept", "application/json")
        .await
        .assert_status(401)
        .assert_exact_json(json!({ "message": "Unauthenticated." }));
}
