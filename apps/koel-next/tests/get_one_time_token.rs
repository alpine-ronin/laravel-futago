use std::path::PathBuf;
use std::sync::Once;

use futago_laravel::legacy_rate_limiter::sha1_hex;
use futago_laravel::legacy_session;
use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const APP_KEY: &str = "base64:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
const PHP_ANSWER: &str = include_str!("php/get-api-one-time-token/req-9e3be9bf74244e34.json.body");
const PHP_GUEST_ANSWER: &str =
    include_str!("php/get-api-one-time-token/req-79370a13a805a392.json.body");

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("get-one-time-token");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("storage")).unwrap();
        std::fs::write(root.join(".env"), format!("APP_KEY={APP_KEY}\n")).unwrap();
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
        .with_envs([("APP_KEY", APP_KEY)])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

async fn seed_user() {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    db::table("users")
        .insert(values! {
            id: 1,
            name: "Flavio Raynor",
            email: "admin@koel.test",
            organization_id: "01jf0000000000000000000000",
        })
        .await
        .unwrap();
    app::testing::seed_sanctum_token(1).await.unwrap();
}

async fn one_time_token(app: &Application, authorization: Option<&str>) -> TestResponse {
    let mut request = app
        .get("/api/one-time-token")
        .header("Host", "127.0.0.1:8001");
    if let Some(authorization) = authorization {
        request = request.header("Authorization", authorization);
    }
    request.await
}

fn token_of(body: &str) -> String {
    let body: Value = serde_json::from_str(body).unwrap();
    body["token"].as_str().unwrap().to_owned()
}

async fn issue_token(app: &Application) -> String {
    let response = one_time_token(app, Some("Bearer 1|futago-1")).await;
    response.assert_ok();
    token_of(&response.text())
}

async fn log_in(app: &Application, token: &str) -> TestResponse {
    app.post("/api/me/otp")
        .json(json!({ "token": token }))
        .await
}

#[laravel::test(app = create)]
async fn show_answers_a_signed_in_user_as_php_does(app: Application) {
    seed_user().await;

    let response = one_time_token(&app, Some("Bearer 1|futago-1")).await;

    response
        .assert_ok()
        .assert_header("content-type", "application/json");
    let body = response.text();
    let token = token_of(&body);
    assert_eq!(token.len(), 24);
    assert!(
        token.bytes().all(|byte| byte.is_ascii_alphanumeric()),
        "{token}"
    );
    // The token is random: PHP's own takes its place so the rest compares byte for byte.
    futago_laravel::php_page::assert_same(
        &body.replacen(&token, &token_of(PHP_ANSWER), 1),
        PHP_ANSWER,
    );
}

#[laravel::test(app = create)]
async fn show_refuses_a_guest_and_a_forged_token(app: Application) {
    seed_user().await;

    for authorization in [None, Some("Bearer 1|futago-2")] {
        let response = one_time_token(&app, authorization).await;

        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        futago_laravel::php_page::assert_same(&response.text(), PHP_GUEST_ANSWER);
    }
}

#[laravel::test(app = create)]
async fn the_token_is_kept_in_the_php_cache_as_php_writes_it(app: Application) {
    seed_user().await;

    let earliest = laravel::now().timestamp().as_second() + 600;
    let token = issue_token(&app).await;
    let latest = laravel::now().timestamp().as_second() + 600;

    let plain_key = format!("koel-hash:one-time token.{token}");
    let key = db::query!("SELECT md5({plain_key})")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap();
    let hash = sha1_hex(&key);
    let config = legacy_session::config().unwrap();
    let file = config.cache().join(&hash[..2]).join(&hash[2..4]).join(hash);
    let contents = std::fs::read_to_string(file).unwrap();

    let (expiry, serialized) = contents.split_at(10);
    assert!((earliest..=latest).contains(&expiry.parse::<i64>().unwrap()));
    let encrypted = serialized.split('"').nth(1).unwrap();
    assert_eq!(
        serialized,
        format!("s:{}:\"{encrypted}\";", encrypted.len())
    );
    assert_eq!(config.decrypt(encrypted).unwrap(), b"i:1;");
}

#[laravel::test(app = create)]
async fn each_token_logs_its_user_in_once(app: Application) {
    seed_user().await;
    let first = issue_token(&app).await;
    let second = issue_token(&app).await;
    assert_ne!(first, second);

    for token in [first, second] {
        let response = log_in(&app, &token).await;
        response.assert_ok();
        let bearer = format!("Bearer {}", token_of(&response.text()));
        app.get("/api/me/passkeys")
            .header("Authorization", &bearer)
            .await
            .assert_ok();

        log_in(&app, &token).await.assert_status(401);
    }
}

#[laravel::test(app = create)]
async fn the_token_expires_after_ten_minutes(app: Application) {
    seed_user().await;
    let fresh = issue_token(&app).await;
    let stale = issue_token(&app).await;

    app.travel(595.seconds());
    log_in(&app, &fresh).await.assert_ok();

    app.travel(6.seconds());
    log_in(&app, &stale).await.assert_status(401);
}
