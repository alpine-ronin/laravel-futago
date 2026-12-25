use futago_laravel::php_page::assert_same;
use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const PATH: &str = "/api/lastfm/session-key";
const HOST: &str = "127.0.0.1:8001";
/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";
const KEY_REQUIRED: &str =
    include_str!("php/post-api-lastfm-session-key/req-c29cbf4e72c597bb.json.body");

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            (
                "APP_KEY",
                "base64:NObpYeJPZGYzFbO6ACVLDgnCiyMjW6xEnE2PpoezaOg=",
            ),
            ("TRANSCODE_BIT_RATE", ""),
            ("OUTPUT_BIT_RATE", "128"),
        ])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

/// Users 1 and 2 with these stored preferences and an unreadable Subsonic API key.
async fn seed_users(preferences: &str) {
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
                subsonic_api_key: "not-a-ciphertext",
                organization_id: "01jf0000000000000000000000",
            })
            .await
            .unwrap();
    }
    app::testing::seed_sanctum_token(1).await.unwrap();
}

async fn post(app: &Application, body: Value) -> TestResponse {
    app.post(PATH)
        .header("Host", HOST)
        .header("User-Agent", "")
        .header("Authorization", TOKEN_USER_1)
        .json(body)
        .await
}

/// A user's row as JSON, without the columns named in `except`.
async fn user_row(user_id: i64, except: &[&str]) -> Value {
    let row = db::query!("SELECT to_jsonb(users)::text FROM users WHERE id = {user_id}")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap();
    let mut row: Value = serde_json::from_str(&row).unwrap();
    for column in except {
        row.as_object_mut().unwrap().remove(*column).unwrap();
    }
    row
}

async fn audits() -> Vec<Value> {
    db::query!("SELECT to_jsonb(audits)::text FROM audits ORDER BY id")
        .select_as::<String>()
        .await
        .unwrap()
        .iter()
        .map(|audit| serde_json::from_str(audit).unwrap())
        .collect()
}

/// The encoded preferences with the encrypted session key replaced by `<key>`, and that key
/// decrypted.
fn split_session_key(preferences: &str) -> (String, String) {
    let decoded: Value = serde_json::from_str(preferences).unwrap();
    let encrypted = decoded["lastfm_session_key"].as_str().unwrap();
    // PHP escapes the slashes of the base64 text.
    let masked = preferences.replace(&encrypted.replace('/', "\\/"), "<key>");
    assert!(masked.contains(r#""lastfm_session_key":"<key>""#));

    (masked, laravel::crypt::decrypt_string(encrypted).unwrap())
}

/// PHP's encoded preferences, its session key replaced by `<key>`: only PHP's own key decrypts it.
fn php_preferences(probe: &Value) -> String {
    let preferences = probe["rows"]["rows/users/1/preferences"].as_str().unwrap();
    let decoded: Value = serde_json::from_str(preferences).unwrap();
    let encrypted = decoded["lastfm_session_key"].as_str().unwrap();
    preferences.replace(&encrypted.replace('/', "\\/"), "<key>")
}

#[laravel::test(app = create)]
async fn store_changes_the_same_cells_as_php(app: Application) {
    let probe: Value = serde_json::from_str(include_str!(
        "php/post-api-lastfm-session-key/req-bee4e9fde4b80de1.json"
    ))
    .unwrap();
    let old_key = laravel::crypt::encrypt_string("old-key").unwrap();
    let stored = format!(r#"{{"lastfm_session_key":"{old_key}"}}"#);
    seed_users(&stored).await;
    let user_before = user_row(1, &["preferences", "updated_at"]).await;
    let other_before = user_row(2, &[]).await;

    let response = post(&app, json!({ "key": " new-key " })).await;

    response.assert_status(204);
    assert_same(
        &response.text(),
        include_str!("php/post-api-lastfm-session-key/req-bee4e9fde4b80de1.txt"),
    );

    assert_eq!(
        user_row(1, &["preferences", "updated_at"]).await,
        user_before
    );
    assert_eq!(user_row(2, &[]).await, other_before);
    let user = user_row(1, &[]).await;
    assert!(user["updated_at"].is_string());
    let preferences = user["preferences"].as_str().unwrap();
    let (masked, session_key) = split_session_key(preferences);
    assert_eq!(masked, php_preferences(&probe));
    assert_eq!(session_key, "new-key");

    let audits = audits().await;
    assert_eq!(audits.len(), 1);
    let audit = &audits[0];
    for column in [
        "auditable_id",
        "auditable_type",
        "event",
        "tags",
        "url",
        "user_agent",
        "user_id",
        "user_type",
    ] {
        assert_eq!(
            audit[column],
            probe["rows"][format!("rows/audits/1/{column}")],
            "{column}"
        );
    }
    assert!(audit["ip_address"].is_string());
    assert!(audit["created_at"].is_string());
    assert_eq!(audit["updated_at"], audit["created_at"]);
    let values =
        |column: &str| -> Value { serde_json::from_str(audit[column].as_str().unwrap()).unwrap() };
    assert_eq!(values("old_values"), json!({ "preferences": stored }));
    assert_eq!(values("new_values"), json!({ "preferences": preferences }));
}

#[laravel::test(app = create)]
async fn store_casts_a_scalar_key_to_a_string(app: Application) {
    seed_users("{}").await;

    for (key, expected) in [
        (json!("0"), "0"),
        (json!(12), "12"),
        (json!(1.5), "1.5"),
        (json!(true), "1"),
        (json!(false), ""),
    ] {
        post(&app, json!({ "key": key })).await.assert_status(204);

        let user = user_row(1, &[]).await;
        let (_, session_key) = split_session_key(user["preferences"].as_str().unwrap());
        assert_eq!(session_key, expected);
    }
}

#[laravel::test(app = create)]
async fn store_reads_the_key_of_a_form_or_the_query_string(app: Application) {
    seed_users("{}").await;

    app.post(PATH)
        .header("Authorization", TOKEN_USER_1)
        .form([("key", "form-key")])
        .await
        .assert_status(204);
    let user = user_row(1, &[]).await;
    let (_, session_key) = split_session_key(user["preferences"].as_str().unwrap());
    assert_eq!(session_key, "form-key");

    app.post(format!("{PATH}?key=query-key"))
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(204);
    let user = user_row(1, &[]).await;
    let (_, session_key) = split_session_key(user["preferences"].as_str().unwrap());
    assert_eq!(session_key, "query-key");
}

#[laravel::test(app = create)]
async fn store_requires_a_key(app: Application) {
    seed_users("{}").await;
    let before = user_row(1, &[]).await;

    for body in [
        json!({}),
        json!({ "key": null }),
        json!({ "key": "  " }),
        json!({ "key": [] }),
        json!({ "key": {} }),
    ] {
        let response = post(&app, body).await;

        response
            .assert_status(422)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), KEY_REQUIRED);
    }

    let response = app
        .post(format!("{PATH}?futago_corpus_variant=1"))
        .header("Host", HOST)
        .header("Authorization", TOKEN_USER_1)
        .await;
    response.assert_status(422);
    assert_eq!(
        response.text(),
        include_str!("php/post-api-lastfm-session-key/req-7385d703d0ac402c.json.body")
    );

    assert_eq!(user_row(1, &[]).await, before);
    assert!(audits().await.is_empty());
}

#[laravel::test(app = create)]
async fn store_fails_on_an_array_key_without_saving(app: Application) {
    seed_users("{}").await;
    let before = user_row(1, &[]).await;

    let form = app
        .post(PATH)
        .header("Authorization", TOKEN_USER_1)
        .form([("key[]", "a")])
        .await;
    for response in [
        post(&app, json!({ "key": ["a"] })).await,
        post(&app, json!({ "key": [null] })).await,
        post(&app, json!({ "key": { "a": "b" } })).await,
        form,
    ] {
        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
    }

    assert_eq!(user_row(1, &[]).await, before);
    assert!(audits().await.is_empty());
}

#[laravel::test(app = create)]
async fn store_fails_on_invalid_stored_preferences_without_saving(app: Application) {
    seed_users(r#"{"repeat_mode":"SHUFFLE"}"#).await;
    let before = user_row(1, &[]).await;

    let response = post(&app, json!({ "key": "new-key" })).await;

    response.assert_status(500);
    assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
    assert_eq!(user_row(1, &[]).await, before);
    assert!(audits().await.is_empty());
}

#[laravel::test(app = create)]
async fn store_answers_a_guest_or_a_forged_token_with_401(app: Application) {
    seed_users("{}").await;
    let before = user_row(1, &[]).await;

    let guest = app
        .post(PATH)
        .header("Host", HOST)
        .json(json!({ "key": "new-key" }))
        .await;
    let forged = app
        .post(PATH)
        .header("Host", HOST)
        .header("Authorization", "Bearer 1|futago-2")
        .json(json!({}))
        .await;

    for response in [guest, forged] {
        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(
            response.text(),
            include_str!("php/post-api-lastfm-session-key/req-4c0caa5fa9649ba3.json.body")
        );
    }
    assert_eq!(user_row(1, &[]).await, before);
    assert!(audits().await.is_empty());
}
