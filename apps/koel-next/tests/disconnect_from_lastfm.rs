use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::Value;

/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";
const HOST: &str = "127.0.0.1:8001";

/// `json_encode($user->preferences->toArray())` of a user who only chose a theme.
const DISCONNECTED: &str = concat!(
    r#"{"active_extra_panel_tab":null,"albums_favorites_only":false,"albums_sort_field":"name","#,
    r#""albums_sort_order":"asc","albums_view_mode":"grid","artists_favorites_only":false,"#,
    r#""artists_sort_field":"name","artists_sort_order":"asc","artists_view_mode":"grid","#,
    r#""confirm_before_closing":false,"continuous_playback":false,"crossfade_duration":0,"#,
    r#""current_equalizer_preset":{"id":null,"name":"Default","preamp":0,"#,
    r#""gains":[0,0,0,0,0,0,0,0,0,0]},"detect_duplicate_uploads":true,"equalizer_presets":[],"#,
    r#""genres_sort_field":"name","genres_sort_order":"asc","home_blocks_order":[],"#,
    r#""include_public_media":true,"lastfm_session_key":null,"listenbrainz_token":null,"#,
    r#""lyrics_zoom_level":1,"make_uploads_public":false,"music_playback_speed":1.25,"#,
    r#""normalize_volume":true,"podcast_playback_speed":1,"podcasts_favorites_only":false,"#,
    r#""podcasts_sort_field":"title","podcasts_sort_order":"asc","#,
    r#""radio_stations_favorites_only":false,"radio_stations_sort_field":"name","#,
    r#""radio_stations_sort_order":"asc","radio_stations_view_mode":"grid","#,
    r#""repeat_mode":"NO_REPEAT","show_album_art_overlay":true,"#,
    r#""show_now_playing_notification":true,"show_waveform":true,"#,
    r#""stream_lossless_when_supported":true,"support_bar_no_bugging":false,"#,
    r#""theme":"caf\u00e9\/noir","transcode_on_mobile":true,"transcode_quality":128,"#,
    r#""visualizer":"default","volume":7}"#,
);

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

/// User 1 with these stored preferences and an unreadable Subsonic API key, and user 2.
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

async fn disconnect(app: &Application) -> TestResponse {
    app.delete("/api/lastfm/disconnect")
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

async fn is_touched(user_id: i64) -> bool {
    db::query!("SELECT updated_at IS NOT NULL FROM users WHERE id = {user_id}")
        .select_one_as::<bool>()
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
async fn destroy_clears_the_session_key_and_audits_the_normalized_preferences(app: Application) {
    let session_key = laravel::crypt::encrypt_string("18pyrbgDZNgC7gwL").unwrap();
    let stored = format!(
        r#"{{"lastfm_session_key":"{session_key}","theme":"café/noir","music_playback_speed":"1.25","unknown":1}}"#
    );
    seed_users(Some(&stored)).await;

    let response = disconnect(&app).await;

    response.assert_status(204);
    assert_eq!(response.text(), "");
    assert_eq!(stored_preferences(1).await, DISCONNECTED);
    assert!(is_touched(1).await);
    assert_eq!(stored_preferences(2).await, stored);
    assert!(!is_touched(2).await);

    let audits = audits().await;
    assert_eq!(audits.len(), 1);
    let values = audits[0]
        .strip_prefix(&format!(
            "updated App\\Models\\User 1 App\\Models\\User 1 \
             http://{HOST}/api/lastfm/disconnect Futago "
        ))
        .unwrap();
    assert!(values.is_ascii());
    let values: Vec<Value> = serde_json::Deserializer::from_str(values)
        .into_iter::<Value>()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        values,
        [
            serde_json::json!({ "preferences": stored }),
            serde_json::json!({ "preferences": DISCONNECTED }),
        ],
    );
}

#[laravel::test(app = create)]
async fn destroy_writes_nothing_when_the_preferences_do_not_change(app: Application) {
    seed_users(Some(DISCONNECTED)).await;

    disconnect(&app).await.assert_status(204);

    assert_eq!(stored_preferences(1).await, DISCONNECTED);
    assert!(!is_touched(1).await);
    assert!(audits().await.is_empty());
}

#[laravel::test(app = create)]
async fn destroy_keeps_the_listenbrainz_token_encrypted(app: Application) {
    let token = laravel::crypt::encrypt_string("listenbrainz-secret").unwrap();
    seed_users(Some(&format!(r#"{{"listenbrainz_token":"{token}"}}"#))).await;

    disconnect(&app).await.assert_status(204);

    let stored: Value = serde_json::from_str(&stored_preferences(1).await).unwrap();
    let encrypted = stored["listenbrainz_token"].as_str().unwrap();
    assert_eq!(
        laravel::crypt::decrypt_string(encrypted).unwrap(),
        "listenbrainz-secret"
    );
    assert!(stored["lastfm_session_key"].is_null());
}

#[laravel::test(app = create)]
async fn destroy_stores_the_defaults_of_a_user_without_preferences(app: Application) {
    seed_users(None).await;

    disconnect(&app).await.assert_status(204);

    let stored: Value = serde_json::from_str(&stored_preferences(1).await).unwrap();
    assert_eq!(stored["theme"], "classic");
    assert!(stored["lastfm_session_key"].is_null());
    let audits = audits().await;
    assert_eq!(audits.len(), 1);
    assert!(audits[0].contains(r#" {"preferences":null} {"preferences":"{"#));
}

#[laravel::test(app = create)]
async fn destroy_fails_on_invalid_stored_preferences_without_saving(app: Application) {
    let stored = r#"{"repeat_mode":"SHUFFLE"}"#;
    seed_users(Some(stored)).await;

    let response = disconnect(&app).await;

    response
        .assert_status(500)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
    assert_eq!(stored_preferences(1).await, stored);
    assert!(audits().await.is_empty());
}

#[laravel::test(app = create)]
async fn destroy_answers_a_guest_or_a_forged_token_with_401(app: Application) {
    seed_users(Some(DISCONNECTED)).await;

    let guest = app
        .delete("/api/lastfm/disconnect")
        .header("Host", HOST)
        .await;
    let forged = app
        .delete("/api/lastfm/disconnect")
        .header("Host", HOST)
        .header("Authorization", "Bearer 1|futago-2")
        .await;

    for response in [guest, forged] {
        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert!(!is_touched(1).await);
    assert!(audits().await.is_empty());
}
