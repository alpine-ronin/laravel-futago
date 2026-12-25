use std::path::PathBuf;
use std::sync::Once;

use futago_laravel::legacy_rate_limiter::sha1_hex;
use futago_laravel::legacy_session;
use futago_laravel::php_page::assert_same;
use laravel::db::{self, values};
use laravel::http::client;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const APP_KEY: &str = "base64:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
const HOST: &str = "127.0.0.1:8001";
const FAR_FUTURE: i64 = 9_000_000_000;
const PREFERENCES: &str = r#"{"theme":"classic","volume":7}"#;

const INVALID_STATE: &str = include_str!("php/get-lastfm-callback/req-763a115a5c148d03.json.body");
const INVALID_TOKEN: &str = "{\n    \"message\": \"Invalid token key.\"\n}";
const SERVER_ERROR: &str = "{\n    \"message\": \"Server Error\"\n}";

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them. Tests share
/// this storage, so each one uses its own states.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("lastfm-callback");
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
        .with_envs([
            ("APP_KEY", APP_KEY),
            ("LASTFM_API_KEY", "foo"),
            ("LASTFM_API_SECRET", "bar"),
        ])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

/// Users 1 and 2 with these stored preferences, and user 1's bearer token.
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

async fn md5(text: &str) -> String {
    db::query!("SELECT md5({text})")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap()
}

/// What `LastfmService::getAuthorizationUrl()` has PHP's `Cache::put()` write for the state.
async fn issue_state(state: &str, user_id: i64, expiry: i64) -> PathBuf {
    let hash = sha1_hex(&md5(&format!("koel-hash:lastfm connect state.{state}")).await);
    let cache = legacy_session::config().unwrap().cache();
    let file = cache.join(&hash[..2]).join(&hash[2..4]).join(hash);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, format!("{expiry:010}i:{user_id};")).unwrap();
    file
}

fn fake_lastfm(session_key: Value) -> client::HttpFake {
    client::fake().with(
        "ws.audioscrobbler.com/*",
        json!({ "session": { "name": "flavio", "key": session_key } }),
    )
}

async fn get(app: &Application, target: &str) -> TestResponse {
    app.get(target)
        .header("Host", HOST)
        .header("User-Agent", "Futago")
        .await
}

fn assert_json(response: &TestResponse, status: u16, body: &str) {
    response
        .assert_status(status)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), body);
}

async fn stored_preferences(user_id: i64) -> String {
    db::query!("SELECT preferences FROM users WHERE id = {user_id}")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap()
}

async fn touched_users() -> Vec<i64> {
    db::query!("SELECT id::bigint FROM users WHERE updated_at IS NOT NULL ORDER BY id")
        .select_as::<i64>()
        .await
        .unwrap()
}

async fn audits() -> Vec<String> {
    db::query!(
        "SELECT concat_ws(' ', event, auditable_type, auditable_id, coalesce(user_type, '-'), \
         coalesce(user_id::text, '-'), url, user_agent) FROM audits ORDER BY id"
    )
    .select_as::<String>()
    .await
    .unwrap()
}

async fn assert_nothing_saved(preferences: &str) {
    assert_eq!(stored_preferences(1).await, preferences);
    assert_eq!(stored_preferences(2).await, preferences);
    assert!(touched_users().await.is_empty());
    assert!(audits().await.is_empty());
}

#[laravel::test(app = create)]
async fn missing_input_and_an_unknown_state_answer_like_php(app: Application) {
    seed_users(PREFERENCES).await;
    let http = client::fake();
    let required = include_str!("php/get-lastfm-callback/req-8de57be9ced3433c.json.body");

    for authorization in ["Bearer 1|futago-1", "Bearer 1|futago-2", ""] {
        for (target, status, body) in [
            ("/lastfm/callback", 422, required),
            ("/lastfm/callback?token=%20&state=", 422, required),
            (
                "/lastfm/callback?token=lastfm-token&state=unknown",
                403,
                INVALID_STATE,
            ),
        ] {
            let response = app
                .get(target)
                .header("Host", HOST)
                .header("Authorization", authorization)
                .await;
            assert_json(&response, status, body);
        }
    }

    let head = app
        .request(
            "HEAD".parse().expect("HEAD is a method"),
            "/lastfm/callback",
        )
        .header("Host", HOST)
        .header("Authorization", "Bearer 1|futago-1")
        .await;
    assert_json(
        &head,
        422,
        include_str!("php/get-lastfm-callback/req-5a6053b3d7a3484a.json.body"),
    );

    http.assert_nothing_sent();
    assert_nothing_saved(PREFERENCES).await;
}

#[laravel::test(app = create)]
async fn one_missing_field_is_reported_alone_and_keeps_the_state(app: Application) {
    seed_users(PREFERENCES).await;
    let state = issue_state("kept", 2, FAR_FUTURE).await;

    assert_json(
        &get(&app, "/lastfm/callback?state=kept").await,
        422,
        r#"{"message":"The token field is required.","errors":{"token":["The token field is required."]}}"#,
    );
    assert_json(
        &get(&app, "/lastfm/callback?token=lastfm-token").await,
        422,
        r#"{"message":"The state field is required.","errors":{"state":["The state field is required."]}}"#,
    );
    assert!(state.exists());
}

#[laravel::test(app = create)]
async fn the_session_key_goes_to_the_user_who_started_the_flow(app: Application) {
    seed_users(PREFERENCES).await;
    let state = issue_state("started", 2, FAR_FUTURE).await;
    let http = fake_lastfm(json!("my-session-key"));
    let target = "/lastfm/callback?state=started&token=lastfm%2Dtoken";

    let response = get(&app, target).await;

    response
        .assert_status(200)
        .assert_header("content-type", "text/html; charset=utf-8");
    assert_same(
        &response.text(),
        include_str!("../../koel-legacy/resources/views/lastfm/callback.blade.php"),
    );

    let signature = md5("api_keyfoomethodauth.getSessiontokenlastfm-tokenbar").await;
    http.assert_sent_count(1);
    http.assert_sent(|request| {
        request.url()
            == format!(
                "https://ws.audioscrobbler.com/2.0/?method=auth.getSession&token=lastfm-token\
                 &format=json&api_key=foo&api_sig={signature}"
            )
            && request.has_header("accept", "application/json")
    });

    let stored: Value = serde_json::from_str(&stored_preferences(2).await).unwrap();
    let encrypted = stored["lastfm_session_key"].as_str().unwrap();
    assert_eq!(
        laravel::crypt::decrypt_string(encrypted).unwrap(),
        "my-session-key"
    );
    assert_eq!(stored["volume"], 7);
    assert_eq!(stored["repeat_mode"], "NO_REPEAT");
    assert_eq!(stored_preferences(1).await, PREFERENCES);
    assert_eq!(touched_users().await, [2]);
    assert_eq!(
        audits().await,
        [format!(
            "updated App\\Models\\User 2 - - http://{HOST}{target} Futago"
        )]
    );

    assert!(!state.exists());
    assert_json(&get(&app, target).await, 403, INVALID_STATE);
    http.assert_sent_count(1);
}

#[laravel::test(app = create)]
async fn the_audit_names_the_signed_in_user(app: Application) {
    seed_users(PREFERENCES).await;
    issue_state("signed-in", 2, FAR_FUTURE).await;
    let _http = fake_lastfm(json!("my-session-key"));
    let target = "/lastfm/callback?state=signed-in&token=lastfm-token";

    app.get(target)
        .header("Host", HOST)
        .header("User-Agent", "Futago")
        .header("Authorization", "Bearer 1|futago-1")
        .await
        .assert_status(200);

    assert_eq!(touched_users().await, [2]);
    assert_eq!(
        audits().await,
        [format!(
            "updated App\\Models\\User 2 App\\Models\\User 1 http://{HOST}{target} Futago"
        )]
    );
}

#[laravel::test(app = create)]
async fn an_expired_state_or_a_deleted_user_is_refused(app: Application) {
    seed_users(PREFERENCES).await;
    issue_state("expired", 2, 1_000_000_000).await;
    issue_state("deleted", 3, FAR_FUTURE).await;
    let http = client::fake();

    for state in ["expired", "deleted"] {
        let target = format!("/lastfm/callback?token=lastfm-token&state={state}");
        assert_json(&get(&app, &target).await, 403, INVALID_STATE);
    }

    http.assert_nothing_sent();
    assert_nothing_saved(PREFERENCES).await;
}

#[laravel::test(app = create)]
async fn a_failed_exchange_spends_the_state(app: Application) {
    seed_users(PREFERENCES).await;
    let refused = json!({ "error": 4, "message": "Invalid token" });
    let target = "/lastfm/callback?token=bad-token&state=failed";

    for (answer, body) in [
        (client::response().status(403).json(refused), INVALID_TOKEN),
        (client::response().body(""), INVALID_TOKEN),
        (
            client::response().json(json!({ "session": { "key": "0" } })),
            INVALID_TOKEN,
        ),
        (
            client::response().json(json!({ "session": { "key": ["a"] } })),
            SERVER_ERROR,
        ),
        (client::response().body("<html>"), SERVER_ERROR),
    ] {
        issue_state("failed", 2, FAR_FUTURE).await;
        let _http = client::fake().with("*", answer);

        assert_json(&get(&app, target).await, 500, body);
        assert_json(&get(&app, target).await, 403, INVALID_STATE);
    }

    assert_nothing_saved(PREFERENCES).await;
}

#[laravel::test(app = create)]
async fn array_input_is_a_server_error(app: Application) {
    seed_users(PREFERENCES).await;
    let state = issue_state("array", 2, FAR_FUTURE).await;
    let http = client::fake();

    for query in ["token=t&state[]=array", "token=t&state%5B%5D="] {
        let response = get(&app, &format!("/lastfm/callback?{query}")).await;
        assert_json(&response, 500, SERVER_ERROR);
        assert!(state.exists());
    }

    let response = get(&app, "/lastfm/callback?token[]=t&state=array").await;
    assert_json(&response, 500, SERVER_ERROR);
    assert!(!state.exists());

    http.assert_nothing_sent();
    assert_nothing_saved(PREFERENCES).await;
}

#[laravel::test(app = create)]
async fn invalid_stored_preferences_fail_without_saving(app: Application) {
    let preferences = r#"{"repeat_mode":"SHUFFLE"}"#;
    seed_users(preferences).await;
    issue_state("invalid", 2, FAR_FUTURE).await;
    let _http = fake_lastfm(json!("my-session-key"));

    let response = get(&app, "/lastfm/callback?token=t&state=invalid").await;

    assert_json(&response, 500, SERVER_ERROR);
    assert_nothing_saved(preferences).await;
}
