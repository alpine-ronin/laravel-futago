use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";
const HOST: &str = "127.0.0.1:8001";

const KEEP: &str =
    r#"{"id":"01KEEP","name":"Keep","preamp":1.5,"gains":[1,2,3,4,5,6,7,8,9,10.25]}"#;
const DROP: &str = r#"{"id":"01DROP","name":"Drop","preamp":0,"gains":[1,2,3,4,5,6,7,8,9,10]}"#;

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
async fn seed_users(preferences: Option<&str>) {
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

async fn destroy(app: &Application, id: &str) -> TestResponse {
    app.delete(format!("/api/me/equalizer-presets/{id}"))
        .header("Host", HOST)
        .header("User-Agent", "Futago")
        .header("Authorization", TOKEN_USER_1)
        .await
}

async fn stored_preferences(user_id: i64) -> String {
    db::query!("SELECT COALESCE(preferences, 'NULL') FROM users WHERE id = {user_id}")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap()
}

async fn audits() -> Vec<String> {
    db::query!(
        "SELECT concat_ws(' ', event, auditable_type, auditable_id, user_type, user_id, url, \
         user_agent, old_values, new_values) FROM audits ORDER BY id"
    )
    .select_as::<String>()
    .await
    .unwrap()
}

#[laravel::test(app = create)]
async fn destroy_removes_the_matching_preset_and_audits_the_change(app: Application) {
    let stored = format!(r#"{{"equalizer_presets":[{DROP},{KEEP}],"theme":"café/noir"}}"#);
    seed_users(Some(&stored)).await;

    let response = destroy(&app, "01DROP").await;

    response.assert_status(204);
    assert_eq!(response.text(), "");
    let saved = stored_preferences(1).await;
    assert!(saved.contains(&format!(r#""equalizer_presets":[{KEEP}],"#)));
    assert!(saved.contains(r#""theme":"caf\u00e9\/noir""#));
    assert!(saved.contains(r#""volume":7}"#));
    assert_eq!(stored_preferences(2).await, stored);

    let audits = audits().await;
    assert_eq!(audits.len(), 1);
    let values = audits[0]
        .strip_prefix(&format!(
            "updated App\\Models\\User 1 App\\Models\\User 1 \
             http://{HOST}/api/me/equalizer-presets/01DROP Futago "
        ))
        .unwrap();
    let values: Vec<Value> = serde_json::Deserializer::from_str(values)
        .into_iter::<Value>()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        values,
        [
            json!({ "preferences": stored }),
            json!({ "preferences": saved }),
        ],
    );
}

#[laravel::test(app = create)]
async fn destroy_keeps_every_preset_for_an_unknown_id(app: Application) {
    seed_users(Some(&format!(r#"{{"equalizer_presets":[{KEEP}]}}"#))).await;

    destroy(&app, "01keep").await.assert_status(204);
    let normalized = stored_preferences(1).await;
    assert!(normalized.contains(&format!(r#""equalizer_presets":[{KEEP}],"#)));
    assert_eq!(audits().await.len(), 1);

    destroy(&app, "01HUNKNOWN0000000000000000")
        .await
        .assert_status(204);
    assert_eq!(stored_preferences(1).await, normalized);
    assert_eq!(audits().await.len(), 1);
}

#[laravel::test(app = create)]
async fn destroy_decodes_the_id_and_stores_an_empty_list(app: Application) {
    let preset = DROP.replace("01DROP", "my preset");
    seed_users(Some(&format!(r#"{{"equalizer_presets":[{preset}]}}"#))).await;

    destroy(&app, "my%20preset").await.assert_status(204);

    let stored: Value = serde_json::from_str(&stored_preferences(1).await).unwrap();
    assert_eq!(stored["equalizer_presets"], json!([]));
}

#[laravel::test(app = create)]
async fn destroy_stores_the_defaults_of_a_user_without_preferences(app: Application) {
    seed_users(None).await;

    destroy(&app, "01DROP").await.assert_status(204);

    let stored: Value = serde_json::from_str(&stored_preferences(1).await).unwrap();
    assert_eq!(stored["equalizer_presets"], json!([]));
    assert_eq!(stored["theme"], "classic");
}

#[laravel::test(app = create)]
async fn destroy_keeps_the_service_tokens_encrypted(app: Application) {
    let session_key = laravel::crypt::encrypt_string("lastfm-secret").unwrap();
    let token = laravel::crypt::encrypt_string("listenbrainz-secret").unwrap();
    seed_users(Some(&format!(
        r#"{{"lastfm_session_key":"{session_key}","listenbrainz_token":"{token}"}}"#
    )))
    .await;

    destroy(&app, "01DROP").await.assert_status(204);

    let stored: Value = serde_json::from_str(&stored_preferences(1).await).unwrap();
    for (key, secret) in [
        ("lastfm_session_key", "lastfm-secret"),
        ("listenbrainz_token", "listenbrainz-secret"),
    ] {
        let encrypted = stored[key].as_str().unwrap();
        assert_eq!(laravel::crypt::decrypt_string(encrypted).unwrap(), secret);
    }
}

#[laravel::test(app = create)]
async fn destroy_fails_on_invalid_stored_preferences_without_saving(app: Application) {
    let stored = format!(r#"{{"repeat_mode":"SHUFFLE","equalizer_presets":[{DROP}]}}"#);
    seed_users(Some(&stored)).await;

    let response = destroy(&app, "01DROP").await;

    response
        .assert_status(500)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
    assert_eq!(stored_preferences(1).await, stored);
    assert!(audits().await.is_empty());
}

#[laravel::test(app = create)]
async fn destroy_answers_a_guest_or_a_forged_token_with_401(app: Application) {
    let stored = format!(r#"{{"equalizer_presets":[{DROP}]}}"#);
    seed_users(Some(&stored)).await;

    let guest = app
        .delete("/api/me/equalizer-presets/01DROP")
        .header("Host", HOST)
        .await;
    let forged = app
        .delete("/api/me/equalizer-presets/01DROP")
        .header("Host", HOST)
        .header("Authorization", "Bearer 1|futago-2")
        .await;

    for response in [guest, forged] {
        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert_eq!(stored_preferences(1).await, stored);
    assert!(audits().await.is_empty());
}
