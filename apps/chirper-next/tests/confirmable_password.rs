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
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("php-app-confirm-password");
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
const WRONG_PASSWORD: &str = "The provided password is incorrect.";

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

fn csrf_field() -> String {
    format!(r#"name="_token" value="{CSRF}""#)
}

/// The PHP migration's `users` table, with user 1: this app has no migrations, so a refreshed
/// database is empty. The test's transaction is rolled back with it.
async fn create_user_1() {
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

#[laravel::test(app = create)]
async fn confirm_password_screen_can_be_rendered(app: Application) {
    create_user_1().await;

    let response = app
        .get("/confirm-password")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await;

    response
        .assert_ok()
        .assert_see("<title>Chirper TDD</title>")
        .assert_see("This is a secure area of the application. Please confirm your password before continuing.")
        .assert_see(r#"<form method="POST" action="http://localhost/confirm-password">"#)
        .assert_see(r#"<input type="hidden" name="_token""#)
        .assert_see(r#"type="password""#)
        .assert_see(r#"name="password""#)
        .assert_see(r#"autocomplete="current-password""#)
        .assert_see("Confirm")
        .assert_dont_see("text-red-600");
    assert_eq!(php_session_id(&response), None);
}

#[laravel::test(app = create)]
async fn the_form_holds_the_csrf_token_of_the_php_session(app: Application) {
    create_user_1().await;
    let (id, cookie) = php_session(vec![(Key::from(LOGIN_KEY), Value::Int(1))]);

    for identity in [Some(SIGNED_USER_1), None] {
        let mut request = app.get("/confirm-password").header("cookie", &cookie);
        if let Some(identity) = identity {
            request = request.header("X-Futago-Identity", identity);
        }
        let response = request.await;

        response
            .assert_ok()
            .assert_see(&csrf_field())
            .assert_see(&format!(r#"<meta name="csrf-token" content="{CSRF}">"#))
            .assert_dont_see("text-red-600");
        assert_eq!(php_session_id(&response).as_ref(), Some(&id));
        assert_eq!(
            read_php_session(&id).get("_token").and_then(Value::as_str),
            Some(CSRF)
        );
    }
}

#[laravel::test(app = create)]
async fn errors_flashed_by_php_are_shown_once(app: Application) {
    create_user_1().await;
    let messages = Value::Array(vec![(
        Key::from("password"),
        Value::Array(vec![(Key::Int(0), Value::from(WRONG_PASSWORD))]),
    )]);
    let bag = Value::Object(
        b"Illuminate\\Support\\MessageBag".to_vec(),
        vec![
            (Key::from("\0*\0messages"), messages),
            (Key::from("\0*\0format"), Value::from(":message")),
        ],
    );
    let errors = Value::Object(
        b"Illuminate\\Support\\ViewErrorBag".to_vec(),
        vec![(
            Key::from("\0*\0bags"),
            Value::Array(vec![(Key::from("default"), bag)]),
        )],
    );
    let flash = Value::Array(vec![
        (
            Key::from("old"),
            Value::Array(vec![(Key::Int(0), Value::from("errors"))]),
        ),
        (Key::from("new"), Value::Array(Vec::new())),
    ]);
    let (_, cookie) = php_session(vec![
        (Key::from(LOGIN_KEY), Value::Int(1)),
        (Key::from("errors"), errors),
        (Key::from("_flash"), flash),
    ]);

    app.get("/confirm-password")
        .header("cookie", &cookie)
        .await
        .assert_ok()
        .assert_see(r#"<ul class="text-sm text-red-600 space-y-1 mt-2">"#)
        .assert_see(&format!("<li>{WRONG_PASSWORD}</li>"));
    app.get("/confirm-password")
        .header("cookie", &cookie)
        .await
        .assert_ok()
        .assert_dont_see(WRONG_PASSWORD);
}

#[laravel::test(app = create)]
async fn a_remembered_user_is_signed_into_a_php_session(app: Application) {
    create_user_1().await;
    let recaller = |token: &str| {
        let value = php_config().encrypt_cookie(RECALLER_COOKIE, &format!("1|{token}|x"));
        format!("{RECALLER_COOKIE}={value}")
    };

    let response = app
        .get("/confirm-password")
        .header("cookie", recaller("remember-token"))
        .await;

    response.assert_ok();
    let session = read_php_session(&php_session_id(&response).unwrap());
    assert_eq!(session.get(LOGIN_KEY), Some(&Value::Int(1)));
    let token = session.get("_token").and_then(Value::as_str).unwrap();
    response.assert_see(&format!(r#"name="_token" value="{token}""#));

    app.get("/confirm-password")
        .header("cookie", recaller("stale-token"))
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
}

#[laravel::test(app = create)]
async fn a_guest_is_sent_to_the_login_screen_and_back(app: Application) {
    let (id, cookie) = php_session(Vec::new());

    let response = app
        .get("/confirm-password?from=profile")
        .header("cookie", &cookie)
        .header("referer", "http://localhost/chirps")
        .await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    assert_eq!(php_session_id(&response).as_ref(), Some(&id));
    let session = read_php_session(&id);
    let intended = session.get("url").and_then(|url| url.get("intended"));
    assert_eq!(
        intended.and_then(Value::as_str),
        Some("http://localhost/confirm-password?from=profile")
    );
}

#[laravel::test(app = create)]
async fn a_guest_without_a_php_session_is_not_given_one(app: Application) {
    let response = app.get("/confirm-password").await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    assert_eq!(php_session_id(&response), None);
}

#[laravel::test(app = create)]
async fn an_unsigned_or_forged_identity_is_treated_as_a_guest(app: Application) {
    create_user_1().await;
    for identity in ["1".to_owned(), SIGNED_USER_1.replacen(".23c6", ".23c7", 1)] {
        app.get("/confirm-password")
            .header("X-Futago-Identity", identity)
            .await
            .assert_status(302)
            .assert_header("location", "http://localhost/login");
    }
}

#[laravel::test(app = create)]
async fn a_json_guest_gets_a_401(app: Application) {
    app.get("/confirm-password")
        .header("accept", "application/json")
        .await
        .assert_status(401)
        .assert_exact_json(json!({ "message": "Unauthenticated." }));
}

const PASSWORD: &str = " correct horse ";
const FORM_URL: &str = "http://localhost/confirm-password";

/// [`create_user_1`], whose password is [`PASSWORD`].
async fn create_user_1_with_password() {
    create_user_1().await;
    let hash = laravel::hash::make(PASSWORD).await.unwrap();
    let hash = hash.as_str();
    db::query!("UPDATE users SET password = {hash} WHERE id = 1")
        .update()
        .await
        .unwrap();
}

fn signed_in() -> (Key, Value) {
    (Key::from(LOGIN_KEY), Value::Int(1))
}

fn confirmed_at(session: &Value) -> Option<&Value> {
    session.get("auth")?.get("password_confirmed_at")
}

fn intended(session: &Value) -> Option<&str> {
    session.get("url")?.get("intended")?.as_str()
}

/// The messages flashed for the password in a PHP session's `ViewErrorBag`.
fn flashed_errors(session: &Value) -> Vec<&str> {
    let Some(Value::Object(_, view_bag)) = session.get("errors") else {
        return Vec::new();
    };
    let Some(Value::Object(_, bag)) = view_bag[0].1.get("default") else {
        return Vec::new();
    };
    let messages = bag[0].1.get("password").and_then(Value::as_array);
    messages
        .into_iter()
        .flatten()
        .filter_map(|(_, message)| message.as_str())
        .collect()
}

#[laravel::test(app = create)]
async fn password_can_be_confirmed(app: Application) {
    create_user_1_with_password().await;
    for identity in [Some(SIGNED_USER_1), None] {
        let auth = Value::Array(vec![(Key::from("kept"), Value::from("value"))]);
        let (id, cookie) = php_session(vec![signed_in(), (Key::from("auth"), auth)]);
        let mut request = app.post("/confirm-password").header("cookie", &cookie);
        if let Some(identity) = identity {
            request = request.header("X-Futago-Identity", identity);
        }
        let before = laravel::now().timestamp().as_second();

        let response = request
            .form([("_token", CSRF), ("password", PASSWORD)])
            .await;

        response
            .assert_status(302)
            .assert_header("location", "http://localhost/dashboard");
        assert_eq!(php_session_id(&response).as_ref(), Some(&id));
        let session = read_php_session(&id);
        let Some(Value::Int(at)) = confirmed_at(&session) else {
            panic!("no confirmation time in {session:?}");
        };
        assert!((before..=laravel::now().timestamp().as_second()).contains(at));
        let kept = session.get("auth").and_then(|auth| auth.get("kept"));
        assert_eq!(kept.and_then(Value::as_str), Some("value"));
        assert_eq!(session.get("_token").and_then(Value::as_str), Some(CSRF));
        assert_eq!(session.get(LOGIN_KEY), Some(&Value::Int(1)));
        assert_eq!(session.get("errors"), None);
    }
}

#[laravel::test(app = create)]
async fn a_confirmed_user_goes_to_the_intended_url_once(app: Application) {
    create_user_1_with_password().await;
    let target = "http://localhost/profile?tab=password";
    let url = Value::Array(vec![(Key::from("intended"), Value::from(target))]);
    let (id, cookie) = php_session(vec![signed_in(), (Key::from("url"), url)]);

    for location in [target, "http://localhost/dashboard"] {
        app.post("/confirm-password")
            .header("cookie", &cookie)
            .form([("_token", CSRF), ("password", PASSWORD)])
            .await
            .assert_status(302)
            .assert_header("location", location);
        assert_eq!(intended(&read_php_session(&id)), None);
    }
}

#[laravel::test(app = create)]
async fn password_is_not_confirmed_with_an_invalid_password(app: Application) {
    create_user_1_with_password().await;
    let cases = [
        vec![("_token", CSRF), ("password", "wrong-password")],
        vec![("_token", CSRF), ("password", PASSWORD.trim())],
        vec![("_token", CSRF), ("password", "")],
        vec![("_token", CSRF), ("password[]", PASSWORD)],
        vec![("_token", CSRF)],
    ];
    for form in cases {
        let url = Value::Array(vec![(Key::from("intended"), Value::from("/profile"))]);
        let (id, cookie) = php_session(vec![signed_in(), (Key::from("url"), url)]);

        app.post("/confirm-password")
            .header("cookie", &cookie)
            .header("referer", FORM_URL)
            .form(form)
            .await
            .assert_status(302)
            .assert_header("location", FORM_URL);

        let session = read_php_session(&id);
        assert_eq!(flashed_errors(&session), [WRONG_PASSWORD]);
        assert_eq!(confirmed_at(&session), None);
        assert_eq!(intended(&session), Some("/profile"));
        let old_input = session.get("_old_input").unwrap();
        assert_eq!(old_input.get("password"), None);
        assert_eq!(old_input.get("_token").and_then(Value::as_str), Some(CSRF));

        app.get("/confirm-password")
            .header("cookie", &cookie)
            .await
            .assert_ok()
            .assert_see(&format!("<li>{WRONG_PASSWORD}</li>"));
    }
}

#[laravel::test(app = create)]
async fn the_signed_identity_wins_over_the_user_of_the_session(app: Application) {
    create_user_1_with_password().await;
    db::query!(
        "INSERT INTO users (id, name, email, password) VALUES (2, 'Other', 'two@example.com', 'x')"
    )
    .insert()
    .await
    .unwrap();
    let post = |cookie: String| {
        app.post("/confirm-password")
            .header("cookie", cookie)
            .form([("_token", CSRF), ("password", PASSWORD)])
    };

    let (id, cookie) = php_session(vec![(Key::from(LOGIN_KEY), Value::Int(2))]);
    post(cookie.clone()).await.assert_status(302);
    assert_eq!(flashed_errors(&read_php_session(&id)), [WRONG_PASSWORD]);
    assert_eq!(confirmed_at(&read_php_session(&id)), None);

    post(cookie)
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await
        .assert_status(302);
    assert!(confirmed_at(&read_php_session(&id)).is_some());
}

#[laravel::test(app = create)]
async fn a_json_client_gets_a_422_for_a_wrong_password(app: Application) {
    create_user_1_with_password().await;
    let (id, cookie) = php_session(vec![signed_in()]);

    app.post("/confirm-password")
        .header("cookie", &cookie)
        .header("x-csrf-token", CSRF)
        .json(json!({ "password": "wrong-password" }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": WRONG_PASSWORD,
            "errors": { "password": [WRONG_PASSWORD] },
        }));
    assert_eq!(confirmed_at(&read_php_session(&id)), None);
}

#[laravel::test(app = create)]
async fn a_wrong_csrf_token_is_rejected(app: Application) {
    create_user_1_with_password().await;
    let (id, cookie) = php_session(vec![signed_in()]);

    app.post("/confirm-password")
        .header("cookie", &cookie)
        .form([("_token", "wrong"), ("password", PASSWORD)])
        .await
        .assert_status(419);
    app.post("/confirm-password")
        .header("sec-fetch-site", "cross-site")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .form([("password", PASSWORD)])
        .await
        .assert_status(419);
    assert_eq!(confirmed_at(&read_php_session(&id)), None);
}

#[laravel::test(app = create)]
async fn a_guest_posting_the_form_is_sent_to_the_login_screen(app: Application) {
    create_user_1_with_password().await;
    let forged = SIGNED_USER_1.replacen(".23c6", ".23c7", 1);
    for identity in [None, Some("1"), Some(forged.as_str())] {
        let (id, cookie) = php_session(Vec::new());
        let mut request = app
            .post("/confirm-password")
            .header("cookie", &cookie)
            .header("referer", "http://localhost/chirps");
        if let Some(identity) = identity {
            request = request.header("X-Futago-Identity", identity);
        }

        request
            .form([("_token", CSRF), ("password", PASSWORD)])
            .await
            .assert_status(302)
            .assert_header("location", "http://localhost/login");

        let session = read_php_session(&id);
        assert_eq!(intended(&session), Some("http://localhost/chirps"));
        assert_eq!(confirmed_at(&session), None);
    }

    let (_, cookie) = php_session(Vec::new());
    app.post("/confirm-password")
        .header("cookie", &cookie)
        .header("x-csrf-token", CSRF)
        .json(json!({ "password": PASSWORD }))
        .await
        .assert_status(401)
        .assert_exact_json(json!({ "message": "Unauthenticated." }));
}

#[laravel::test(app = create)]
async fn posting_the_form_without_a_php_session(app: Application) {
    create_user_1_with_password().await;
    let post = |password: &'static str| {
        app.post("/confirm-password")
            .header("referer", FORM_URL)
            .form([("password", password)])
    };

    let guest = post(PASSWORD).await;
    guest
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    assert_eq!(php_session_id(&guest), None);

    let failed = post("wrong-password")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await;
    failed
        .assert_status(302)
        .assert_header("location", FORM_URL)
        .assert_invalid(&["password"]);
    assert_eq!(php_session_id(&failed), None);

    let confirmed = post(PASSWORD)
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await;
    confirmed
        .assert_status(302)
        .assert_header("location", "http://localhost/dashboard");
    let session = read_php_session(&php_session_id(&confirmed).unwrap());
    assert!(confirmed_at(&session).is_some());
}
