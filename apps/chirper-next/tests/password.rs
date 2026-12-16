use std::path::PathBuf;
use std::sync::Once;

use futago_laravel::legacy_auth::{LOGIN_KEY, RECALLER_COOKIE};
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php::{self, Key, Value};
use laravel::db;
use laravel::hash;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::json;

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("php-app-password");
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
const PROFILE: &str = "http://localhost/profile";
/// With spaces around, which must not be trimmed.
const OLD: &str = " old password ";
const NEW: &str = " new password ";
const INCORRECT: &str = "The password is incorrect.";
const UNCONFIRMED: &str = "The password field confirmation does not match.";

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

fn signed_in_as(id: i64) -> Vec<(Key, Value)> {
    vec![(Key::from(LOGIN_KEY), Value::Int(id))]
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

/// The names of the bags in a PHP session's `ViewErrorBag`, and every `(field, message)` in them.
fn flashed_errors(session: &Value) -> (Vec<Key>, Vec<(Key, String)>) {
    let Some(Value::Object(_, view_bag)) = session.get("errors") else {
        return (Vec::new(), Vec::new());
    };
    let mut names = Vec::new();
    let mut errors = Vec::new();
    for (name, bag) in view_bag[0].1.as_array().unwrap() {
        names.push(name.clone());
        let Value::Object(_, bag) = bag else {
            panic!("not a MessageBag: {bag:?}");
        };
        for (field, messages) in bag[0].1.as_array().unwrap() {
            for (_, message) in messages.as_array().unwrap() {
                errors.push((field.clone(), message.as_str().unwrap().to_owned()));
            }
        }
    }
    (names, errors)
}

/// The PHP migration's `users` table, with two users whose password is [`OLD`]: this app has no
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
    let hash = hash::make(OLD).await.unwrap();
    let hash = hash.as_str();
    db::query!(
        "INSERT INTO users (id, name, email, password, remember_token) VALUES
            (1, 'One', 'one@example.com', {hash}, 'remember-token'),
            (2, 'Two', 'two@example.com', {hash}, NULL)"
    )
    .insert()
    .await
    .unwrap();
}

async fn has_password(id: i64, password: &str) -> bool {
    let rows = db::query!("SELECT password FROM users WHERE id = {id}")
        .select()
        .await
        .unwrap();
    let stored: String = rows[0].try_get("password").unwrap();
    hash::check(password, stored.as_str()).await
}

async fn assert_passwords_unchanged() {
    assert!(has_password(1, OLD).await);
    assert!(has_password(2, OLD).await);
}

fn form<'a>(current: &'a str, new: &'a str, confirmation: &'a str) -> [(&'a str, &'a str); 5] {
    [
        ("_token", CSRF),
        ("_method", "put"),
        ("current_password", current),
        ("password", new),
        ("password_confirmation", confirmation),
    ]
}

#[laravel::test(app = create)]
async fn password_can_be_updated(app: Application) {
    create_users().await;
    let (id, cookie) = php_session(signed_in_as(1));

    let response = app
        .post("/password")
        .header("cookie", &cookie)
        .header("referer", "http://localhost/profile?tab=password")
        .form(form(OLD, NEW, NEW))
        .await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost/profile?tab=password");
    assert_eq!(php_session_id(&response).as_ref(), Some(&id));
    assert!(has_password(1, NEW).await);
    assert!(has_password(2, OLD).await);
    let session = read_php_session(&id);
    let status = session.get("status").and_then(Value::as_str);
    assert_eq!(status, Some("password-updated"));
    assert_eq!(session.get("errors"), None);
    assert_eq!(session.get(LOGIN_KEY), Some(&Value::Int(1)));
    assert_eq!(session.get("_token").and_then(Value::as_str), Some(CSRF));

    app.get("/profile")
        .header("cookie", &cookie)
        .await
        .assert_ok()
        .assert_see_in_order(&["Update Password", ">Saved.</p>", "Delete Account"]);
}

#[laravel::test(app = create)]
async fn the_previous_url_is_the_sessions_then_the_root(app: Application) {
    create_users().await;
    let previous = Value::Array(vec![(Key::from("url"), Value::from(PROFILE))]);
    let mut visited = signed_in_as(1);
    visited.push((Key::from("_previous"), previous));

    for (values, location) in [(visited, PROFILE), (signed_in_as(2), "http://localhost")] {
        let (_, cookie) = php_session(values);
        app.put("/password")
            .header("cookie", &cookie)
            .form(form(OLD, NEW, NEW))
            .await
            .assert_status(302)
            .assert_header("location", location);
    }
}

#[laravel::test(app = create)]
async fn an_invalid_password_goes_back_to_its_form(app: Application) {
    const CURRENT_REQUIRED: &str = "The current password field is required.";
    const REQUIRED: &str = "The password field is required.";
    const SHORT: &str = "The password field must be at least 8 characters.";
    create_users().await;
    for (current, new, confirmation, expected) in [
        ("wrong", NEW, NEW, &[("current_password", INCORRECT)][..]),
        (OLD.trim(), NEW, NEW, &[("current_password", INCORRECT)]),
        (
            "",
            "",
            "",
            &[
                ("current_password", CURRENT_REQUIRED),
                ("password", REQUIRED),
            ],
        ),
        ("   ", NEW, NEW, &[("current_password", CURRENT_REQUIRED)]),
        (
            "wrong",
            "",
            "",
            &[("current_password", INCORRECT), ("password", REQUIRED)],
        ),
        (OLD, "short", "short", &[("password", SHORT)]),
        (OLD, NEW, "other password", &[("password", UNCONFIRMED)]),
        (
            "wrong",
            "short",
            "",
            &[
                ("current_password", INCORRECT),
                ("password", SHORT),
                ("password", UNCONFIRMED),
            ],
        ),
    ] {
        let (id, cookie) = php_session(signed_in_as(1));

        app.post("/password")
            .header("cookie", &cookie)
            .header("referer", PROFILE)
            .form(form(current, new, confirmation))
            .await
            .assert_status(302)
            .assert_header("location", PROFILE);

        let session = read_php_session(&id);
        let expected: Vec<_> = expected
            .iter()
            .map(|&(field, message)| (Key::from(field), message.to_owned()))
            .collect();
        assert_eq!(
            flashed_errors(&session),
            (vec![Key::from("updatePassword")], expected.clone())
        );
        assert_eq!(session.get("status"), None);
        let old_input = session.get("_old_input").unwrap();
        assert_eq!(
            old_input,
            &Value::Array(vec![
                (Key::from("_token"), Value::from(CSRF)),
                (Key::from("_method"), Value::from("put")),
            ])
        );

        let page = app.get("/profile").header("cookie", &cookie).await;
        page.assert_ok();
        for (_, message) in expected {
            let item = format!("<li>{message}</li>");
            page.assert_see_in_order(&["Update Password", &item, "Delete Account"]);
            assert_eq!(page.text().matches(&item).count(), 1);
        }
    }
    assert_passwords_unchanged().await;
}

#[laravel::test(app = create)]
async fn the_signed_identity_updates_its_own_password(app: Application) {
    create_users().await;
    let (_, cookie) = php_session(signed_in_as(2));

    app.put("/password")
        .header("cookie", &cookie)
        .header("X-Futago-Identity", SIGNED_USER_1)
        .form(form(OLD, NEW, NEW))
        .await
        .assert_status(302);

    assert!(has_password(1, NEW).await);
    assert!(has_password(2, OLD).await);
}

#[laravel::test(app = create)]
async fn the_signed_identity_works_without_a_php_session(app: Application) {
    create_users().await;
    let put = |current: &'static str| {
        app.put("/password")
            .header("X-Futago-Identity", SIGNED_USER_1)
            .header("referer", PROFILE)
            .form([
                ("current_password", current),
                ("password", NEW),
                ("password_confirmation", NEW),
            ])
    };

    let refused = put("wrong").await;
    refused
        .assert_status(302)
        .assert_header("location", PROFILE)
        .assert_session_missing("status");
    assert_eq!(php_session_id(&refused), None);
    assert_passwords_unchanged().await;

    let updated = put(OLD).await;
    updated
        .assert_status(302)
        .assert_header("location", PROFILE)
        .assert_session_has("status", "password-updated");
    assert_eq!(php_session_id(&updated), None);
    assert!(has_password(1, NEW).await);
}

#[laravel::test(app = create)]
async fn a_remembered_user_is_signed_into_a_php_session(app: Application) {
    create_users().await;
    let recaller = php_config().encrypt_cookie(RECALLER_COOKIE, "1|remember-token|x");

    let response = app
        .put("/password")
        .header("cookie", format!("{RECALLER_COOKIE}={recaller}"))
        .header("referer", PROFILE)
        .form(form(OLD, NEW, NEW))
        .await;

    response
        .assert_status(302)
        .assert_header("location", PROFILE);
    let session = read_php_session(&php_session_id(&response).unwrap());
    assert_eq!(session.get(LOGIN_KEY), Some(&Value::Int(1)));
    let status = session.get("status").and_then(Value::as_str);
    assert_eq!(status, Some("password-updated"));
    assert!(has_password(1, NEW).await);
}

#[laravel::test(app = create)]
async fn a_json_client_gets_the_errors_as_a_422(app: Application) {
    create_users().await;
    let (id, cookie) = php_session(signed_in_as(1));

    app.put("/password")
        .header("cookie", &cookie)
        .header("x-csrf-token", CSRF)
        .json(json!({
            "current_password": "wrong",
            "password": NEW,
            "password_confirmation": "other password",
        }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The password is incorrect. (and 1 more error)",
            "errors": { "current_password": [INCORRECT], "password": [UNCONFIRMED] },
        }));
    assert_eq!(read_php_session(&id).get("errors"), None);
    assert_passwords_unchanged().await;
}

#[laravel::test(app = create)]
async fn a_wrong_csrf_token_is_rejected(app: Application) {
    create_users().await;
    let (_, cookie) = php_session(signed_in_as(1));
    let mut wrong = form(OLD, NEW, NEW);
    wrong[0].1 = "wrong";

    app.put("/password")
        .header("cookie", &cookie)
        .form(wrong)
        .await
        .assert_status(419);
    app.put("/password")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .header("sec-fetch-site", "cross-site")
        .form(form(OLD, NEW, NEW))
        .await
        .assert_status(419);
    assert_passwords_unchanged().await;
}

#[laravel::test(app = create)]
async fn a_guest_cannot_update_a_password(app: Application) {
    create_users().await;
    let forged = SIGNED_USER_1.replacen(".23c6", ".23c7", 1);
    for identity in [None, Some("1"), Some(forged.as_str())] {
        let (id, cookie) = php_session(Vec::new());
        let mut request = app
            .put("/password")
            .header("cookie", &cookie)
            .header("referer", PROFILE);
        if let Some(identity) = identity {
            request = request.header("X-Futago-Identity", identity);
        }

        // `auth` answers before the validation.
        request
            .form(form("", "", ""))
            .await
            .assert_status(302)
            .assert_header("location", "http://localhost/login");

        let session = read_php_session(&id);
        assert_eq!(session.get("errors"), None);
        let intended = session.get("url").and_then(|url| url.get("intended"));
        assert_eq!(intended.and_then(Value::as_str), Some(PROFILE));
    }

    let without_session = app.put("/password").form(form(OLD, NEW, NEW)).await;
    without_session
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    assert_eq!(php_session_id(&without_session), None);

    app.put("/password")
        .json(json!({ "current_password": OLD }))
        .await
        .assert_status(401)
        .assert_exact_json(json!({ "message": "Unauthenticated." }));
    assert_passwords_unchanged().await;
}
