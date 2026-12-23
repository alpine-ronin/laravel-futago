use std::path::PathBuf;
use std::sync::Once;

use futago_laravel::legacy_rate_limiter::sha1_hex;
use futago_laravel::legacy_session;
use laravel::crypt::{decrypt_string, encrypt_string};
use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const APP_KEY: &str = "base64:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
const PATH: &str = "/api/me/two-factor-challenge";
const FAR_FUTURE: i64 = 9_000_000_000;

/// RFC 6238's test secret, whose password at `NOW` is `TOTP`.
const SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
const NOW: i64 = 1_234_567_890;
const TOTP: &str = "005924";

const RECOVERY_CODES: &str = r#"["AAAA BBBB","CCCC DDDD"]"#;

const INVALID_CREDENTIALS: &str = "{\n    \"message\": \"Invalid credentials\"\n}";
const SERVER_ERROR: &str = "{\n    \"message\": \"Server Error\"\n}";

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them. Tests share
/// this storage, so each one uses its own login tokens.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("two-factor-challenge");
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

/// User 1, with two-factor on, at `NOW`.
async fn seed_user(app: &Application) {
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
    set_two_factor(
        &encrypt_string(SECRET).unwrap(),
        &encrypt_string(RECOVERY_CODES).unwrap(),
    )
    .await;
    app.travel_to(Timestamp::from_second(NOW).unwrap());
}

async fn set_two_factor(secret: &str, codes: &str) {
    db::query!(
        "UPDATE users SET two_factor_secret = {secret}, two_factor_recovery_codes = {codes}, \
         two_factor_confirmed_at = now() WHERE id = 1"
    )
    .update()
    .await
    .unwrap();
}

async fn stored_recovery_codes() -> String {
    db::query!("SELECT two_factor_recovery_codes FROM users WHERE id = 1")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap()
}

fn cache_file(key: &str) -> PathBuf {
    let hash = sha1_hex(key);
    let cache = legacy_session::config().unwrap().cache();
    cache.join(&hash[..2]).join(&hash[2..4]).join(hash)
}

async fn login_token_file(token: &str) -> PathBuf {
    let plain_key = format!("koel-hash:two-factor login token.{token}");
    let key = db::query!("SELECT md5({plain_key})")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap();
    cache_file(&key)
}

/// What PHP's `Cache::set()` writes for a login token.
async fn cache_value(token: &str, value: &str, expiry: i64) {
    let file = login_token_file(token).await;
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, format!("{expiry:010}s:{}:\"{value}\";", value.len())).unwrap();
}

/// `AuthenticationService::generateTwoFactorLoginToken()`.
async fn issue_token(token: &str, user_id: i64, expiry: i64) {
    let encrypted = legacy_session::config()
        .unwrap()
        .encrypt(format!("i:{user_id};").as_bytes());
    cache_value(token, &encrypted, expiry).await;
}

async fn challenge(app: &Application, login_token: &str, code: &str) -> TestResponse {
    app.post(PATH)
        .header("Host", "koel.test")
        .header("User-Agent", "Futago")
        .json(json!({ "login_token": login_token, "code": code }))
        .await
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

/// How the database keeps the plain text token.
fn stored(token: &str, abilities: &str) -> String {
    let (id, plain_text) = token.split_once('|').unwrap();
    let hash = hex::encode(Sha256::digest(plain_text.as_bytes()));
    format!("{id} Koel [\"{abilities}\"] App\\Models\\User 1 {hash} t")
}

#[derive(db::FromRow)]
struct Audit {
    summary: String,
    old_values: String,
    new_values: String,
}

async fn audits() -> Vec<Audit> {
    db::query!(
        "SELECT concat_ws(' ', event, auditable_type, auditable_id, coalesce(user_id::text, '-'), \
         url, user_agent) AS summary, old_values, new_values FROM audits ORDER BY id"
    )
    .select_as::<Audit>()
    .await
    .unwrap()
}

fn assert_exact(response: &TestResponse, status: u16, body: &str) {
    response
        .assert_status(status)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), body);
}

#[laravel::test(app = create)]
async fn a_one_time_password_answers_the_api_and_audio_tokens_and_spends_the_login_token(
    app: Application,
) {
    seed_user(&app).await;
    issue_token("valid", 1, FAR_FUTURE).await;

    let response = challenge(&app, " valid ", &format!(" {TOTP} ")).await;

    let body: Value = serde_json::from_str(&response.text()).unwrap();
    let (api, audio) = (
        body["token"].as_str().unwrap(),
        body["audio-token"].as_str().unwrap(),
    );
    assert_exact(
        &response,
        200,
        &format!(r#"{{"token":"{api}","audio-token":"{audio}"}}"#),
    );
    assert_eq!(
        stored_tokens().await,
        [stored(api, "*"), stored(audio, "audio")]
    );
    assert_eq!(
        std::fs::read_to_string(cache_file(&format!("app.composite-tokens.{api}"))).unwrap(),
        format!("9999999999s:{}:\"{audio}\";", audio.len())
    );
    assert!(audits().await.is_empty());
    assert!(!login_token_file("valid").await.exists());

    let again = challenge(&app, "valid", TOTP).await;
    assert_exact(&again, 401, INVALID_CREDENTIALS);

    app.delete("/api/me")
        .header("Authorization", format!("Bearer {api}"))
        .await
        .assert_status(204);
    assert!(stored_tokens().await.is_empty());
}

#[laravel::test(app = create)]
async fn a_recovery_code_logs_in_once_and_its_removal_is_audited(app: Application) {
    seed_user(&app).await;
    let before = stored_recovery_codes().await;
    issue_token("recovery-1", 1, FAR_FUTURE).await;
    issue_token("recovery-2", 1, FAR_FUTURE).await;

    challenge(&app, "recovery-1", "CC CCDD\tDD")
        .await
        .assert_status(200);

    let after = stored_recovery_codes().await;
    assert_eq!(decrypt_string(&after).unwrap(), r#"["AAAA BBBB"]"#);
    let again = challenge(&app, "recovery-2", "CCCC DDDD").await;
    assert_exact(&again, 401, INVALID_CREDENTIALS);

    let audits = audits().await;
    assert_eq!(audits.len(), 1);
    assert_eq!(
        audits[0].summary,
        format!("updated App\\Models\\User 1 - http://koel.test{PATH} Futago"),
    );
    for (audited, codes) in [
        (&audits[0].old_values, before),
        (&audits[0].new_values, after),
    ] {
        assert_eq!(
            serde_json::from_str::<Value>(audited).unwrap(),
            json!({ "two_factor_recovery_codes": codes }),
        );
    }
}

#[laravel::test(app = create)]
async fn an_invalid_code_leaves_the_login_token_usable(app: Application) {
    seed_user(&app).await;
    issue_token("retried", 1, FAR_FUTURE).await;

    let response = challenge(&app, "retried", "000000").await;

    assert_exact(&response, 401, INVALID_CREDENTIALS);
    assert!(stored_tokens().await.is_empty());
    challenge(&app, "retried", TOTP).await.assert_status(200);
}

#[laravel::test(app = create)]
async fn an_unknown_expired_or_unreadable_login_token_is_refused(app: Application) {
    seed_user(&app).await;
    issue_token("expired", 1, NOW).await;
    cache_value("unreadable", "not encrypted", FAR_FUTURE).await;

    for token in ["unknown", "nul\u{0}byte", "expired", "unreadable"] {
        assert_exact(
            &challenge(&app, token, TOTP).await,
            401,
            INVALID_CREDENTIALS,
        );
    }
    assert!(stored_tokens().await.is_empty());
}

#[laravel::test(app = create)]
async fn invalid_fields_answer_phps_validation_errors(app: Application) {
    const BOTH_REQUIRED: &str = r#"{"message":"The login token field is required. (and 1 more error)","errors":{"login_token":["The login token field is required."],"code":["The code field is required."]}}"#;

    for (body, expected) in [
        (json!({}), BOTH_REQUIRED),
        (json!({ "login_token": "  ", "code": [] }), BOTH_REQUIRED),
        (
            json!({ "login_token": ["token"], "code": 5924 }),
            r#"{"message":"The login token must be a string. (and 1 more error)","errors":{"login_token":["The login token must be a string."],"code":["The code must be a string."]}}"#,
        ),
        (
            json!({ "login_token": "token", "code": null }),
            r#"{"message":"The code field is required.","errors":{"code":["The code field is required."]}}"#,
        ),
    ] {
        assert_exact(&app.post(PATH).json(body).await, 422, expected);
    }
}

#[laravel::test(app = create)]
async fn a_form_logs_in_too_but_not_with_an_array(app: Application) {
    seed_user(&app).await;
    issue_token("form", 1, FAR_FUTURE).await;

    let array = app
        .post(PATH)
        .form([("login_token", "form"), ("code[]", TOTP)])
        .await;
    assert_exact(
        &array,
        422,
        r#"{"message":"The code must be a string.","errors":{"code":["The code must be a string."]}}"#,
    );

    app.post(PATH)
        .form([("login_token", "form"), ("code", TOTP)])
        .await
        .assert_status(200);
}

#[laravel::test(app = create)]
async fn a_user_pending_deletion_is_unauthenticated_and_spends_the_login_token(app: Application) {
    seed_user(&app).await;
    db::query!("UPDATE users SET deletion_requested_at = now() WHERE id = 1")
        .update()
        .await
        .unwrap();
    issue_token("pending", 1, FAR_FUTURE).await;

    let refused = challenge(&app, "pending", "000000").await;
    assert_exact(&refused, 401, INVALID_CREDENTIALS);

    let response = challenge(&app, "pending", TOTP).await;
    assert_exact(&response, 401, r#"{"error":"Unauthenticated."}"#);
    assert!(!login_token_file("pending").await.exists());
    assert!(stored_tokens().await.is_empty());
}

#[laravel::test(app = create)]
async fn a_login_token_of_a_deleted_user_is_not_found(app: Application) {
    issue_token("deleted", 99, FAR_FUTURE).await;

    let response = challenge(&app, "deleted", TOTP).await;

    assert_exact(
        &response,
        404,
        "{\n    \"message\": \"No query results for model [App\\\\Models\\\\User] 99\"\n}",
    );
}

#[laravel::test(app = create)]
async fn an_unreadable_secret_fails_and_keeps_the_login_token(app: Application) {
    seed_user(&app).await;
    set_two_factor("unreadable", &encrypt_string(RECOVERY_CODES).unwrap()).await;
    issue_token("broken", 1, FAR_FUTURE).await;

    let response = challenge(&app, "broken", TOTP).await;

    assert_exact(&response, 500, SERVER_ERROR);
    assert!(login_token_file("broken").await.exists());
    assert!(stored_tokens().await.is_empty());
}

#[laravel::test(app = create)]
async fn the_eleventh_request_in_a_minute_is_throttled(app: Application) {
    for _ in 0..10 {
        app.post(PATH).json(json!({})).await.assert_status(422);
    }

    app.post(PATH).json(json!({})).await.assert_status(429);
}
