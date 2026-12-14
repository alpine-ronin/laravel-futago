use std::path::PathBuf;
use std::sync::Once;

use futago_laravel::legacy_auth::{LOGIN_KEY, RECALLER_COOKIE};
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php::{self, Key, Value};
use laravel::db;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::json;

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("php-app");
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

fn create() -> Application {
    use_test_php_storage();
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_NAME", "Chirper TDD"),
            ("CACHE_STORE", "memory"),
            ("SESSION_DRIVER", "memory"),
        ])
        .create()
}

/// `printf 'v1.1.1700000000' | openssl dgst -sha256 -hmac secret`, accepted with a long max age.
const SIGNED_USER_1: &str =
    "v1.1.1700000000.23c666bffe3fc56aa87e33775011c98f64a7c8d838292c02ad9d3c8c39852bd9";

fn create_with_identity_secret() -> Application {
    configure_with_identity_secret().create()
}

/// Gives each test its own database, whose changes are rolled back.
fn create_with_database() -> Application {
    configure_with_identity_secret().refresh_database().create()
}

fn configure_with_identity_secret() -> ApplicationBuilder {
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
}

#[laravel::test(app = create_with_identity_secret)]
async fn a_signed_in_user_is_redirected_to_the_dashboard(app: Application) {
    app.get("/login")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/dashboard");
}

#[laravel::test(app = create_with_identity_secret)]
async fn an_unsigned_or_forged_identity_is_treated_as_a_guest(app: Application) {
    app.get("/login")
        .header("X-Futago-Identity", "1")
        .await
        .assert_ok()
        .assert_see("Log in");
    app.get("/login")
        .header(
            "X-Futago-Identity",
            SIGNED_USER_1.replacen("v1.1.", "v1.2.", 1),
        )
        .await
        .assert_ok()
        .assert_see("Log in");
}

#[laravel::test(app = create)]
async fn login_screen_can_be_rendered(app: Application) {
    app.get("/login")
        .await
        .assert_ok()
        .assert_see("<title>Chirper TDD</title>")
        .assert_see(r#"<form method="POST" action="http://localhost/login">"#)
        .assert_see(r#"<input type="hidden" name="_token""#)
        .assert_see(r#"name="email""#)
        .assert_see(r#"autocomplete="current-password""#)
        .assert_see(r#"name="remember""#)
        .assert_see(r#"href="http://localhost/forgot-password""#)
        .assert_see("Forgot your password?")
        .assert_see("Log in")
        .assert_dont_see("text-green-600")
        .assert_dont_see("text-red-600");
}

#[laravel::test(app = create)]
async fn login_screen_shows_the_flashed_status_errors_and_old_email(app: Application) {
    app.get("/login")
        .with_session(json!({
            "status": "Your password has been reset.",
            "_old_input": { "email": "taylor@example.com" },
            "errors": { "default": { "email": ["These credentials do not match our records."] } },
        }))
        .await
        .assert_ok()
        .assert_see(r#"<div class="font-medium text-sm text-green-600 mb-4">"#)
        .assert_see("Your password has been reset.")
        .assert_see(r#"value="taylor@example.com""#)
        .assert_see(r#"<ul class="text-sm text-red-600 space-y-1 mt-2">"#)
        .assert_see("<li>These credentials do not match our records.</li>");
}

const CSRF: &str = "csrf-token-of-the-php-session";
const PASSWORD: &str = "secret-password";
const FAILED: &str = "These credentials do not match our records.";

fn php_config() -> &'static LegacyConfig {
    legacy_session::config().expect("the test PHP app's .env")
}

/// A guest's PHP session with these extra values: its id and the `Cookie` header naming it.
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

/// A cookie of the response, decrypted with the PHP app's key.
fn php_cookie(response: &TestResponse, name: &str) -> Option<String> {
    response
        .headers()
        .get_all("set-cookie")
        .iter()
        .find_map(|line| {
            let (cookie, _) = line.to_str().ok()?.split_once(';')?;
            let payload = cookie.strip_prefix(name)?.strip_prefix('=')?;
            let payload = payload
                .replace("%2B", "+")
                .replace("%2F", "/")
                .replace("%3D", "=");
            php_config().decrypt_cookie(name, &payload)
        })
}

/// The id of the PHP session the response leaves the browser on.
fn php_session_id(response: &TestResponse) -> String {
    php_cookie(response, &php_config().session_cookie).expect("a PHP session cookie")
}

/// The first `email` message of the `ViewErrorBag` flashed in a PHP session.
fn flashed_email_error(session: &Value) -> Option<&str> {
    let Value::Object(_, view_bag) = session.get("errors")? else {
        return None;
    };
    let Value::Object(_, bag) = view_bag.first()?.1.get("default")? else {
        return None;
    };
    bag.first()?.1.get("email")?.as_array()?.first()?.1.as_str()
}

/// The PHP migration's `users` table: this app has no migrations, so a refreshed database is empty.
/// The test's transaction is rolled back with it.
async fn create_users_table() {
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
}

async fn create_user() -> (i64, String) {
    create_users_table().await;
    let email = format!("{}@example.com", laravel::str::random(20).to_lowercase());
    let password = laravel::hash::make(PASSWORD).await.unwrap();
    let password = password.as_str();
    let id = db::query!(
        "INSERT INTO users (name, email, password) VALUES ('Login Test', {email}, {password}) RETURNING id"
    )
    .insert_returning_id()
    .await
    .unwrap()
    .unwrap();
    (id, email)
}

#[laravel::test(app = create_with_database)]
async fn users_can_authenticate_using_the_login_screen(app: Application) {
    let (user_id, email) = create_user().await;
    let (old_id, cookie) = php_session(vec![(Key::from("kept"), Value::from("value"))]);

    let response = app
        .post("/login")
        .header("cookie", &cookie)
        .form([
            ("_token", CSRF),
            ("email", email.as_str()),
            ("password", PASSWORD),
        ])
        .await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost/dashboard");
    let id = php_session_id(&response);
    assert_ne!(id, old_id);
    assert!(!php_config().sessions().join(&old_id).exists());
    let session = read_php_session(&id);
    assert_eq!(session.get(LOGIN_KEY), Some(&Value::Int(user_id)));
    assert_eq!(session.get("kept").and_then(Value::as_str), Some("value"));
    assert_ne!(session.get("_token").and_then(Value::as_str), Some(CSRF));
    assert_eq!(php_cookie(&response, RECALLER_COOKIE), None);
}

#[laravel::test(app = create_with_database)]
async fn remember_me_stores_a_token_and_sends_the_recaller_cookie(app: Application) {
    let (user_id, email) = create_user().await;
    let (_, cookie) = php_session(Vec::new());

    let response = app
        .post("/login")
        .header("cookie", &cookie)
        .form([
            ("_token", CSRF),
            ("email", email.as_str()),
            ("password", PASSWORD),
            ("remember", "on"),
        ])
        .await;
    let row = db::query!("SELECT remember_token, password FROM users WHERE id = {user_id}")
        .select_one()
        .await
        .unwrap()
        .unwrap();

    response.assert_status(302);
    let token: String = row.try_get("remember_token").unwrap();
    let hash: String = row.try_get("password").unwrap();
    assert_eq!(token.len(), 60);
    assert_eq!(
        php_cookie(&response, RECALLER_COOKIE),
        Some(format!("{user_id}|{token}|{hash}"))
    );
}

#[laravel::test(app = create_with_database)]
async fn a_password_hashed_by_php_is_accepted(app: Application) {
    let (user_id, email) = create_user().await;
    // Laravel PHP's published factory hash of `password`.
    let hash = "$2y$10$92IXUNpkjO0rOQ5byMi.Ye4oKoEa3Ro9llC/.og/at2.uheWG/igi";
    db::query!("UPDATE users SET password = {hash} WHERE id = {user_id}")
        .update()
        .await
        .unwrap();
    let (_, cookie) = php_session(Vec::new());

    app.post("/login")
        .header("cookie", &cookie)
        .form([
            ("_token", CSRF),
            ("email", email.as_str()),
            ("password", "password"),
        ])
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/dashboard");
}

#[laravel::test(app = create_with_database)]
async fn login_redirects_to_the_intended_url(app: Application) {
    let (_, email) = create_user().await;
    let intended = Value::Array(vec![(
        Key::from("intended"),
        Value::from("http://localhost/chirps?page=2"),
    )]);
    let (_, cookie) = php_session(vec![(Key::from("url"), intended)]);

    let response = app
        .post("/login")
        .header("cookie", &cookie)
        .form([
            ("_token", CSRF),
            ("email", email.as_str()),
            ("password", PASSWORD),
        ])
        .await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost/chirps?page=2");
}

#[laravel::test(app = create_with_database)]
async fn users_can_not_authenticate_with_invalid_password(app: Application) {
    let (_, email) = create_user().await;
    let (old_id, cookie) = php_session(Vec::new());

    let response = app
        .post("/login")
        .header("cookie", &cookie)
        .header("referer", "http://localhost/login")
        .form([
            ("_token", CSRF),
            ("email", email.as_str()),
            ("password", "wrong-password"),
            ("remember", "on"),
        ])
        .await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    assert_eq!(php_session_id(&response), old_id);
    let session = read_php_session(&old_id);
    assert_eq!(flashed_email_error(&session), Some(FAILED));
    assert_eq!(session.get(LOGIN_KEY), None);
    let old_input = session.get("_old_input").unwrap();
    assert_eq!(
        old_input.get("email").and_then(Value::as_str),
        Some(email.as_str())
    );
    assert_eq!(
        old_input.get("remember").and_then(Value::as_str),
        Some("on")
    );
    assert_eq!(old_input.get("password"), None);
}

#[laravel::test(app = create_with_database)]
async fn the_sixth_failed_attempt_is_locked_out(app: Application) {
    create_users_table().await;
    let email = format!("{}@example.com", laravel::str::random(20));
    let mut errors = Vec::new();
    for _ in 0..6 {
        let (id, cookie) = php_session(Vec::new());
        app.post("/login")
            .header("cookie", &cookie)
            .form([
                ("_token", CSRF),
                ("email", email.as_str()),
                ("password", "wrong"),
            ])
            .await
            .assert_status(302);
        errors.push(
            flashed_email_error(&read_php_session(&id))
                .unwrap()
                .to_owned(),
        );
    }

    assert!(errors[..5].iter().all(|error| error == FAILED));
    assert!(errors[5].starts_with("Too many login attempts. Please try again in "));
    assert!(errors[5].ends_with(" seconds."));
}

#[laravel::test(app = create)]
async fn invalid_input_is_flashed_to_the_php_session(app: Application) {
    for (field, value, message) in [
        ("email", "", "The email field is required."),
        (
            "email",
            "not-an-email",
            "The email field must be a valid email address.",
        ),
        (
            "email[]",
            "a@example.com",
            "The email field must be a string.",
        ),
    ] {
        let (id, cookie) = php_session(Vec::new());
        app.post("/login")
            .header("cookie", &cookie)
            .form([("_token", CSRF), (field, value), ("password", PASSWORD)])
            .await
            .assert_status(302)
            .assert_header("location", "http://localhost");
        assert_eq!(
            flashed_email_error(&read_php_session(&id)),
            Some(message),
            "{field}={value}"
        );
    }
}

#[laravel::test(app = create)]
async fn a_json_client_gets_the_errors_as_a_422(app: Application) {
    let (_, cookie) = php_session(Vec::new());
    app.post("/login")
        .header("cookie", &cookie)
        .header("x-csrf-token", CSRF)
        .json(json!({ "password": PASSWORD }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The email field is required.",
            "errors": { "email": ["The email field is required."] },
        }));
}

#[laravel::test(app = create)]
async fn a_wrong_csrf_token_is_rejected(app: Application) {
    let (_, cookie) = php_session(Vec::new());
    app.post("/login")
        .header("cookie", &cookie)
        .form([
            ("_token", "wrong"),
            ("email", "a@example.com"),
            ("password", PASSWORD),
        ])
        .await
        .assert_status(419);
    app.post("/login")
        .header("sec-fetch-site", "cross-site")
        .form([("email", "a@example.com"), ("password", PASSWORD)])
        .await
        .assert_status(419);
}

#[laravel::test(app = create_with_database)]
async fn a_guest_without_a_php_session_gets_one_by_logging_in(app: Application) {
    let (user_id, email) = create_user().await;

    let failed = app
        .post("/login")
        .header("referer", "http://localhost/login")
        .form([("email", email.as_str()), ("password", "wrong-password")])
        .await;
    let response = app
        .post("/login")
        .form([("email", email.as_str()), ("password", PASSWORD)])
        .await;

    failed
        .assert_status(302)
        .assert_header("location", "http://localhost/login")
        .assert_session_has("errors.default.email", [FAILED])
        .assert_session_has_input("email", &email)
        .assert_session_missing_input("password");
    response
        .assert_status(302)
        .assert_header("location", "http://localhost/dashboard");
    let session = read_php_session(&php_session_id(&response));
    assert_eq!(session.get(LOGIN_KEY), Some(&Value::Int(user_id)));
}

#[laravel::test(app = create_with_database)]
async fn a_signed_in_user_posting_the_form_is_redirected_to_the_dashboard(app: Application) {
    create_users_table().await;
    db::query!(
        "INSERT INTO users (id, name, email, password) VALUES (1, 'Signed In', 'one@example.com', 'x')"
    )
    .insert()
    .await
    .unwrap();

    let (id, cookie) = php_session(Vec::new());
    app.post("/login")
        .header("cookie", &cookie)
        .header("X-Futago-Identity", SIGNED_USER_1)
        .form([("_token", CSRF)])
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/dashboard");
    assert_eq!(read_php_session(&id).get("errors"), None);

    let (id, cookie) = php_session(Vec::new());
    app.post("/login")
        .header("cookie", &cookie)
        .header(
            "X-Futago-Identity",
            SIGNED_USER_1.replacen("v1.1.", "v1.2.", 1),
        )
        .form([("_token", CSRF)])
        .await
        .assert_status(302);
    assert_eq!(
        flashed_email_error(&read_php_session(&id)),
        Some("The email field is required.")
    );
}

async fn remember_token(user_id: i64) -> Option<String> {
    db::query!("SELECT remember_token FROM users WHERE id = {user_id}")
        .select_one()
        .await
        .unwrap()
        .unwrap()
        .try_get("remember_token")
        .unwrap()
}

async fn set_remember_token(user_id: i64, token: &str) {
    db::query!("UPDATE users SET remember_token = {token} WHERE id = {user_id}")
        .update()
        .await
        .unwrap();
}

/// The session left by a logout: a new id, no user or data, a new CSRF token, the old file deleted.
fn assert_logged_out(response: &TestResponse, old_id: &str) {
    response
        .assert_status(302)
        .assert_header("location", "http://localhost");
    let id = php_session_id(response);
    assert_ne!(id, old_id);
    assert!(!php_config().sessions().join(old_id).exists());
    let session = read_php_session(&id);
    assert_eq!(session.get(LOGIN_KEY), None);
    assert_eq!(session.get("kept"), None);
    let token = session.get("_token").and_then(Value::as_str).unwrap();
    assert_eq!(token.len(), 40);
    assert_eq!(php_cookie(response, "XSRF-TOKEN").as_deref(), Some(token));
}

#[laravel::test(app = create_with_database)]
async fn users_can_logout(app: Application) {
    let (user_id, _) = create_user().await;
    let (old_id, cookie) = php_session(vec![
        (Key::from(LOGIN_KEY), Value::Int(user_id)),
        (Key::from("kept"), Value::from("value")),
    ]);

    let response = app
        .post("/logout")
        .header("cookie", &cookie)
        .form([("_token", CSRF)])
        .await;

    assert_logged_out(&response, &old_id);
    assert_eq!(php_cookie(&response, RECALLER_COOKIE), None);
    assert_eq!(remember_token(user_id).await, None);
}

#[laravel::test(app = create_with_database)]
async fn logout_forgets_a_remembered_user(app: Application) {
    let (user_id, _) = create_user().await;
    set_remember_token(user_id, "old-remember-token").await;
    let (old_id, cookie) = php_session(vec![(Key::from("kept"), Value::from("value"))]);
    let recaller = php_config().encrypt_cookie(
        RECALLER_COOKIE,
        &format!("{user_id}|old-remember-token|hash"),
    );

    let response = app
        .post("/logout")
        .header("cookie", format!("{cookie}; {RECALLER_COOKIE}={recaller}"))
        .header("x-csrf-token", CSRF)
        .await;

    assert_logged_out(&response, &old_id);
    assert_eq!(php_cookie(&response, RECALLER_COOKIE).as_deref(), Some(""));
    let token = remember_token(user_id).await.unwrap();
    assert_eq!(token.len(), 60);
}

#[laravel::test(app = create_with_database)]
async fn logout_accepts_only_a_signed_identity(app: Application) {
    create_users_table().await;
    db::query!(
        "INSERT INTO users (id, name, email, password, remember_token) VALUES (1, 'Signed In', 'one@example.com', 'x', 'old')"
    )
    .insert()
    .await
    .unwrap();

    let (_, cookie) = php_session(Vec::new());
    app.post("/logout")
        .header("cookie", &cookie)
        .header(
            "X-Futago-Identity",
            SIGNED_USER_1.replacen(".23c6", ".23c7", 1),
        )
        .form([("_token", CSRF)])
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    assert_eq!(remember_token(1).await.as_deref(), Some("old"));

    let (old_id, cookie) = php_session(Vec::new());
    let response = app
        .post("/logout")
        .header("cookie", &cookie)
        .header("X-Futago-Identity", SIGNED_USER_1)
        .form([("_token", CSRF)])
        .await;
    assert_logged_out(&response, &old_id);
    assert_ne!(remember_token(1).await.as_deref(), Some("old"));
}

#[laravel::test(app = create)]
async fn a_guest_logging_out_is_sent_to_the_login_screen(app: Application) {
    let previous = Value::Array(vec![(
        Key::from("url"),
        Value::from("http://localhost/chirps"),
    )]);
    for (referer, intended) in [
        (Some("http://localhost/profile"), "http://localhost/profile"),
        (None, "http://localhost/chirps"),
    ] {
        let (id, cookie) = php_session(vec![(Key::from("_previous"), previous.clone())]);
        let mut request = app.post("/logout").header("cookie", &cookie);
        if let Some(referer) = referer {
            request = request.header("referer", referer);
        }
        let response = request.form([("_token", CSRF)]).await;

        response
            .assert_status(302)
            .assert_header("location", "http://localhost/login");
        assert_eq!(php_session_id(&response), id);
        let session = read_php_session(&id);
        let url = session.get("url").unwrap();
        assert_eq!(url.get("intended").and_then(Value::as_str), Some(intended));
        assert_eq!(session.get("_token").and_then(Value::as_str), Some(CSRF));
    }
}

#[laravel::test(app = create)]
async fn a_json_guest_logging_out_gets_a_401(app: Application) {
    let (id, cookie) = php_session(Vec::new());
    app.post("/logout")
        .header("cookie", &cookie)
        .header("x-csrf-token", CSRF)
        .json(json!({}))
        .await
        .assert_status(401)
        .assert_exact_json(json!({ "message": "Unauthenticated." }));
    assert_eq!(read_php_session(&id).get("url"), None);
}

#[laravel::test(app = create_with_database)]
async fn logout_with_a_wrong_csrf_token_keeps_the_user_signed_in(app: Application) {
    let (user_id, _) = create_user().await;
    let (id, cookie) = php_session(vec![(Key::from(LOGIN_KEY), Value::Int(user_id))]);

    app.post("/logout")
        .header("cookie", &cookie)
        .form([("_token", "wrong")])
        .await
        .assert_status(419);
    app.post("/logout")
        .header("sec-fetch-site", "cross-site")
        .await
        .assert_status(419);

    assert_eq!(
        read_php_session(&id).get(LOGIN_KEY),
        Some(&Value::Int(user_id))
    );
}
