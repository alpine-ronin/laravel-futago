use std::path::PathBuf;
use std::sync::Once;

use futago_laravel::legacy_auth::{LOGIN_KEY, RECALLER_COOKIE};
use futago_laravel::legacy_rate_limiter::RateLimiter;
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php::{self, Key, Value};
use futago_laravel::verify_email::VerifyEmail;
use laravel::db;
use laravel::mail;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::json;

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root =
            PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("php-app-verification-notification");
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
const ROUTE: &str = "/email/verification-notification";
const CSRF: &str = "csrf-token-of-the-php-session";
const EMAIL: &str = "test@example.com";
/// `sha1('test@example.com')`.
const EMAIL_HASH: &str = "567159d622ffbb50b11b0efd307be358624a26ee";
const PROFILE: &str = "http://localhost/profile";
const DASHBOARD: &str = "http://localhost/dashboard";
const LOGIN: &str = "http://localhost/login";
const SENT: &str = "verification-link-sent";

/// Gives each test its own database, whose changes are rolled back. The rate limiter's files are
/// shared, so each test has its own user ids; only the signed identity's tests use user 1.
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

fn signed_in(id: i64) -> (Key, Value) {
    (Key::from(LOGIN_KEY), Value::Int(id))
}

/// `$group => ['$key' => $value]` in a PHP session.
fn nested(group: &str, key: &str, value: &str) -> (Key, Value) {
    let value = Value::Array(vec![(Key::from(key), Value::from(value))]);
    (Key::from(group), value)
}

fn intended(session: &Value) -> Option<&str> {
    session.get("url")?.get("intended")?.as_str()
}

fn status(session: &Value) -> Option<&str> {
    session.get("status")?.as_str()
}

/// The PHP migration's `users` table, with one user: this app has no migrations, so a refreshed
/// database is empty. The test's transaction is rolled back with it.
async fn create_user(id: i64, is_verified: bool) {
    db::default_connection()
        .unwrap()
        .schema()
        .create("users", |table| {
            table.id();
            table.string("name");
            table.string("email").unique();
            table.timestamp("email_verified_at").precision(0).nullable();
            table.string("password");
            table.string("remember_token").nullable();
            table.timestamp("created_at").use_current();
        })
        .await
        .unwrap();
    db::query!(
        "INSERT INTO users (id, name, email, password, remember_token) VALUES ({id}, 'Signed In', {EMAIL}, 'x', 'remember-token')"
    )
    .insert()
    .await
    .unwrap();
    if is_verified {
        db::query!("UPDATE users SET email_verified_at = '2020-01-02 03:04:05' WHERE id = {id}")
            .update()
            .await
            .unwrap();
    }
}

#[laravel::test(app = create)]
async fn user_can_receive_email_verification_notification(app: Application) {
    create_user(20, false).await;
    let target = "http://localhost/chirps";
    let (id, cookie) = php_session(vec![signed_in(20), nested("url", "intended", target)]);
    let mails = mail::fake();

    let response = app
        .post(ROUTE)
        .header("cookie", &cookie)
        .header("referer", "http://localhost/verify-email")
        .form([("_token", CSRF)])
        .await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost/verify-email")
        .assert_header("x-ratelimit-limit", "6")
        .assert_header("x-ratelimit-remaining", "5");
    assert_eq!(php_session_id(&response).as_ref(), Some(&id));
    let session = read_php_session(&id);
    assert_eq!(status(&session), Some(SENT));
    assert_eq!(intended(&session), Some(target));

    mails.assert_sent_times::<VerifyEmail>(1);
    let link = format!("http://localhost/verify-email/20/{EMAIL_HASH}?expires=");
    mails.assert_sent_where::<VerifyEmail>(|sent| {
        sent.has_to(EMAIL) && sent.mailable().url.starts_with(&link)
    });

    app.get("/verify-email")
        .header("cookie", &cookie)
        .await
        .assert_ok()
        .assert_see("A new verification link has been sent to the email address you provided");
}

#[laravel::test(app = create)]
async fn verified_user_cant_receive_email_verification_notification(app: Application) {
    create_user(21, true).await;
    let target = "http://localhost/chirps?page=2";
    let (id, cookie) = php_session(vec![signed_in(21), nested("url", "intended", target)]);
    let mails = mail::fake();

    for (location, remaining) in [(target, "5"), (DASHBOARD, "4")] {
        app.post(ROUTE)
            .header("cookie", &cookie)
            .header("referer", PROFILE)
            .form([("_token", CSRF)])
            .await
            .assert_status(302)
            .assert_header("location", location)
            .assert_header("x-ratelimit-remaining", remaining);
        let session = read_php_session(&id);
        assert_eq!(intended(&session), None);
        assert_eq!(status(&session), None);
    }
    mails.assert_nothing_sent();
}

#[laravel::test(app = create)]
async fn the_previous_url_is_the_sessions_then_the_root(app: Application) {
    create_user(22, false).await;
    let _mails = mail::fake();
    let visited = vec![signed_in(22), nested("_previous", "url", PROFILE)];

    for (values, location) in [
        (visited, PROFILE),
        (vec![signed_in(22)], "http://localhost"),
    ] {
        let (_, cookie) = php_session(values);
        app.post(ROUTE)
            .header("cookie", &cookie)
            .form([("_token", CSRF)])
            .await
            .assert_status(302)
            .assert_header("location", location);
    }
}

#[laravel::test(app = create)]
async fn the_signed_identity_works_with_and_without_a_php_session(app: Application) {
    create_user(1, false).await;
    let mails = mail::fake();

    let response = app
        .post(ROUTE)
        .header("X-Futago-Identity", SIGNED_USER_1)
        .header("referer", PROFILE)
        .await;
    response
        .assert_status(302)
        .assert_header("location", PROFILE)
        .assert_session_has("status", SENT);
    assert_eq!(php_session_id(&response), None);

    // The identity wins over the user of the session.
    let (_, cookie) = php_session(vec![signed_in(23)]);
    app.post(ROUTE)
        .header("cookie", &cookie)
        .header("X-Futago-Identity", SIGNED_USER_1)
        .form([("_token", CSRF)])
        .await
        .assert_status(302);

    let link = format!("http://localhost/verify-email/1/{EMAIL_HASH}?");
    let sent = mails.sent::<VerifyEmail>();
    assert_eq!(sent.len(), 2);
    assert!(
        sent.iter()
            .all(|sent| sent.mailable().url.starts_with(&link))
    );
    // Counted under PHP's key, `sha1('1')`, in the PHP app's cache.
    let seconds = RateLimiter::new(php_config())
        .available_in("356a192b7913b04c54574d18c28d46e6395428ab")
        .unwrap();
    assert!(seconds > 0);
}

#[laravel::test(app = create)]
async fn a_remembered_user_is_signed_into_a_php_session(app: Application) {
    create_user(24, false).await;
    let mails = mail::fake();
    let recaller = php_config().encrypt_cookie(RECALLER_COOKIE, "24|remember-token|x");

    let response = app
        .post(ROUTE)
        .header("cookie", format!("{RECALLER_COOKIE}={recaller}"))
        .header("referer", PROFILE)
        .await;

    response
        .assert_status(302)
        .assert_header("location", PROFILE);
    let session = read_php_session(&php_session_id(&response).unwrap());
    assert_eq!(session.get(LOGIN_KEY), Some(&Value::Int(24)));
    assert_eq!(status(&session), Some(SENT));
    mails.assert_sent_times::<VerifyEmail>(1);
}

#[laravel::test(app = create)]
async fn the_seventh_attempt_in_a_minute_is_refused(app: Application) {
    create_user(25, false).await;
    let (id, cookie) = php_session(vec![signed_in(25)]);
    let mails = mail::fake();
    let post = || {
        app.post(ROUTE)
            .header("cookie", &cookie)
            .header("x-csrf-token", CSRF)
    };
    for remaining in ["5", "4", "3", "2", "1", "0"] {
        post()
            .await
            .assert_status(302)
            .assert_header("x-ratelimit-remaining", remaining);
    }

    let response = post().await;

    response
        .assert_status(429)
        .assert_header("x-ratelimit-limit", "6")
        .assert_header("x-ratelimit-remaining", "0")
        .assert_see("<title>Too Many Requests</title>");
    let header = |name| -> i64 { response.headers()[name].to_str().unwrap().parse().unwrap() };
    assert!((1..=60).contains(&header("retry-after")));
    assert!(header("x-ratelimit-reset") > laravel::now().timestamp().as_second());
    assert_eq!(php_session_id(&response).as_ref(), Some(&id));

    post()
        .header("accept", "application/json")
        .await
        .assert_status(429)
        .assert_json(json!({ "message": "Too Many Attempts." }));
    mails.assert_sent_times::<VerifyEmail>(6);
}

#[laravel::test(app = create)]
async fn a_wrong_csrf_token_is_rejected_before_the_limit(app: Application) {
    create_user(26, false).await;
    let (_, cookie) = php_session(vec![signed_in(26)]);
    let mails = mail::fake();

    let response = app
        .post(ROUTE)
        .header("cookie", &cookie)
        .form([("_token", "wrong")])
        .await;
    response.assert_status(419);
    assert!(!response.headers().contains_key("x-ratelimit-limit"));
    app.post(ROUTE)
        .header("X-Futago-Identity", SIGNED_USER_1)
        .header("sec-fetch-site", "cross-site")
        .await
        .assert_status(419);
    mails.assert_nothing_sent();
}

#[laravel::test(app = create)]
async fn a_guest_is_sent_to_the_login_screen(app: Application) {
    create_user(1, false).await;
    let mails = mail::fake();
    let forged = SIGNED_USER_1.replacen(".23c6", ".23c7", 1);
    for identity in [None, Some("1"), Some(forged.as_str())] {
        let (id, cookie) = php_session(Vec::new());
        let mut request = app
            .post(ROUTE)
            .header("cookie", &cookie)
            .header("referer", PROFILE);
        if let Some(identity) = identity {
            request = request.header("X-Futago-Identity", identity);
        }

        request
            .form([("_token", CSRF)])
            .await
            .assert_status(302)
            .assert_header("location", LOGIN);

        let session = read_php_session(&id);
        assert_eq!(intended(&session), Some(PROFILE));
        assert_eq!(status(&session), None);
    }

    let without_session = app.post(ROUTE).await;
    without_session
        .assert_status(302)
        .assert_header("location", LOGIN);
    assert_eq!(php_session_id(&without_session), None);

    app.post(ROUTE)
        .header("accept", "application/json")
        .await
        .assert_status(401)
        .assert_exact_json(json!({ "message": "Unauthenticated." }));
    mails.assert_nothing_sent();
}
