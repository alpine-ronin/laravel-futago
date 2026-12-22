use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";
const HOST: &str = "127.0.0.1:8001";
const APP_KEY: &str = "base64:NObpYeJPZGYzFbO6ACVLDgnCiyMjW6xEnE2PpoezaOg=";
const OLD_KEY: &str = "b308bd03-b473-4c8c-b5ae-c44e25fbc4d4";

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("APP_KEY", APP_KEY), ("APP_PREVIOUS_KEYS", "")])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

fn create_with_previous_key() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_KEY", APP_KEY),
            (
                "APP_PREVIOUS_KEYS",
                "base64:CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=",
            ),
        ])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

/// Users 1 and 2 with this stored Subsonic API key and these preferences.
async fn seed_users(stored_key: Option<&str>, preferences: Option<&str>) {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    for (id, email) in [(1, "admin@koel.test"), (2, "other@koel.test")] {
        db::table("users")
            .insert(values! {
                id: id,
                name: "Flavio Raynor",
                email: email,
                preferences: preferences,
                public_id: format!("81c923bc-f3c1-4bf3-b0d4-85d5b015a22{id}"),
                subsonic_api_key: stored_key,
                organization_id: "01jf0000000000000000000000",
            })
            .await
            .unwrap();
    }
    app::testing::seed_sanctum_token(1).await.unwrap();
}

async fn regenerate(app: &Application) -> TestResponse {
    app.post("/api/me/subsonic-api-key/regenerate")
        .header("Host", HOST)
        .header("Authorization", TOKEN_USER_1)
        .await
}

#[derive(Debug, PartialEq, db::FromRow)]
struct StoredKey {
    subsonic_api_key: Option<String>,
    subsonic_api_key_hash: Option<String>,
    touched: bool,
}

async fn stored(user_id: i64) -> StoredKey {
    db::query!(
        "SELECT subsonic_api_key, subsonic_api_key_hash, updated_at IS NOT NULL AS touched \
         FROM users WHERE id = {user_id}"
    )
    .select_one_as::<StoredKey>()
    .await
    .unwrap()
    .unwrap()
}

fn untouched(key: Option<&str>) -> StoredKey {
    StoredKey {
        subsonic_api_key: key.map(str::to_owned),
        subsonic_api_key_hash: None,
        touched: false,
    }
}

async fn audit_count() -> i64 {
    db::query!("SELECT count(*) FROM audits")
        .select_one_as::<i64>()
        .await
        .unwrap()
        .unwrap()
}

/// `hash_hmac('sha256', $key, config('app.key'))`, whose key fits in one block.
fn expected_hash(key: &str) -> String {
    let pad = |byte: u8| {
        let mut block = [byte; 64];
        for (padded, key_byte) in block.iter_mut().zip(APP_KEY.bytes()) {
            *padded ^= key_byte;
        }
        block
    };
    let inner = Sha256::new()
        .chain_update(pad(0x36))
        .chain_update(key)
        .finalize();
    let outer = Sha256::new()
        .chain_update(pad(0x5c))
        .chain_update(inner)
        .finalize();
    outer.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn assert_server_error(response: &TestResponse) {
    response
        .assert_status(500)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
}

#[laravel::test(app = create)]
async fn store_rotates_the_key_and_answers_the_refreshed_user_resource(app: Application) {
    let old = laravel::crypt::encrypt_string(OLD_KEY).unwrap();
    seed_users(Some(&old), None).await;

    let response = regenerate(&app).await;

    response
        .assert_status(200)
        .assert_header("content-type", "application/json");
    let body: Value = serde_json::from_str(&response.text()).unwrap();
    let new_key = body["subsonic_api_key"].as_str().unwrap();
    assert_eq!(new_key.len(), 36);
    assert_ne!(new_key, OLD_KEY);

    let row = stored(1).await;
    let encrypted = row.subsonic_api_key.unwrap();
    assert_eq!(laravel::crypt::decrypt_string(&encrypted).unwrap(), new_key);
    assert_eq!(row.subsonic_api_key_hash, Some(expected_hash(new_key)));
    assert!(row.touched);
    assert_eq!(stored(2).await, untouched(Some(&old)));
    assert_eq!(audit_count().await, 0);

    let me = app
        .get("/api/me")
        .header("Host", HOST)
        .header("Authorization", TOKEN_USER_1)
        .await;
    assert_eq!(response.text(), me.text());
}

#[laravel::test(app = create)]
async fn store_gives_a_key_to_a_user_without_one(app: Application) {
    seed_users(None, None).await;

    regenerate(&app).await.assert_status(200);

    assert!(stored(1).await.subsonic_api_key.is_some());
}

#[laravel::test(app = create)]
async fn store_fails_on_an_unreadable_stored_key_without_saving(app: Application) {
    seed_users(Some("not-a-ciphertext"), None).await;

    assert_server_error(&regenerate(&app).await);

    assert_eq!(stored(1).await, untouched(Some("not-a-ciphertext")));
}

#[laravel::test(app = create_with_previous_key)]
async fn store_replaces_an_unreadable_stored_key_when_previous_keys_are_set(app: Application) {
    seed_users(Some("not-a-ciphertext"), None).await;

    regenerate(&app).await.assert_status(200);

    assert!(stored(1).await.touched);
}

#[laravel::test(app = create)]
async fn store_keeps_the_new_key_when_the_resource_fails(app: Application) {
    seed_users(None, Some(r#"{"repeat_mode":"SHUFFLE"}"#)).await;

    assert_server_error(&regenerate(&app).await);

    assert!(stored(1).await.subsonic_api_key.is_some());
}

#[laravel::test(app = create)]
async fn store_answers_a_guest_or_a_forged_token_with_401(app: Application) {
    seed_users(None, None).await;

    let guest = app
        .post("/api/me/subsonic-api-key/regenerate")
        .header("Host", HOST)
        .await;
    let forged = app
        .post("/api/me/subsonic-api-key/regenerate")
        .header("Host", HOST)
        .header("Authorization", "Bearer 1|futago-2")
        .await;

    for response in [guest, forged] {
        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert_eq!(stored(1).await, untouched(None));
}
