use std::path::PathBuf;
use std::sync::Once;

use futago_laravel::legacy_auth::{LOGIN_KEY, RECALLER_COOKIE};
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php::{self, Key, Value};
use laravel::db;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use serde_json::json;

/// `printf 'v1.1.1700000000' | openssl dgst -sha256 -hmac secret`, accepted with a long max age.
const SIGNED_USER_1: &str =
    "v1.1.1700000000.23c666bffe3fc56aa87e33775011c98f64a7c8d838292c02ad9d3c8c39852bd9";

const LINK: &str = "/reset-password/reset-token?email=test%40example.com";

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("php-app-new-password");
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
async fn reset_password_screen_can_be_rendered(app: Application) {
    app.get(LINK)
        .await
        .assert_ok()
        .assert_see("<title>Chirper TDD</title>")
        .assert_see(r#"<form method="POST" action="http://localhost/reset-password">"#)
        .assert_see(r#"<input type="hidden" name="_token""#)
        .assert_see(r#"<input type="hidden" name="token" value="reset-token">"#)
        .assert_see(r#"value="test@example.com""#)
        .assert_see(r#"autofocus="autofocus" autocomplete="username""#)
        .assert_see(r#"name="password" required="required" autocomplete="new-password""#)
        .assert_see(
            r#"name="password_confirmation" required="required" autocomplete="new-password""#,
        )
        .assert_see("Confirm Password")
        .assert_see("Reset Password")
        .assert_dont_see("text-red-600");
}

#[laravel::test(app = create)]
async fn the_email_is_left_out_when_the_link_has_none(app: Application) {
    for query in ["", "?email=", "?email[]=test%40example.com"] {
        app.get(format!("/reset-password/reset-token{query}"))
            .await
            .assert_ok()
            .assert_see(r#"name="email" required="required""#)
            .assert_dont_see("test@example.com");
    }
}

#[laravel::test(app = create)]
async fn the_token_and_email_are_escaped(app: Application) {
    app.get("/reset-password/%22%3E%3Cb%3E?email=%22%3E%3Ci%3E")
        .await
        .assert_ok()
        .assert_see(r#"name="token" value="&quot;&gt;&lt;b&gt;""#)
        .assert_dont_see_html("<b>")
        .assert_dont_see_html("<i>");
}

#[laravel::test(app = create)]
async fn the_screen_shows_the_flashed_errors_and_prefers_the_old_email(app: Application) {
    app.get(LINK)
        .with_session(json!({
            "_old_input": { "email": "taylor@example.com" },
            "errors": { "default": {
                "email": ["This password reset token is invalid."],
                "password": ["The password field confirmation does not match."],
            } },
        }))
        .await
        .assert_ok()
        .assert_see(r#"value="taylor@example.com""#)
        .assert_dont_see("test@example.com")
        .assert_see(r#"<ul class="text-sm text-red-600 space-y-1 mt-2">"#)
        .assert_see("<li>This password reset token is invalid.</li>")
        .assert_see("<li>The password field confirmation does not match.</li>");
}

#[laravel::test(app = create)]
async fn a_signed_in_user_is_redirected_to_the_dashboard(app: Application) {
    app.get(LINK)
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/dashboard");
}

#[laravel::test(app = create)]
async fn an_unsigned_or_forged_identity_is_treated_as_a_guest(app: Application) {
    for identity in ["1".to_owned(), SIGNED_USER_1.replacen("v1.1.", "v1.2.", 1)] {
        app.get(LINK)
            .header("X-Futago-Identity", identity)
            .await
            .assert_ok()
            .assert_see("Reset Password");
    }
}

const CSRF: &str = "csrf-token-of-the-php-session";
const EMAIL: &str = "test@example.com";
const TOKEN: &str = "reset-token";
const NEW_PASSWORD: &str = "new-password";
const FORM_URL: &str = "http://localhost/reset-password/reset-token?email=test%40example.com";
const LOGIN_URL: &str = "http://localhost/login";
const RESET: &str = "Your password has been reset.";
const INVALID_TOKEN: &str = "This password reset token is invalid.";
const INVALID_USER: &str = "We can't find a user with that email address.";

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

/// The messages flashed for `field` in a PHP session's `ViewErrorBag`.
fn flashed_errors(session: &Value, field: &str) -> Vec<String> {
    let Some(Value::Object(_, view_bag)) = session.get("errors") else {
        return Vec::new();
    };
    let Some(Value::Object(_, bag)) = view_bag[0].1.get("default") else {
        return Vec::new();
    };
    let messages = bag[0].1.get(field).and_then(Value::as_array);
    messages
        .into_iter()
        .flatten()
        .filter_map(|(_, message)| message.as_str().map(str::to_owned))
        .collect()
}

fn old_input<'a>(session: &'a Value, field: &str) -> Option<&'a str> {
    session.get("_old_input")?.get(field)?.as_str()
}

/// The valid form, with these fields changed.
fn form<'a>(changes: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    let mut fields = vec![
        ("_token", CSRF),
        ("token", TOKEN),
        ("email", EMAIL),
        ("password", NEW_PASSWORD),
        ("password_confirmation", NEW_PASSWORD),
    ];
    for &(name, value) in changes {
        fields.retain(|&(field, _)| field != name);
        fields.push((name, value));
    }
    fields
}

/// The PHP migration's tables, with two users and a token for [`EMAIL`]: this app has no
/// migrations, so a refreshed database is empty. The test's transaction is rolled back with them.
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
            table.timestamp("created_at").nullable();
            table.timestamp("updated_at").nullable();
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
        "INSERT INTO users (id, name, email, password, remember_token) VALUES (1, 'Test User', {EMAIL}, 'x', 'remember-token'), (2, 'Other', 'other@example.com', 'x', 'other-token')"
    )
    .insert()
    .await
    .unwrap();
    let hash = laravel::hash::make(TOKEN)
        .await
        .unwrap()
        .as_str()
        .to_owned();
    let created_at = laravel::now().timestamp();
    db::query!("INSERT INTO password_reset_tokens (email, token, created_at) VALUES ({EMAIL}, {hash}, {created_at})")
        .insert()
        .await
        .unwrap();
}

/// The password hash and `remember_token` of a user.
async fn credentials(id: i64) -> (String, String) {
    let password = db::query!("SELECT password FROM users WHERE id = {id}")
        .scalar::<String>()
        .await
        .unwrap();
    let remember_token = db::query!("SELECT remember_token FROM users WHERE id = {id}")
        .scalar::<String>()
        .await
        .unwrap();
    (password.unwrap(), remember_token.unwrap())
}

async fn count_tokens() -> i64 {
    db::query!("SELECT COUNT(*) FROM password_reset_tokens")
        .scalar::<i64>()
        .await
        .unwrap()
        .unwrap()
}

/// Neither the user nor the token row was touched.
async fn assert_not_reset() {
    let unchanged = ("x".to_owned(), "remember-token".to_owned());
    assert_eq!(credentials(1).await, unchanged);
    assert_eq!(count_tokens().await, 1);
}

#[laravel::test(app = create_with_database)]
async fn password_can_be_reset_with_a_valid_token_once(app: Application) {
    create_tables().await;
    let (id, cookie) = php_session(vec![(Key::from("kept"), Value::from("value"))]);
    let post = || {
        app.post("/reset-password")
            .header("cookie", &cookie)
            .header("referer", FORM_URL)
            .form(form(&[]))
    };

    post()
        .await
        .assert_status(302)
        .assert_header("location", LOGIN_URL);

    let session = read_php_session(&id);
    assert_eq!(session.get("status").and_then(Value::as_str), Some(RESET));
    assert_eq!(session.get("kept").and_then(Value::as_str), Some("value"));
    assert_eq!(session.get("errors"), None);
    assert_eq!(session.get("_old_input"), None);
    assert_eq!(session.get(LOGIN_KEY), None);
    let (password, remember_token) = credentials(1).await;
    assert!(laravel::hash::check(NEW_PASSWORD, &password).await);
    assert_eq!(remember_token.len(), 60);
    assert_eq!(
        credentials(2).await,
        ("x".to_owned(), "other-token".to_owned())
    );
    assert_eq!(count_tokens().await, 0);

    post()
        .await
        .assert_status(302)
        .assert_header("location", FORM_URL);

    let session = read_php_session(&id);
    assert_eq!(flashed_errors(&session, "email"), [INVALID_TOKEN]);
    assert_eq!(session.get("status"), None);
    assert_eq!(credentials(1).await, (password, remember_token));
}

#[laravel::test(app = create_with_database)]
async fn a_wrong_token_or_unknown_email_is_flashed_with_only_the_email(app: Application) {
    create_tables().await;
    for (field, value, email, message) in [
        ("token", "wrong", EMAIL, INVALID_TOKEN),
        (
            "email",
            "other@example.com",
            "other@example.com",
            INVALID_TOKEN,
        ),
        (
            "email",
            "nobody@example.com",
            "nobody@example.com",
            INVALID_USER,
        ),
    ] {
        let (id, cookie) = php_session(Vec::new());
        app.post("/reset-password")
            .header("cookie", &cookie)
            .header("referer", FORM_URL)
            .form(form(&[(field, value)]))
            .await
            .assert_status(302)
            .assert_header("location", FORM_URL);

        let session = read_php_session(&id);
        assert_eq!(flashed_errors(&session, "email"), [message]);
        assert_eq!(old_input(&session, "email"), Some(email));
        for field in ["_token", "token", "password", "password_confirmation"] {
            assert_eq!(old_input(&session, field), None);
        }
        assert_eq!(session.get("status"), None);
    }
    assert_not_reset().await;
}

#[laravel::test(app = create_with_database)]
async fn a_token_expires_after_an_hour(app: Application) {
    create_tables().await;
    db::query!("UPDATE password_reset_tokens SET created_at = created_at - INTERVAL '61 minutes'")
        .update()
        .await
        .unwrap();
    let (id, cookie) = php_session(Vec::new());

    app.post("/reset-password")
        .header("cookie", &cookie)
        .header("referer", FORM_URL)
        .form(form(&[]))
        .await
        .assert_status(302)
        .assert_header("location", FORM_URL);

    assert_eq!(
        flashed_errors(&read_php_session(&id), "email"),
        [INVALID_TOKEN]
    );
    assert_not_reset().await;
}

/// The changes to the valid form, the field they make invalid and its messages.
type InvalidCase = (
    &'static [(&'static str, &'static str)],
    &'static str,
    &'static [&'static str],
);

#[laravel::test(app = create_with_database)]
async fn invalid_input_is_flashed_without_the_passwords(app: Application) {
    create_tables().await;
    let cases: [InvalidCase; 6] = [
        (&[("token", "")], "token", &["The token field is required."]),
        (&[("email", "")], "email", &["The email field is required."]),
        (
            &[("email", "not-an-email")],
            "email",
            &["The email field must be a valid email address."],
        ),
        (
            &[("password", ""), ("password_confirmation", "")],
            "password",
            &["The password field is required."],
        ),
        (
            &[("password_confirmation", "other-password")],
            "password",
            &["The password field confirmation does not match."],
        ),
        (
            &[("password", "short")],
            "password",
            &[
                "The password field confirmation does not match.",
                "The password field must be at least 8 characters.",
            ],
        ),
    ];
    for (changes, field, messages) in cases {
        let (id, cookie) = php_session(Vec::new());
        app.post("/reset-password")
            .header("cookie", &cookie)
            .header("referer", FORM_URL)
            .form(form(changes))
            .await
            .assert_status(302)
            .assert_header("location", FORM_URL);

        let session = read_php_session(&id);
        assert_eq!(flashed_errors(&session, field), messages);
        for other in ["token", "email", "password"] {
            assert!(other == field || flashed_errors(&session, other).is_empty());
        }
        if field == "password" {
            assert_eq!(old_input(&session, "token"), Some(TOKEN));
            assert_eq!(old_input(&session, "email"), Some(EMAIL));
        }
        assert_eq!(old_input(&session, "password"), None);
        assert_eq!(old_input(&session, "password_confirmation"), None);
    }
    assert_not_reset().await;
}

#[laravel::test(app = create_with_database)]
async fn a_json_client_gets_a_422_for_invalid_input_but_a_redirect_for_a_wrong_token(
    app: Application,
) {
    create_tables().await;
    let (id, cookie) = php_session(Vec::new());
    let post = |token: &str| {
        app.post("/reset-password")
            .header("cookie", &cookie)
            .header("x-csrf-token", CSRF)
            .header("accept", "application/json")
            .json(json!({
                "token": token,
                "email": EMAIL,
                "password": NEW_PASSWORD,
                "password_confirmation": NEW_PASSWORD,
            }))
    };

    post("").await.assert_status(422).assert_exact_json(json!({
        "message": "The token field is required.",
        "errors": { "token": ["The token field is required."] },
    }));
    post("wrong").await.assert_status(302);
    assert_eq!(
        flashed_errors(&read_php_session(&id), "email"),
        [INVALID_TOKEN]
    );
    assert_not_reset().await;
}

#[laravel::test(app = create_with_database)]
async fn a_wrong_csrf_token_is_rejected(app: Application) {
    create_tables().await;
    let (_, cookie) = php_session(Vec::new());
    app.post("/reset-password")
        .header("cookie", &cookie)
        .form(form(&[("_token", "wrong")]))
        .await
        .assert_status(419);
    app.post("/reset-password")
        .header("sec-fetch-site", "cross-site")
        .form(form(&[]))
        .await
        .assert_status(419);
    assert_not_reset().await;
}

#[laravel::test(app = create_with_database)]
async fn a_guest_without_a_php_session_gets_the_flash_in_the_rust_session(app: Application) {
    create_tables().await;
    let post = |changes: &[(&'static str, &'static str)]| {
        app.post("/reset-password")
            .header("referer", FORM_URL)
            .form(form(changes))
    };

    post(&[("password_confirmation", "other-password")])
        .await
        .assert_status(302)
        .assert_header("location", FORM_URL)
        .assert_session_has(
            "errors.default.password",
            ["The password field confirmation does not match."],
        )
        .assert_session_has_input("email", EMAIL)
        .assert_session_missing_input("password");
    post(&[("token", "wrong")])
        .await
        .assert_status(302)
        .assert_header("location", FORM_URL)
        .assert_session_has("errors.default.email", [INVALID_TOKEN])
        .assert_session_has_input("email", EMAIL)
        .assert_session_missing_input("token")
        .assert_session_missing_input("password");
    assert_not_reset().await;

    post(&[])
        .await
        .assert_status(302)
        .assert_header("location", LOGIN_URL)
        .assert_session_has("status", RESET);
    assert_eq!(count_tokens().await, 0);
}

#[laravel::test(app = create_with_database)]
async fn a_signed_in_user_posting_the_form_is_redirected_without_a_reset(app: Application) {
    create_tables().await;
    let recaller = php_config().encrypt_cookie(RECALLER_COOKIE, "1|remember-token|x");
    let (_, guest) = php_session(Vec::new());
    let (_, signed_in) = php_session(vec![(Key::from(LOGIN_KEY), Value::Int(1))]);

    for (cookie, identity) in [
        (guest.clone(), Some(SIGNED_USER_1)),
        (signed_in, None),
        (format!("{guest}; {RECALLER_COOKIE}={recaller}"), None),
    ] {
        let mut request = app.post("/reset-password").header("cookie", &cookie);
        if let Some(identity) = identity {
            request = request.header("X-Futago-Identity", identity);
        }
        request
            .form(form(&[]))
            .await
            .assert_status(302)
            .assert_header("location", "http://localhost/dashboard");
    }
    assert_not_reset().await;
}

#[laravel::test(app = create_with_database)]
async fn a_forged_identity_resets_the_password_as_a_guest(app: Application) {
    create_tables().await;
    let (_, cookie) = php_session(Vec::new());

    app.post("/reset-password")
        .header("cookie", &cookie)
        .header(
            "X-Futago-Identity",
            SIGNED_USER_1.replacen("v1.1.", "v1.2.", 1),
        )
        .form(form(&[]))
        .await
        .assert_status(302)
        .assert_header("location", LOGIN_URL);

    assert_eq!(count_tokens().await, 0);
}
