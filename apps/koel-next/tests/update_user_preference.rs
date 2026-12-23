use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";
const HOST: &str = "127.0.0.1:8001";

const NOT_CUSTOMIZABLE: &str = r#"{"message":"Invalid or uncustomizable user preference key.","errors":{"key":["Invalid or uncustomizable user preference key."]}}"#;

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

async fn update(app: &Application, input: Value) -> TestResponse {
    app.patch("/api/me/preferences")
        .header("Host", HOST)
        .header("User-Agent", "Futago")
        .header("Authorization", TOKEN_USER_1)
        .json(&input)
        .await
}

async fn stored_preferences(user_id: i64) -> String {
    db::query!("SELECT COALESCE(preferences, 'NULL') FROM users WHERE id = {user_id}")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap()
}

async fn stored_preference(key: &str) -> Value {
    let stored: Value = serde_json::from_str(&stored_preferences(1).await).unwrap();
    stored[key].clone()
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
async fn update_saves_the_preference_and_audits_the_change(app: Application) {
    let stored = r#"{"theme":"café/noir","volume":5}"#;
    seed_users(Some(stored)).await;

    let response = update(&app, json!({ "key": "volume", "value": 3 })).await;

    response.assert_status(204);
    assert_eq!(response.text(), "");
    let saved = stored_preferences(1).await;
    assert!(saved.starts_with(r#"{"active_extra_panel_tab":null,"#));
    assert!(saved.contains(r#""theme":"caf\u00e9\/noir""#));
    assert!(saved.ends_with(r#""visualizer":"default","volume":3}"#));
    assert_eq!(stored_preferences(2).await, stored);

    let audits = audits().await;
    assert_eq!(audits.len(), 1);
    let values = audits[0]
        .strip_prefix(&format!(
            "updated App\\Models\\User 1 App\\Models\\User 1 \
             http://{HOST}/api/me/preferences Futago "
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
async fn update_saves_nothing_when_the_preference_is_unchanged(app: Application) {
    seed_users(None).await;

    for _ in 0..2 {
        update(&app, json!({ "key": "volume", "value": 3 }))
            .await
            .assert_status(204);
    }

    assert_eq!(audits().await.len(), 1);
}

#[laravel::test(app = create)]
async fn update_casts_the_value_like_php(app: Application) {
    seed_users(None).await;
    let preset = json!({ "id": "a", "name": "Rock", "preamp": "1.5", "gains": [1, 2, 3, 4, 5, 6, 7, 8, 9, "10"] });
    let cast_preset = json!({ "id": "a", "name": "Rock", "preamp": 1.5, "gains": [1, 2, 3, 4, 5, 6, 7, 8, 9, 10] });

    for (key, value, expected) in [
        ("show_waveform", json!("off"), json!(false)),
        ("continuous_playback", json!(" yes "), json!(true)),
        ("albums_view_mode", json!("thumbnails"), json!("grid")),
        ("albums_sort_order", json!("DESC"), json!("desc")),
        ("crossfade_duration", json!("15"), json!(15)),
        ("transcode_quality", json!(100), json!(128)),
        ("music_playback_speed", json!("1.25"), json!(1.25)),
        ("active_extra_panel_tab", json!("Lyrics"), json!("Lyrics")),
        ("home_blocks_order", json!(["b", 1, "a"]), json!(["b", "a"])),
        ("home_blocks_order", json!(["only"]), json!(["only"])),
        ("home_blocks_order", json!("only"), json!([])),
        ("current_equalizer_preset", preset, cast_preset),
        ("theme", json!({ "0": "a", "1": {} }), json!(["a", []])),
        ("theme", json!(" violet "), json!("violet")),
    ] {
        update(&app, json!({ "key": key, "value": value }))
            .await
            .assert_status(204);
        assert_eq!(stored_preference(key).await, expected, "{key}: {value}");
    }
}

#[laravel::test(app = create)]
async fn update_restores_the_default_without_a_value(app: Application) {
    for input in [
        json!({ "key": "theme" }),
        json!({ "key": "theme", "value": null }),
        json!({ "key": "theme", "value": " " }),
    ] {
        db::query!("TRUNCATE users, organizations, personal_access_tokens CASCADE")
            .update()
            .await
            .unwrap();
        seed_users(Some(r#"{"theme":"violet"}"#)).await;

        update(&app, input).await.assert_status(204);

        assert_eq!(stored_preference("theme").await, "classic");
    }
}

#[laravel::test(app = create)]
async fn update_reads_form_input(app: Application) {
    seed_users(None).await;

    app.patch("/api/me/preferences")
        .header("Host", HOST)
        .header("Authorization", TOKEN_USER_1)
        .form([
            ("key", "home_blocks_order"),
            ("value[]", "b"),
            ("value[]", "a"),
        ])
        .await
        .assert_status(204);

    assert_eq!(
        stored_preference("home_blocks_order").await,
        json!(["b", "a"])
    );
}

#[laravel::test(app = create)]
async fn update_keeps_the_service_tokens_encrypted(app: Application) {
    let session_key = laravel::crypt::encrypt_string("lastfm-secret").unwrap();
    seed_users(Some(&format!(
        r#"{{"lastfm_session_key":"{session_key}"}}"#
    )))
    .await;

    update(&app, json!({ "key": "volume", "value": 3 }))
        .await
        .assert_status(204);

    let encrypted = stored_preference("lastfm_session_key").await;
    assert_eq!(
        laravel::crypt::decrypt_string(encrypted.as_str().unwrap()).unwrap(),
        "lastfm-secret"
    );
}

#[laravel::test(app = create)]
async fn update_refuses_an_unknown_or_uncustomizable_key(app: Application) {
    // Invalid stored preferences don't matter before the key is valid.
    let stored = r#"{"repeat_mode":"SHUFFLE"}"#;
    seed_users(Some(stored)).await;

    for key in [
        "fake_extension",
        "Volume",
        "equalizer",
        "equalizer_presets",
        "lastfm_session_key",
        "listenbrainz_token",
    ] {
        let response = update(&app, json!({ "key": key, "value": false })).await;

        response
            .assert_status(422)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), NOT_CUSTOMIZABLE, "{key}");
    }
    assert_eq!(stored_preferences(1).await, stored);
}

#[laravel::test(app = create)]
async fn update_validates_the_key(app: Application) {
    seed_users(None).await;

    for input in [
        json!({ "value": 3 }),
        json!({ "key": null }),
        json!({ "key": "  " }),
        json!({ "key": [] }),
    ] {
        let response = update(&app, input).await;
        response.assert_status(422);
        assert_eq!(
            response.text(),
            r#"{"message":"The key field is required.","errors":{"key":["The key field is required."]}}"#
        );
    }
    for key in [json!(1), json!(false)] {
        let response = update(&app, json!({ "key": key })).await;
        response.assert_status(422);
        assert_eq!(
            response.text(),
            r#"{"message":"The key must be a string. (and 1 more error)","errors":{"key":["The key must be a string.","Invalid or uncustomizable user preference key."]}}"#
        );
    }
    update(&app, json!({ "key": ["volume"], "value": 3 }))
        .await
        .assert_status(500);
    assert_eq!(stored_preferences(1).await, "NULL");
}

#[laravel::test(app = create)]
async fn update_fails_on_a_value_the_preference_refuses(app: Application) {
    seed_users(None).await;

    for (key, value) in [
        ("repeat_mode", json!("SHUFFLE")),
        ("crossfade_duration", json!(16)),
        ("podcast_playback_speed", json!(3)),
        ("albums_sort_order", json!(["asc"])),
    ] {
        let response = update(&app, json!({ "key": key, "value": value })).await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
    }
    assert_eq!(stored_preferences(1).await, "NULL");
    assert!(audits().await.is_empty());
}

#[laravel::test(app = create)]
async fn update_fails_on_invalid_stored_preferences_even_for_that_key(app: Application) {
    let stored = r#"{"repeat_mode":"SHUFFLE"}"#;
    seed_users(Some(stored)).await;

    update(&app, json!({ "key": "repeat_mode", "value": "REPEAT_ALL" }))
        .await
        .assert_status(500);

    assert_eq!(stored_preferences(1).await, stored);
    assert!(audits().await.is_empty());
}

#[laravel::test(app = create)]
async fn update_answers_a_guest_or_a_forged_token_with_401(app: Application) {
    seed_users(None).await;
    let input = json!({ "key": "volume", "value": 3 });

    let guest = app
        .patch("/api/me/preferences")
        .header("Host", HOST)
        .json(&input)
        .await;
    let forged = app
        .patch("/api/me/preferences")
        .header("Host", HOST)
        .header("Authorization", "Bearer 1|futago-2")
        .json(&input)
        .await;

    for response in [guest, forged] {
        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert_eq!(stored_preferences(1).await, "NULL");
}
