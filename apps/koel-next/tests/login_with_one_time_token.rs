use std::path::PathBuf;
use std::sync::Once;

use futago_laravel::legacy_rate_limiter::sha1_hex;
use futago_laravel::legacy_session;
use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const APP_KEY: &str = "base64:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
const FAR_FUTURE: i64 = 9_000_000_000;
const INVALID_CREDENTIALS: &str = "{\n    \"message\": \"Invalid credentials\"\n}";

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them. Tests share
/// this storage, so each one uses its own one-time tokens.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("login-with-one-time-token");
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
            name: "Flavio",
            email: "flavio@koel.test",
            organization_id: "01jf0000000000000000000000",
        })
        .await
        .unwrap();
}

fn cache_file(key: &str) -> PathBuf {
    let hash = sha1_hex(key);
    let cache = legacy_session::config().unwrap().cache();
    cache.join(&hash[..2]).join(&hash[2..4]).join(hash)
}

async fn one_time_token_file(token: &str) -> PathBuf {
    let plain_key = format!("koel-hash:one-time token.{token}");
    let key = db::query!("SELECT md5({plain_key})")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap();
    cache_file(&key)
}

/// What PHP's `Cache::set()` writes for a one-time token.
async fn cache_value(token: &str, value: &str, expiry: i64) {
    let file = one_time_token_file(token).await;
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, format!("{expiry:010}s:{}:\"{value}\";", value.len())).unwrap();
}

/// `AuthenticationService::generateOneTimeToken()`.
async fn issue_token(token: &str, user_id: i64, expiry: i64) {
    let encrypted = legacy_session::config()
        .unwrap()
        .encrypt(format!("i:{user_id};").as_bytes());
    cache_value(token, &encrypted, expiry).await;
}

async fn login(app: &Application, body: Value) -> TestResponse {
    app.post("/api/me/otp").json(body).await
}

async fn stored_tokens() -> Vec<String> {
    db::query!(
        "SELECT concat_ws(' ', id, name, abilities, tokenable_type, tokenable_id, token, \
         last_used_at, expires_at, created_at IS NOT NULL AND created_at = updated_at) \
         FROM personal_access_tokens ORDER BY id"
    )
    .select_as::<String>()
    .await
    .unwrap()
}

/// How the database keeps the plain text token, checking its shape.
fn stored(token: &str, abilities: &str) -> String {
    let (id, plain_text) = token.split_once('|').unwrap();
    assert_eq!(plain_text.len(), 48);
    let hash = hex::encode(Sha256::digest(plain_text.as_bytes()));
    format!("{id} Koel [\"{abilities}\"] App\\Models\\User 1 {hash} t")
}

fn assert_exception(response: &TestResponse, status: u16, body: &str) {
    response
        .assert_status(status)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), body);
}

#[laravel::test(app = create)]
async fn a_one_time_token_logs_in_once(app: Application) {
    seed_user().await;
    issue_token("valid", 1, FAR_FUTURE).await;

    let response = login(&app, json!({ "token": " valid " })).await;

    response
        .assert_status(200)
        .assert_header("content-type", "application/json");
    let body: Value = serde_json::from_str(&response.text()).unwrap();
    let (api, audio) = (
        body["token"].as_str().unwrap(),
        body["audio-token"].as_str().unwrap(),
    );
    assert_eq!(
        response.text(),
        format!(r#"{{"token":"{api}","audio-token":"{audio}"}}"#)
    );
    assert_eq!(
        stored_tokens().await,
        [stored(api, "*"), stored(audio, "audio")]
    );
    assert!(!one_time_token_file("valid").await.exists());

    let key = format!("app.composite-tokens.{api}");
    assert_eq!(
        std::fs::read_to_string(cache_file(&key)).unwrap(),
        format!("9999999999s:{}:\"{audio}\";", audio.len())
    );

    let again = login(&app, json!({ "token": "valid" })).await;
    assert_exception(&again, 401, INVALID_CREDENTIALS);

    let bearer = format!("Bearer {api}");
    app.get("/api/me/passkeys")
        .header("Authorization", &bearer)
        .await
        .assert_status(200);
    app.delete("/api/me")
        .header("Authorization", &bearer)
        .await
        .assert_status(204);
    assert!(stored_tokens().await.is_empty());
}

#[laravel::test(app = create)]
async fn a_token_that_is_missing_unknown_expired_or_unreadable_is_refused(app: Application) {
    seed_user().await;
    issue_token("expired", 1, 1_700_000_000).await;
    cache_value("unreadable", "not encrypted", FAR_FUTURE).await;

    for body in [
        json!({}),
        json!({ "token": null }),
        json!({ "token": "unknown" }),
        json!({ "token": "nul\u{0}byte" }),
        json!({ "token": "expired" }),
        json!({ "token": "unreadable" }),
    ] {
        assert_exception(&login(&app, body).await, 401, INVALID_CREDENTIALS);
    }

    assert!(one_time_token_file("unreadable").await.exists());
    assert!(stored_tokens().await.is_empty());
}

#[laravel::test(app = create)]
async fn a_scalar_token_is_converted_to_a_string_and_an_array_fails(app: Application) {
    seed_user().await;
    issue_token("1234", 1, FAR_FUTURE).await;

    for token in [json!(["1234"]), json!({ "0": "1234" }), json!([])] {
        assert_exception(
            &login(&app, json!({ "token": token })).await,
            500,
            "{\n    \"message\": \"Server Error\"\n}",
        );
    }
    login(&app, json!({ "token": 1234 }))
        .await
        .assert_status(200);
}

#[laravel::test(app = create)]
async fn a_user_pending_deletion_is_unauthenticated_and_spends_the_token(app: Application) {
    seed_user().await;
    db::query!("UPDATE users SET deletion_requested_at = now() WHERE id = 1")
        .update()
        .await
        .unwrap();
    issue_token("pending", 1, FAR_FUTURE).await;

    let response = login(&app, json!({ "token": "pending" })).await;

    assert_exception(&response, 401, r#"{"error":"Unauthenticated."}"#);
    assert!(!one_time_token_file("pending").await.exists());
    assert!(stored_tokens().await.is_empty());
}

#[laravel::test(app = create)]
async fn a_token_of_a_deleted_user_is_not_found(app: Application) {
    issue_token("deleted", 99, FAR_FUTURE).await;

    let response = login(&app, json!({ "token": "deleted" })).await;

    assert_exception(
        &response,
        404,
        "{\n    \"message\": \"No query results for model [App\\\\Models\\\\User] 99\"\n}",
    );
}

#[laravel::test(app = create)]
async fn the_eleventh_request_in_a_minute_is_throttled(app: Application) {
    for _ in 0..10 {
        login(&app, json!({})).await.assert_status(401);
    }

    login(&app, json!({})).await.assert_status(429);
}
