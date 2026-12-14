use std::path::PathBuf;
use std::sync::Once;

use futago_laravel::legacy_auth::{LOGIN_KEY, RECALLER_COOKIE};
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php::{self, Key, Value};
use futago_laravel::reset_password::ResetPassword;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use laravel::{db, mail};
use serde_json::json;

/// `printf 'v1.1.1700000000' | openssl dgst -sha256 -hmac secret`, accepted with a long max age.
const SIGNED_USER_1: &str =
    "v1.1.1700000000.23c666bffe3fc56aa87e33775011c98f64a7c8d838292c02ad9d3c8c39852bd9";

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("php-app-password-reset-link");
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

fn configure() -> ApplicationBuilder {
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

fn create() -> Application {
    configure().create()
}

/// Gives each test its own database, whose changes are rolled back.
fn create_with_database() -> Application {
    configure().refresh_database().create()
}

#[laravel::test(app = create)]
async fn reset_password_link_screen_can_be_rendered(app: Application) {
    app.get("/forgot-password")
        .await
        .assert_ok()
        .assert_see("<title>Chirper TDD</title>")
        .assert_see(
            "Forgot your password? No problem. Just let us know your email address and we will \
             email you a password reset link that will allow you to choose a new one.",
        )
        .assert_see(r#"<form method="POST" action="http://localhost/forgot-password">"#)
        .assert_see(r#"<input type="hidden" name="_token""#)
        .assert_see(r#"name="email""#)
        .assert_see("Email Password Reset Link")
        .assert_dont_see("autocomplete=\"username\"")
        .assert_dont_see("text-green-600")
        .assert_dont_see("text-red-600");
}

#[laravel::test(app = create)]
async fn the_screen_shows_the_flashed_status_errors_and_old_email(app: Application) {
    app.get("/forgot-password")
        .with_session(json!({
            "status": "We have emailed your password reset link.",
            "_old_input": { "email": "taylor@example.com" },
            "errors": { "default": { "email": ["Please wait before retrying."] } },
        }))
        .await
        .assert_ok()
        .assert_see(r#"<div class="font-medium text-sm text-green-600 mb-4">"#)
        .assert_see("We have emailed your password reset link.")
        .assert_see(r#"value="taylor@example.com""#)
        .assert_see(r#"<ul class="text-sm text-red-600 space-y-1 mt-2">"#)
        .assert_see("<li>Please wait before retrying.</li>");
}

#[laravel::test(app = create)]
async fn a_signed_in_user_is_redirected_to_the_dashboard(app: Application) {
    app.get("/forgot-password")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/dashboard");
}

#[laravel::test(app = create)]
async fn an_unsigned_or_forged_identity_is_treated_as_a_guest(app: Application) {
    for identity in ["1".to_owned(), SIGNED_USER_1.replacen("v1.1.", "v1.2.", 1)] {
        app.get("/forgot-password")
            .header("X-Futago-Identity", identity)
            .await
            .assert_ok()
            .assert_see("Email Password Reset Link");
    }
}

const CSRF: &str = "csrf-token-of-the-php-session";
const EMAIL: &str = "test@example.com";
const FORM_URL: &str = "http://localhost/forgot-password";
const SENT: &str = "We have emailed your password reset link.";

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

/// The first message flashed for `email` in a PHP session's `ViewErrorBag`.
fn flashed_email_error(session: &Value) -> Option<String> {
    let Some(Value::Object(_, view_bag)) = session.get("errors") else {
        return None;
    };
    let Some(Value::Object(_, bag)) = view_bag[0].1.get("default") else {
        return None;
    };
    let messages = bag[0].1.get("email")?.as_array()?;
    messages[0].1.as_str().map(str::to_owned)
}

fn old_email(session: &Value) -> Option<&str> {
    session.get("_old_input")?.get("email")?.as_str()
}

/// The PHP migration's tables: this app has no migrations, so a refreshed database is empty. The
/// test's transaction is rolled back with them.
async fn create_tables() {
    let connection = db::default_connection().unwrap();
    connection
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
    connection
        .schema()
        .create("password_reset_tokens", |table| {
            table.string("email").primary();
            table.string("token");
            table.timestamp("created_at").nullable();
        })
        .await
        .unwrap();
    db::query!(
        "INSERT INTO users (id, name, email, password, remember_token) VALUES (1, 'Test User', {EMAIL}, 'x', 'remember-token')"
    )
    .insert()
    .await
    .unwrap();
}

/// The hashed tokens stored for [`EMAIL`].
async fn stored_token() -> Option<String> {
    db::query!("SELECT token FROM password_reset_tokens WHERE email = {EMAIL}")
        .scalar::<String>()
        .await
        .unwrap()
}

#[laravel::test(app = create_with_database)]
async fn reset_password_link_can_be_requested(app: Application) {
    create_tables().await;
    let (id, cookie) = php_session(vec![(Key::from("kept"), Value::from("value"))]);
    let mails = mail::fake();

    app.post("/forgot-password")
        .header("cookie", &cookie)
        .header("referer", FORM_URL)
        .form([("_token", CSRF), ("email", EMAIL)])
        .await
        .assert_status(302)
        .assert_header("location", FORM_URL);

    let session = read_php_session(&id);
    assert_eq!(session.get("status").and_then(Value::as_str), Some(SENT));
    assert_eq!(session.get("kept").and_then(Value::as_str), Some("value"));
    assert_eq!(session.get("errors"), None);
    assert_eq!(session.get("_old_input"), None);

    mails.assert_sent_times::<ResetPassword>(1);
    let sent = mails.sent::<ResetPassword>();
    assert!(sent[0].has_to(EMAIL));
    assert_eq!(sent[0].subject(), "Reset Password Notification");
    let link = &sent[0].mailable().url;
    let token = link
        .strip_prefix("http://localhost/reset-password/")
        .and_then(|rest| rest.strip_suffix("?email=test%40example.com"))
        .expect("PHP's password.reset URL");
    let hash = stored_token().await.expect("a token row");
    assert!(laravel::hash::check(token, &hash).await);
}

#[laravel::test(app = create_with_database)]
async fn a_second_request_is_throttled_for_a_minute(app: Application) {
    create_tables().await;
    let mails = mail::fake();
    let (id, cookie) = php_session(Vec::new());
    let post = || {
        app.post("/forgot-password")
            .header("cookie", &cookie)
            .header("referer", FORM_URL)
            .form([("_token", CSRF), ("email", EMAIL)])
    };

    post().await.assert_status(302);
    let first = stored_token().await;
    post()
        .await
        .assert_status(302)
        .assert_header("location", FORM_URL);

    let session = read_php_session(&id);
    assert_eq!(
        flashed_email_error(&session).as_deref(),
        Some("Please wait before retrying.")
    );
    assert_eq!(old_email(&session), Some(EMAIL));
    assert_eq!(session.get("status"), None);
    assert_eq!(stored_token().await, first);
    mails.assert_sent_times::<ResetPassword>(1);

    db::query!("UPDATE password_reset_tokens SET created_at = created_at - INTERVAL '61 seconds'")
        .update()
        .await
        .unwrap();
    post().await.assert_status(302);

    let session = read_php_session(&id);
    assert_eq!(session.get("status").and_then(Value::as_str), Some(SENT));
    assert_eq!(session.get("errors"), None);
    assert_ne!(stored_token().await, first);
    mails.assert_sent_times::<ResetPassword>(2);
}

#[laravel::test(app = create_with_database)]
async fn invalid_and_unknown_emails_are_flashed_to_the_php_session(app: Application) {
    create_tables().await;
    let mails = mail::fake();
    for (email, message) in [
        ("", "The email field is required."),
        (
            "not-an-email",
            "The email field must be a valid email address.",
        ),
        (
            "nobody@example.com",
            "We can't find a user with that email address.",
        ),
    ] {
        let (id, cookie) = php_session(Vec::new());
        app.post("/forgot-password")
            .header("cookie", &cookie)
            .header("referer", FORM_URL)
            .form([("_token", CSRF), ("email", email)])
            .await
            .assert_status(302)
            .assert_header("location", FORM_URL);

        let session = read_php_session(&id);
        assert_eq!(flashed_email_error(&session).as_deref(), Some(message));
        assert_eq!(session.get("status"), None);
        if !email.is_empty() {
            assert_eq!(old_email(&session), Some(email));
        }
    }
    mails.assert_nothing_sent();
}

#[laravel::test(app = create_with_database)]
async fn a_json_client_gets_a_422_for_invalid_input_but_a_redirect_for_an_unknown_email(
    app: Application,
) {
    create_tables().await;
    let (id, cookie) = php_session(Vec::new());
    let post = |email: &str| {
        app.post("/forgot-password")
            .header("cookie", &cookie)
            .header("x-csrf-token", CSRF)
            .header("accept", "application/json")
            .json(json!({ "email": email }))
    };

    post("not-an-email")
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The email field must be a valid email address.",
            "errors": { "email": ["The email field must be a valid email address."] },
        }));
    post("nobody@example.com").await.assert_status(302);
    assert_eq!(
        flashed_email_error(&read_php_session(&id)).as_deref(),
        Some("We can't find a user with that email address.")
    );
}

#[laravel::test(app = create_with_database)]
async fn a_wrong_csrf_token_is_rejected(app: Application) {
    create_tables().await;
    let mails = mail::fake();
    let (_, cookie) = php_session(Vec::new());
    app.post("/forgot-password")
        .header("cookie", &cookie)
        .form([("_token", "wrong"), ("email", EMAIL)])
        .await
        .assert_status(419);
    app.post("/forgot-password")
        .header("sec-fetch-site", "cross-site")
        .form([("email", EMAIL)])
        .await
        .assert_status(419);
    assert_eq!(stored_token().await, None);
    mails.assert_nothing_sent();
}

#[laravel::test(app = create_with_database)]
async fn a_guest_without_a_php_session_gets_the_flash_in_the_rust_session(app: Application) {
    create_tables().await;
    let mails = mail::fake();
    let post = |email: &str| {
        app.post("/forgot-password")
            .header("referer", FORM_URL)
            .form([("email", email)])
    };

    for (email, message) in [
        (
            "not-an-email",
            "The email field must be a valid email address.",
        ),
        (
            "nobody@example.com",
            "We can't find a user with that email address.",
        ),
    ] {
        post(email)
            .await
            .assert_status(302)
            .assert_header("location", FORM_URL)
            .assert_session_has("errors.default.email", [message])
            .assert_session_has_input("email", email);
    }
    post(EMAIL)
        .await
        .assert_status(302)
        .assert_header("location", FORM_URL)
        .assert_session_has("status", SENT);
    mails.assert_sent_times::<ResetPassword>(1);
}

#[laravel::test(app = create_with_database)]
async fn a_signed_in_user_posting_the_form_is_redirected_without_a_mail(app: Application) {
    create_tables().await;
    let mails = mail::fake();
    let recaller = php_config().encrypt_cookie(RECALLER_COOKIE, "1|remember-token|x");
    let (_, guest) = php_session(Vec::new());
    let (_, signed_in) = php_session(vec![(Key::from(LOGIN_KEY), Value::Int(1))]);

    for (cookie, identity) in [
        (guest.clone(), Some(SIGNED_USER_1)),
        (signed_in, None),
        (format!("{guest}; {RECALLER_COOKIE}={recaller}"), None),
    ] {
        let mut request = app.post("/forgot-password").header("cookie", &cookie);
        if let Some(identity) = identity {
            request = request.header("X-Futago-Identity", identity);
        }
        request
            .form([("_token", CSRF), ("email", EMAIL)])
            .await
            .assert_status(302)
            .assert_header("location", "http://localhost/dashboard");
    }
    mails.assert_nothing_sent();
}

#[laravel::test(app = create_with_database)]
async fn a_forged_identity_requests_a_link_as_a_guest(app: Application) {
    create_tables().await;
    let mails = mail::fake();
    let (_, cookie) = php_session(Vec::new());

    app.post("/forgot-password")
        .header("cookie", &cookie)
        .header(
            "X-Futago-Identity",
            SIGNED_USER_1.replacen("v1.1.", "v1.2.", 1),
        )
        .form([("_token", CSRF), ("email", EMAIL)])
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost");

    mails.assert_sent_times::<ResetPassword>(1);
}
