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
const EMAIL: &str = "flavio@koel.test";
const PASSWORD: &str = " secret ";
const INVALID_CREDENTIALS: &str = "{\n    \"message\": \"Invalid credentials\"\n}";

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them. Tests share
/// this storage.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("login-with-credentials");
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
    create_with_envs(&[])
}

fn create_with_five_rounds() -> Application {
    create_with_envs(&[("BCRYPT_ROUNDS", "5")])
}

/// `for_testing` sets `BCRYPT_ROUNDS`; a blank value counts as unset.
fn create_without_rounds() -> Application {
    create_with_envs(&[("BCRYPT_ROUNDS", "")])
}

fn create_with_envs(envs: &[(&'static str, &'static str)]) -> Application {
    use_test_php_storage();
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("APP_KEY", APP_KEY)])
        .with_envs(envs.iter().copied())
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

async fn seed_user(password: Option<&str>) {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    db::table("users")
        .insert(values! {
            id: 1,
            name: "Flavio",
            email: EMAIL,
            password: password,
            organization_id: "01jf0000000000000000000000",
        })
        .await
        .unwrap();
}

async fn hashed(password: &str) -> String {
    laravel::hash::make(password).await.unwrap().into_string()
}

async fn stored_password() -> String {
    db::query!("SELECT password FROM users WHERE id = 1")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap()
}

async fn mark_user(column: &str) {
    let marked = match column {
        "two_factor" => db::query!("UPDATE users SET two_factor_confirmed_at = now()"),
        _ => db::query!("UPDATE users SET deletion_requested_at = now()"),
    };
    marked.update().await.unwrap();
}

fn cache_file(key: &str) -> PathBuf {
    let hash = sha1_hex(key);
    let cache = legacy_session::config().unwrap().cache();
    cache.join(&hash[..2]).join(&hash[2..4]).join(hash)
}

async fn md5(text: &str) -> String {
    db::query!("SELECT md5({text})")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap()
}

async fn login(app: &Application, password: Value) -> TestResponse {
    app.post("/api/me")
        .json(json!({ "email": EMAIL, "password": password }))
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

async fn audits() -> Vec<String> {
    db::query!(
        "SELECT concat_ws(' ', event, auditable_type, auditable_id, coalesce(user_id::text, '-'), \
         url, user_agent, old_values, new_values) FROM audits ORDER BY id"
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

fn assert_exact(response: &TestResponse, status: u16, body: &str) {
    response
        .assert_status(status)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), body);
}

#[laravel::test(app = create)]
async fn valid_credentials_answer_the_api_and_audio_tokens(app: Application) {
    seed_user(Some(&hashed(PASSWORD).await)).await;

    let response = login(&app, json!(PASSWORD)).await;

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

    app.delete("/api/me")
        .header("Authorization", format!("Bearer {api}"))
        .await
        .assert_status(204);
    assert!(stored_tokens().await.is_empty());
}

#[laravel::test(app = create)]
async fn a_form_logs_in_too(app: Application) {
    seed_user(Some(&hashed(PASSWORD).await)).await;

    app.post("/api/me")
        .form([("email", " flavio@koel.test "), ("password", PASSWORD)])
        .await
        .assert_status(200);
}

#[laravel::test(app = create)]
async fn wrong_credentials_are_refused(app: Application) {
    seed_user(Some(&hashed(PASSWORD).await)).await;

    assert_exact(
        &login(&app, json!("secret")).await,
        401,
        INVALID_CREDENTIALS,
    );
    let unknown = app
        .post("/api/me")
        .json(json!({ "email": "nobody@koel.test", "password": PASSWORD }))
        .await;
    assert_exact(&unknown, 401, INVALID_CREDENTIALS);

    for unusable in [None, Some(""), Some("plain")] {
        db::query!("UPDATE users SET password = {unusable} WHERE id = 1")
            .update()
            .await
            .unwrap();
        assert_exact(&login(&app, json!("plain")).await, 401, INVALID_CREDENTIALS);
    }
    assert!(stored_tokens().await.is_empty());
}

#[laravel::test(app = create)]
async fn invalid_fields_answer_phps_validation_errors(app: Application) {
    for (body, expected) in [
        (
            json!({}),
            r#"{"message":"The email field is required. (and 1 more error)","errors":{"email":["The email field is required."],"password":["The password field is required."]}}"#,
        ),
        (
            json!({ "email": [EMAIL], "password": "  " }),
            r#"{"message":"The email must be a valid email address. (and 1 more error)","errors":{"email":["The email must be a valid email address."],"password":["The password field is required."]}}"#,
        ),
        (
            json!({ "email": "flavio", "password": PASSWORD }),
            r#"{"message":"The email must be a valid email address.","errors":{"email":["The email must be a valid email address."]}}"#,
        ),
    ] {
        assert_exact(&app.post("/api/me").json(body).await, 422, expected);
    }
}

#[laravel::test(app = create)]
async fn a_scalar_password_is_converted_to_a_string_and_an_array_fails(app: Application) {
    seed_user(Some(&hashed("1234").await)).await;

    login(&app, json!(1234)).await.assert_status(200);
    assert_exact(
        &login(&app, json!(["1234"])).await,
        500,
        "{\n    \"message\": \"Server Error\"\n}",
    );
}

#[laravel::test(app = create)]
async fn a_user_with_two_factor_gets_a_login_token_php_can_read(app: Application) {
    seed_user(Some(&hashed(PASSWORD).await)).await;
    mark_user("two_factor").await;
    mark_user("deletion").await;

    let response = login(&app, json!(PASSWORD)).await;

    let body: Value = serde_json::from_str(&response.text()).unwrap();
    let token = body["login_token"].as_str().unwrap();
    assert_eq!(token.len(), 32);
    assert_exact(
        &response,
        200,
        &format!(r#"{{"two_factor":true,"login_token":"{token}"}}"#),
    );
    assert!(stored_tokens().await.is_empty());

    let key = md5(&format!("koel-hash:two-factor login token.{token}")).await;
    let contents = std::fs::read_to_string(cache_file(&key)).unwrap();
    let (expiry, value) = contents.split_at(10);
    let remaining = expiry.parse::<i64>().unwrap() - laravel::now().timestamp().as_second();
    assert!((290..=300).contains(&remaining));
    let encrypted = value.split('"').nth(1).unwrap();
    assert_eq!(value, format!("s:{}:\"{encrypted}\";", encrypted.len()));
    assert_eq!(
        legacy_session::config().unwrap().decrypt(encrypted),
        Some(b"i:1;".to_vec())
    );
}

#[laravel::test(app = create)]
async fn a_user_pending_deletion_is_unauthenticated(app: Application) {
    seed_user(Some(&hashed(PASSWORD).await)).await;
    mark_user("deletion").await;

    let response = login(&app, json!(PASSWORD)).await;

    assert_exact(&response, 401, r#"{"error":"Unauthenticated."}"#);
    assert!(stored_tokens().await.is_empty());
}

#[laravel::test(app = create_with_five_rounds)]
async fn an_outdated_hash_is_replaced_and_cancels_the_pending_email_change(app: Application) {
    let current = hashed(PASSWORD).await;
    assert!(current.starts_with("$2y$05$"));
    let outdated = current.replacen("$2y$", "$2b$", 1);
    seed_user(Some(&outdated)).await;
    let email_change = cache_file(&md5("koel-hash:latest email change request.1").await);
    std::fs::create_dir_all(email_change.parent().unwrap()).unwrap();
    std::fs::write(&email_change, "9999999999s:5:\"token\";").unwrap();

    app.post("/api/me")
        .header("Host", "koel.test")
        .header("User-Agent", "Futago")
        .json(json!({ "email": EMAIL, "password": PASSWORD }))
        .await
        .assert_status(200);

    let rehashed = stored_password().await;
    assert!(rehashed.starts_with("$2y$05$"));
    assert!(laravel::hash::check(PASSWORD, &rehashed).await);
    assert!(!email_change.exists());
    let audit = "updated App\\Models\\User 1 - http://koel.test/api/me Futago [] []";
    assert_eq!(audits().await, [audit]);

    login(&app, json!(PASSWORD)).await.assert_status(200);
    assert_eq!(stored_password().await, rehashed);
    assert_eq!(audits().await, [audit]);
}

#[laravel::test(app = create_with_five_rounds)]
async fn a_long_password_is_rehashed_from_its_first_72_bytes(app: Application) {
    let long = "a".repeat(80);
    let outdated = hashed(&long[..72]).await.replacen("$2y$", "$2b$", 1);
    seed_user(Some(&outdated)).await;

    login(&app, json!(long)).await.assert_status(200);

    assert!(stored_password().await.starts_with("$2y$05$"));
}

#[laravel::test(app = create_without_rounds)]
async fn a_hash_with_phps_default_rounds_is_kept(app: Application) {
    // PHP's `password_hash('password', PASSWORD_BCRYPT, ['cost' => 10])`.
    let php_hash = "$2y$10$92IXUNpkjO0rOQ5byMi.Ye4oKoEa3Ro9llC/.og/at2.uheWG/igi";
    seed_user(Some(php_hash)).await;

    login(&app, json!("password")).await.assert_status(200);

    assert_eq!(stored_password().await, php_hash);
    assert!(audits().await.is_empty());
}

#[laravel::test(app = create)]
async fn the_eleventh_request_in_a_minute_is_throttled(app: Application) {
    for _ in 0..10 {
        app.post("/api/me").json(json!({})).await.assert_status(422);
    }

    app.post("/api/me").json(json!({})).await.assert_status(429);
}
