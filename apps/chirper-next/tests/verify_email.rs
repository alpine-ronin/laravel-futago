use std::path::PathBuf;
use std::sync::Once;

use app::models::User;
use futago_laravel::legacy_auth::{LOGIN_KEY, RECALLER_COOKIE};
use futago_laravel::legacy_rate_limiter::RateLimiter;
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php::{self, Key, Value};
use laravel::db;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::json;

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("php-app-verify-email-link");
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
/// `sha1('test@example.com')`.
const EMAIL_HASH: &str = "567159d622ffbb50b11b0efd307be358624a26ee";
const DASHBOARD: &str = "http://localhost/dashboard?verified=1";
const FAR_FUTURE: i64 = 4_000_000_000;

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

/// A PHP session with these values: its id and the `Cookie` header naming it.
fn php_session(values: Vec<(Key, Value)>) -> (String, String) {
    let config = php_config();
    let id = laravel::str::random(40);
    std::fs::write(
        config.sessions().join(&id),
        php::serialize(&Value::Array(values)),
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

fn intended_url(url: &str) -> (Key, Value) {
    let url = Value::Array(vec![(Key::from("intended"), Value::from(url))]);
    (Key::from("url"), url)
}

fn intended(session: &Value) -> Option<&str> {
    session.get("url")?.get("intended")?.as_str()
}

/// The link PHP signs for this path and query.
fn signed(path_and_query: &str) -> String {
    let signature = php_config().url_signature(&format!("http://localhost{path_and_query}"));
    let separator = if path_and_query.contains('?') {
        '&'
    } else {
        '?'
    };
    format!("{path_and_query}{separator}signature={signature}")
}

fn link(id: i64) -> String {
    signed(&format!(
        "/verify-email/{id}/{EMAIL_HASH}?expires={FAR_FUTURE}"
    ))
}

/// The PHP migration's `users` table, with one user, whose email is not verified: this app has no
/// migrations, so a refreshed database is empty. The test's transaction is rolled back with it.
async fn create_unverified_user(id: i64) {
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
        "INSERT INTO users (id, name, email, password, remember_token) VALUES ({id}, 'Signed In', 'test@example.com', 'x', 'remember-token')"
    )
    .insert()
    .await
    .unwrap();
}

async fn verified_at(id: i64) -> Option<Timestamp> {
    User::find(id).await.unwrap().unwrap().email_verified_at
}

#[laravel::test(app = create)]
async fn email_can_be_verified(app: Application) {
    create_unverified_user(1).await;
    let before = laravel::now().timestamp().as_second();

    let response = app
        .get(link(1))
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await;

    response
        .assert_status(302)
        .assert_header("location", DASHBOARD)
        .assert_header("x-ratelimit-limit", "6");
    assert_eq!(php_session_id(&response), None);
    let verified_at = verified_at(1).await.unwrap();
    assert!((before..=laravel::now().timestamp().as_second()).contains(&verified_at.as_second()));
    assert_eq!(verified_at.subsec_nanosecond(), 0);
    // The attempt is counted under PHP's key, `sha1('1')`, in the PHP app's cache.
    let limiter = RateLimiter::new(php_config());
    let seconds = limiter
        .available_in("356a192b7913b04c54574d18c28d46e6395428ab")
        .unwrap();
    assert!(seconds > 0);
}

#[laravel::test(app = create)]
async fn the_signed_identity_wins_over_the_user_of_the_session(app: Application) {
    create_unverified_user(1).await;
    let (_, cookie) = php_session(vec![signed_in(10)]);

    app.get(link(1))
        .header("cookie", &cookie)
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await
        .assert_status(302)
        .assert_header("location", DASHBOARD);
    assert!(verified_at(1).await.is_some());
}

#[laravel::test(app = create)]
async fn a_php_session_goes_to_the_intended_url_once(app: Application) {
    create_unverified_user(11).await;
    let target = "http://localhost/chirps?page=2";
    let (id, cookie) = php_session(vec![signed_in(11), intended_url(target)]);

    for (location, remaining) in [(target, "5"), (DASHBOARD, "4")] {
        let response = app.get(link(11)).header("cookie", &cookie).await;

        response
            .assert_status(302)
            .assert_header("location", location)
            .assert_header("x-ratelimit-remaining", remaining);
        assert_eq!(php_session_id(&response).as_ref(), Some(&id));
        assert_eq!(intended(&read_php_session(&id)), None);
    }
}

#[laravel::test(app = create)]
async fn an_already_verified_email_keeps_its_date(app: Application) {
    create_unverified_user(12).await;
    db::query!("UPDATE users SET email_verified_at = '2020-01-02 03:04:05' WHERE id = 12")
        .update()
        .await
        .unwrap();
    let date = verified_at(12).await;
    let (_, cookie) = php_session(vec![signed_in(12)]);

    app.get(link(12))
        .header("cookie", &cookie)
        .await
        .assert_status(302)
        .assert_header("location", DASHBOARD);
    assert_eq!(verified_at(12).await, date);
}

#[laravel::test(app = create)]
async fn email_is_not_verified_with_the_link_of_another_user_or_address(app: Application) {
    create_unverified_user(13).await;
    let (id, cookie) = php_session(vec![signed_in(13)]);

    for path in [
        format!("/verify-email/14/{EMAIL_HASH}"),
        format!("/verify-email/013/{EMAIL_HASH}"),
        format!("/verify-email/13/{}", EMAIL_HASH.replacen('5', "6", 1)),
    ] {
        let link = signed(&format!("{path}?expires={FAR_FUTURE}"));
        let response = app.get(&link).header("cookie", &cookie).await;

        response
            .assert_status(403)
            .assert_header("x-ratelimit-limit", "6")
            .assert_see("<title>Forbidden</title>")
            .assert_see("This action is unauthorized.");
        assert_eq!(php_session_id(&response).as_ref(), Some(&id));
    }
    assert_eq!(verified_at(13).await, None);
}

#[laravel::test(app = create)]
async fn a_changed_unsigned_or_expired_link_is_refused(app: Application) {
    create_unverified_user(15).await;
    let (_, cookie) = php_session(vec![signed_in(15)]);
    let path = format!("/verify-email/15/{EMAIL_HASH}");
    let past = laravel::now().timestamp().as_second() - 1;

    for link in [
        path.clone(),
        format!("{path}?expires={FAR_FUTURE}&signature="),
        link(15).replace("expires=4", "expires=5"),
        format!("{}&utm_source=mail", link(15)),
        signed(&format!("{path}?expires={past}")),
    ] {
        app.get(&link)
            .header("cookie", &cookie)
            .await
            .assert_status(403)
            .assert_see("<title>Forbidden</title>")
            .assert_see("Invalid signature.");
    }
    app.get(&path)
        .header("cookie", &cookie)
        .header("accept", "application/json")
        .await
        .assert_status(403)
        .assert_header("x-ratelimit-remaining", "0")
        .assert_json(json!({ "message": "Invalid signature." }));
    assert_eq!(verified_at(15).await, None);
}

#[laravel::test(app = create)]
async fn a_link_signed_without_an_expiry_is_accepted(app: Application) {
    create_unverified_user(16).await;
    let (_, cookie) = php_session(vec![signed_in(16)]);

    app.get(signed(&format!("/verify-email/16/{EMAIL_HASH}")))
        .header("cookie", &cookie)
        .await
        .assert_status(302)
        .assert_header("location", DASHBOARD);
    assert!(verified_at(16).await.is_some());
}

#[laravel::test(app = create)]
async fn the_seventh_attempt_in_a_minute_is_refused(app: Application) {
    create_unverified_user(17).await;
    let (id, cookie) = php_session(vec![signed_in(17)]);
    let unsigned = format!("/verify-email/17/{EMAIL_HASH}");
    for remaining in ["5", "4", "3", "2", "1", "0"] {
        app.get(&unsigned)
            .header("cookie", &cookie)
            .await
            .assert_status(403)
            .assert_header("x-ratelimit-remaining", remaining);
    }

    let response = app.get(link(17)).header("cookie", &cookie).await;

    response
        .assert_status(429)
        .assert_header("x-ratelimit-limit", "6")
        .assert_header("x-ratelimit-remaining", "0")
        .assert_see("<title>Too Many Requests</title>")
        .assert_dont_see("Too Many Attempts.");
    let header = |name| -> i64 { response.headers()[name].to_str().unwrap().parse().unwrap() };
    assert!((1..=60).contains(&header("retry-after")));
    assert!(header("x-ratelimit-reset") > laravel::now().timestamp().as_second());
    assert_eq!(php_session_id(&response).as_ref(), Some(&id));
    assert_eq!(verified_at(17).await, None);

    app.get(link(17))
        .header("cookie", &cookie)
        .header("accept", "application/json")
        .await
        .assert_status(429)
        .assert_json(json!({ "message": "Too Many Attempts." }));
}

#[laravel::test(app = create)]
async fn a_remembered_user_is_signed_into_a_php_session(app: Application) {
    create_unverified_user(18).await;
    let recaller = php_config().encrypt_cookie(RECALLER_COOKIE, "18|remember-token|x");

    let response = app
        .get(link(18))
        .header("cookie", format!("{RECALLER_COOKIE}={recaller}"))
        .await;

    response
        .assert_status(302)
        .assert_header("location", DASHBOARD);
    let session = read_php_session(&php_session_id(&response).unwrap());
    assert_eq!(session.get(LOGIN_KEY), Some(&Value::Int(18)));
    assert!(verified_at(18).await.is_some());
}

#[laravel::test(app = create)]
async fn a_guest_is_sent_to_the_login_screen_and_back(app: Application) {
    let (id, cookie) = php_session(vec![intended_url("http://localhost/profile")]);
    let link = link(19);

    let response = app.get(&link).header("cookie", &cookie).await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    assert_eq!(php_session_id(&response).as_ref(), Some(&id));
    assert_eq!(
        intended(&read_php_session(&id)),
        Some(format!("http://localhost{link}").as_str())
    );
}

#[laravel::test(app = create)]
async fn a_guest_without_a_php_session_is_not_given_one(app: Application) {
    // `auth` runs before `signed`: a guest's bad link is not a 403.
    for link in [link(19), format!("/verify-email/19/{EMAIL_HASH}")] {
        let response = app.get(&link).await;

        response
            .assert_status(302)
            .assert_header("location", "http://localhost/login");
        assert_eq!(php_session_id(&response), None);
    }
}

#[laravel::test(app = create)]
async fn an_unsigned_or_forged_identity_is_treated_as_a_guest(app: Application) {
    create_unverified_user(1).await;
    for identity in ["1".to_owned(), SIGNED_USER_1.replacen(".23c6", ".23c7", 1)] {
        app.get(link(1))
            .header("X-Futago-Identity", identity)
            .await
            .assert_status(302)
            .assert_header("location", "http://localhost/login");
    }
    assert_eq!(verified_at(1).await, None);
}

#[laravel::test(app = create)]
async fn a_json_guest_gets_a_401(app: Application) {
    app.get(link(19))
        .header("accept", "application/json")
        .await
        .assert_status(401)
        .assert_exact_json(json!({ "message": "Unauthenticated." }));
}
