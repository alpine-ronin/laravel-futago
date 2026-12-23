use std::path::PathBuf;
use std::sync::Once;

use futago_laravel::legacy_rate_limiter::sha1_hex;
use futago_laravel::legacy_session;
use laravel::db::{self, values};
use laravel::testing::prelude::*;
use sha2::{Digest, Sha256};

const APP_KEY: &str = "base64:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
const OLD_EMAIL: &str = "Old@koel.test";
const TOKEN: &str = "abcdefghijklmnopqrstuvwxyz012345";
const FAR_FUTURE: i64 = 9_000_000_000;
const INVALID_SIGNATURE: &str = "{\n    \"message\": \"Invalid signature.\"\n}";
const EMPTY_MESSAGE: &str = "{\n    \"message\": \"\"\n}";

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them. Tests share
/// this storage, so each one uses its own user id.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("confirm-email-change");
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

fn public_id(user_id: i64) -> String {
    format!("00000000-0000-4000-8000-{user_id:012}")
}

async fn seed_user(user_id: i64, email: &str, sso_provider: Option<&str>) {
    db::query!(
        "INSERT INTO organizations (id, name) VALUES ('01jf0000000000000000000000', 'Koel') \
         ON CONFLICT DO NOTHING"
    )
    .update()
    .await
    .unwrap();
    db::table("users")
        .insert(values! {
            id: user_id,
            name: "Flavio",
            email: email,
            password: "",
            public_id: public_id(user_id),
            organization_id: "01jf0000000000000000000000",
            sso_provider: sso_provider,
        })
        .await
        .unwrap();
}

async fn cache_file(user_id: i64) -> PathBuf {
    let plain_key = format!("koel-hash:latest email change request.{user_id}");
    let key = db::query!("SELECT md5({plain_key})")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap();
    let hash = sha1_hex(&key);
    let cache = legacy_session::config().unwrap().cache();
    cache.join(&hash[..2]).join(&hash[2..4]).join(hash)
}

/// What PHP's `Cache::put()` writes for the last link's token.
async fn cache_token(user_id: i64, token: &str, expiry: i64) {
    let file = cache_file(user_id).await;
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, format!("{expiry:010}s:{}:\"{token}\";", token.len())).unwrap();
}

fn fingerprint(email: &str) -> String {
    hex::encode(Sha256::digest(email.to_lowercase().as_bytes()))
}

fn sign(user_id: i64, query: &str) -> String {
    let url = format!("/api/email-change/confirm/{}?{query}", public_id(user_id));
    let signature = legacy_session::config().unwrap().url_signature(&url);
    format!("{url}&signature={signature}")
}

fn link(user_id: i64, encoded_email: &str) -> String {
    let current = fingerprint(OLD_EMAIL);
    sign(
        user_id,
        &format!("current={current}&email={encoded_email}&expires={FAR_FUTURE}&token={TOKEN}"),
    )
}

async fn email_of(user_id: i64) -> String {
    db::query!("SELECT email FROM users WHERE id = {user_id}")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap()
}

async fn audits() -> Vec<String> {
    db::query!(
        "SELECT concat_ws(' ', event, auditable_type, auditable_id, user_id, url, user_agent, \
         old_values, new_values) FROM audits ORDER BY id"
    )
    .select_as::<String>()
    .await
    .unwrap()
}

#[laravel::test(app = create)]
async fn the_link_changes_the_email_once_and_audits_it(app: Application) {
    seed_user(1, OLD_EMAIL, None).await;
    cache_token(1, TOKEN, FAR_FUTURE).await;
    let link = link(1, "new%40koel.test");

    let response = app
        .post(&link)
        .header("Host", "koel.test")
        .header("User-Agent", "Futago")
        .json(serde_json::json!({ "email": "unconfirmed@koel.test" }))
        .await;

    response.assert_status(204);
    assert_eq!(response.text(), "");
    assert_eq!(email_of(1).await, "new@koel.test");
    assert!(!cache_file(1).await.exists());

    let signature = link.split_once("&signature=").unwrap().1;
    assert_eq!(
        audits().await,
        [format!(
            "updated App\\Models\\User 1 http://koel.test/api/email-change/confirm/{}\
             ?current={}&email=new%40koel.test&expires={FAR_FUTURE}&signature={signature}\
             &token={TOKEN} Futago {{\"email\":\"Old@koel.test\"}} {{\"email\":\"new@koel.test\"}}",
            public_id(1),
            fingerprint(OLD_EMAIL),
        )]
    );

    let again = app.post(&link).await;
    again.assert_status(403);
    assert_eq!(again.text(), EMPTY_MESSAGE);
}

#[laravel::test(app = create)]
async fn a_missing_user_is_answered_before_the_signature(app: Application) {
    let response = app.post("/api/email-change/confirm/nobody").await;

    response
        .assert_status(404)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        "{\n    \"message\": \"No query results for model [App\\\\Models\\\\User] nobody\"\n}"
    );
}

#[laravel::test(app = create)]
async fn an_unsigned_tampered_or_expired_link_is_refused(app: Application) {
    seed_user(2, OLD_EMAIL, None).await;
    cache_token(2, TOKEN, FAR_FUTURE).await;
    let current = fingerprint(OLD_EMAIL);
    let expired = sign(
        2,
        &format!("current={current}&email=new%40koel.test&expires=1700000000&token={TOKEN}"),
    );
    let valid = link(2, "new%40koel.test");

    for url in [
        valid.split_once("&signature=").unwrap().0.to_owned(),
        valid.replace("new%40", "attacker%40"),
        format!("{valid}&extra=1"),
        expired,
    ] {
        let response = app.post(&url).await;

        response
            .assert_status(403)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), INVALID_SIGNATURE, "{url}");
    }
    assert_eq!(email_of(2).await, OLD_EMAIL);
}

#[laravel::test(app = create)]
async fn an_outdated_link_is_refused(app: Application) {
    seed_user(3, OLD_EMAIL, None).await;
    let link = link(3, "new%40koel.test");

    let without_token = app.post(&link).await;
    cache_token(3, TOKEN, 1_700_000_000).await;
    let with_expired_token = app.post(&link).await;
    cache_token(3, "another-token", FAR_FUTURE).await;
    let with_newer_token = app.post(&link).await;
    cache_token(3, TOKEN, FAR_FUTURE).await;
    db::query!("UPDATE users SET email = 'changed@koel.test' WHERE id = 3")
        .update()
        .await
        .unwrap();
    let after_a_change = app.post(&link).await;

    for response in [
        without_token,
        with_expired_token,
        with_newer_token,
        after_a_change,
    ] {
        response.assert_status(403);
        assert_eq!(response.text(), EMPTY_MESSAGE);
    }
    assert_eq!(email_of(3).await, "changed@koel.test");
    assert!(audits().await.is_empty());
}

#[laravel::test(app = create)]
async fn a_single_sign_on_user_is_refused(app: Application) {
    seed_user(4, OLD_EMAIL, Some("Google")).await;
    cache_token(4, TOKEN, FAR_FUTURE).await;

    let response = app.post(link(4, "new%40koel.test")).await;

    response.assert_status(403);
    assert_eq!(response.text(), EMPTY_MESSAGE);
    assert_eq!(email_of(4).await, OLD_EMAIL);
}

#[laravel::test(app = create)]
async fn an_address_taken_meanwhile_conflicts(app: Application) {
    seed_user(5, OLD_EMAIL, None).await;
    seed_user(6, "new@koel.test", None).await;
    cache_token(5, TOKEN, FAR_FUTURE).await;

    let response = app.post(link(5, "new%40koel.test")).await;

    response
        .assert_status(409)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), EMPTY_MESSAGE);
    assert_eq!(email_of(5).await, OLD_EMAIL);
    assert!(cache_file(5).await.exists());
}

#[laravel::test(app = create)]
async fn a_signed_link_is_validated_on_its_query_alone(app: Application) {
    seed_user(7, OLD_EMAIL, None).await;

    let missing = app
        .post(sign(7, &format!("expires={FAR_FUTURE}")))
        .json(serde_json::json!({ "email": "a@koel.test", "current": "a", "token": "a" }))
        .await;
    missing.assert_status(422);
    assert_eq!(
        missing.text(),
        r#"{"message":"The email field is required. (and 2 more errors)","errors":{"email":["The email field is required."],"current":["The current field is required."],"token":["The token field is required."]}}"#
    );

    let invalid = app.post(link(7, "foo")).await;
    invalid.assert_status(422);
    assert_eq!(
        invalid.text(),
        r#"{"message":"The email must be a valid email address.","errors":{"email":["The email must be a valid email address."]}}"#
    );
}

#[laravel::test(app = create)]
async fn the_eleventh_request_in_a_minute_is_throttled(app: Application) {
    for _ in 0..10 {
        app.post("/api/email-change/confirm/nobody")
            .await
            .assert_status(404);
    }

    app.post("/api/email-change/confirm/nobody")
        .await
        .assert_status(429);
}
