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
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("php-app-verify-email");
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
const PROMPT: &str = "Thanks for signing up! Before getting started, could you verify your email address by clicking on the link we just emailed to you? If you didn&#039;t receive the email, we will gladly send you another.";
const LINK_SENT: &str =
    "A new verification link has been sent to the email address you provided during registration.";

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

fn read_php_session(id: &str) -> Value {
    php::unserialize(&std::fs::read(php_config().sessions().join(id)).unwrap()).unwrap()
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

fn signed_in() -> (Key, Value) {
    (Key::from(LOGIN_KEY), Value::Int(1))
}

fn intended_url(url: &str) -> (Key, Value) {
    let url = Value::Array(vec![(Key::from("intended"), Value::from(url))]);
    (Key::from("url"), url)
}

fn intended(session: &Value) -> Option<&str> {
    session.get("url")?.get("intended")?.as_str()
}

/// The PHP migration's `users` table, with user 1, whose email is not verified: this app has no
/// migrations, so a refreshed database is empty. The test's transaction is rolled back with it.
async fn create_unverified_user_1() {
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
        "INSERT INTO users (id, name, email, password, remember_token) VALUES (1, 'Signed In', 'one@example.com', 'x', 'remember-token')"
    )
    .insert()
    .await
    .unwrap();
}

async fn create_verified_user_1() {
    create_unverified_user_1().await;
    db::query!("UPDATE users SET email_verified_at = CURRENT_TIMESTAMP WHERE id = 1")
        .update()
        .await
        .unwrap();
}

#[laravel::test(app = create)]
async fn email_verification_screen_can_be_rendered(app: Application) {
    create_unverified_user_1().await;

    let response = app
        .get("/verify-email")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await;

    response
        .assert_ok()
        .assert_see("<title>Chirper TDD</title>")
        .assert_see(PROMPT)
        .assert_see(
            r#"<form method="POST" action="http://localhost/email/verification-notification">"#,
        )
        .assert_see("Resend Verification Email")
        .assert_see(r#"<form method="POST" action="http://localhost/logout">"#)
        .assert_see("Log Out")
        .assert_see(r#"<input type="hidden" name="_token""#)
        .assert_dont_see(LINK_SENT);
    assert_eq!(php_session_id(&response), None);
}

#[laravel::test(app = create)]
async fn both_forms_hold_the_csrf_token_of_the_php_session(app: Application) {
    create_unverified_user_1().await;
    let (id, cookie) = php_session(vec![signed_in(), intended_url("http://localhost/chirps")]);

    for identity in [Some(SIGNED_USER_1), None] {
        let mut request = app.get("/verify-email").header("cookie", &cookie);
        if let Some(identity) = identity {
            request = request.header("X-Futago-Identity", identity);
        }
        let response = request.await;

        let field = format!(r#"name="_token" value="{CSRF}""#);
        response.assert_ok().assert_see_in_order(&[&field, &field]);
        assert_eq!(php_session_id(&response).as_ref(), Some(&id));
        let session = read_php_session(&id);
        assert_eq!(session.get("_token").and_then(Value::as_str), Some(CSRF));
        assert_eq!(intended(&session), Some("http://localhost/chirps"));
    }
}

#[laravel::test(app = create)]
async fn the_status_flashed_by_php_is_shown_once(app: Application) {
    create_unverified_user_1().await;
    let flashed = |status: &str| {
        let old = Value::Array(vec![(Key::Int(0), Value::from("status"))]);
        let flash = vec![
            (Key::from("old"), old),
            (Key::from("new"), Value::Array(Vec::new())),
        ];
        php_session(vec![
            signed_in(),
            (Key::from("status"), Value::from(status)),
            (Key::from("_flash"), Value::Array(flash)),
        ])
    };

    let (_, cookie) = flashed("verification-link-sent");
    app.get("/verify-email")
        .header("cookie", &cookie)
        .await
        .assert_ok()
        .assert_see(LINK_SENT);
    app.get("/verify-email")
        .header("cookie", &cookie)
        .await
        .assert_ok()
        .assert_dont_see(LINK_SENT);

    let (_, cookie) = flashed("profile-updated");
    app.get("/verify-email")
        .header("cookie", &cookie)
        .await
        .assert_ok()
        .assert_dont_see(LINK_SENT)
        .assert_dont_see("profile-updated");
}

#[laravel::test(app = create)]
async fn a_verified_user_is_sent_to_the_dashboard(app: Application) {
    create_verified_user_1().await;

    let response = app
        .get("/verify-email")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost/dashboard");
    assert_eq!(php_session_id(&response), None);
}

#[laravel::test(app = create)]
async fn a_verified_user_goes_to_the_intended_url_once(app: Application) {
    create_verified_user_1().await;
    let target = "http://localhost/chirps?page=2";
    let (id, cookie) = php_session(vec![signed_in(), intended_url(target)]);

    for location in [target, "http://localhost/dashboard"] {
        let response = app.get("/verify-email").header("cookie", &cookie).await;

        response
            .assert_status(302)
            .assert_header("location", location);
        assert_eq!(php_session_id(&response).as_ref(), Some(&id));
        assert_eq!(intended(&read_php_session(&id)), None);
    }
}

#[laravel::test(app = create)]
async fn the_signed_identity_wins_over_the_user_of_the_session(app: Application) {
    create_unverified_user_1().await;
    db::query!(
        "INSERT INTO users (id, name, email, email_verified_at, password) VALUES (2, 'Other', 'two@example.com', CURRENT_TIMESTAMP, 'x')"
    )
    .insert()
    .await
    .unwrap();
    let (_, cookie) = php_session(vec![(Key::from(LOGIN_KEY), Value::Int(2))]);

    app.get("/verify-email")
        .header("cookie", &cookie)
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/dashboard");
    app.get("/verify-email")
        .header("cookie", &cookie)
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await
        .assert_ok()
        .assert_see(PROMPT);
}

#[laravel::test(app = create)]
async fn a_remembered_user_is_signed_into_a_php_session(app: Application) {
    create_unverified_user_1().await;
    let recaller = |token: &str| {
        let value = php_config().encrypt_cookie(RECALLER_COOKIE, &format!("1|{token}|x"));
        format!("{RECALLER_COOKIE}={value}")
    };

    let response = app
        .get("/verify-email")
        .header("cookie", recaller("remember-token"))
        .await;

    response.assert_ok();
    let session = read_php_session(&php_session_id(&response).unwrap());
    assert_eq!(session.get(LOGIN_KEY), Some(&Value::Int(1)));
    let token = session.get("_token").and_then(Value::as_str).unwrap();
    response.assert_see(&format!(r#"name="_token" value="{token}""#));

    app.get("/verify-email")
        .header("cookie", recaller("stale-token"))
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
}

#[laravel::test(app = create)]
async fn a_guest_is_sent_to_the_login_screen_and_back(app: Application) {
    let (id, cookie) = php_session(vec![intended_url("http://localhost/profile")]);

    let response = app
        .get("/verify-email?from=mail")
        .header("cookie", &cookie)
        .header("referer", "http://localhost/chirps")
        .await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    assert_eq!(php_session_id(&response).as_ref(), Some(&id));
    assert_eq!(
        intended(&read_php_session(&id)),
        Some("http://localhost/verify-email?from=mail")
    );
}

#[laravel::test(app = create)]
async fn a_guest_without_a_php_session_is_not_given_one(app: Application) {
    let response = app.get("/verify-email").await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    assert_eq!(php_session_id(&response), None);
}

#[laravel::test(app = create)]
async fn an_unsigned_or_forged_identity_is_treated_as_a_guest(app: Application) {
    create_unverified_user_1().await;
    for identity in ["1".to_owned(), SIGNED_USER_1.replacen(".23c6", ".23c7", 1)] {
        app.get("/verify-email")
            .header("X-Futago-Identity", identity)
            .await
            .assert_status(302)
            .assert_header("location", "http://localhost/login");
    }
}

#[laravel::test(app = create)]
async fn a_json_guest_gets_a_401(app: Application) {
    app.get("/verify-email")
        .header("accept", "application/json")
        .await
        .assert_status(401)
        .assert_exact_json(json!({ "message": "Unauthenticated." }));
}
