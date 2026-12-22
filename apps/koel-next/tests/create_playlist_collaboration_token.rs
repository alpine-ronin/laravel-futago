use std::time::Duration;

use futago_laravel::legacy_rate_limiter::sha1_hex;
use laravel::db::{self, values};
use laravel::http::client;
use laravel::testing::prelude::*;
use serde_json::json;

const APP_KEY: &str = "base64:NObpYeJPZGYzFbO6ACVLDgnCiyMjW6xEnE2PpoezaOg=";
const KEY: &str = "38b1460a-5104-4067-a91d-77b872934d51";
const VALIDATE: &str = "licenses.koel.dev/v1/licenses/validate";

const PLAYLIST: &str = "01a284c4-b0fc-73fb-b95b-45a16e67e4a7";
const MISSING_PLAYLIST: &str = "01a284c4-b0fc-73fb-b95b-45a16e67e4a8";
const OWNER_TOKEN: &str = "Bearer 1|futago-1";
const COLLABORATOR_TOKEN: &str = "Bearer 2|futago-2";

const COMMUNITY: &str = "{\n    \"message\": \"\"\n}";
const FORBIDDEN: &str = "{\n    \"message\": \"This action is unauthorized.\"\n}";
const SERVER_ERROR: &str = "{\n    \"message\": \"Server Error\"\n}";

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("APP_KEY", APP_KEY)])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

/// User 1 owns the playlist, user 2 collaborates on it.
async fn seed_playlist() {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    db::table("playlists")
        .insert(values! { id: PLAYLIST, name: "Road Trip" })
        .await
        .unwrap();
    for (id, email, role) in [
        (1, "owner@koel.test", "owner"),
        (2, "collaborator@koel.test", "collaborator"),
    ] {
        db::table("users")
            .insert(values! {
                id: id,
                name: "Koel",
                email: email,
                password: "",
                organization_id: "01jf0000000000000000000000",
            })
            .await
            .unwrap();
        app::testing::seed_sanctum_token(id).await.unwrap();
        db::table("playlist_user")
            .insert(values! { user_id: id, playlist_id: PLAYLIST, role: role })
            .await
            .unwrap();
    }
}

/// A license as PHP stores it, its key encrypted by `Crypt::encrypt()`.
async fn seed_license() {
    let key = laravel::crypt::encrypt_string(&format!("s:36:\"{KEY}\";")).unwrap();
    db::table("licenses")
        .insert(values! {
            id: 100,
            key: key,
            hash: sha1_hex(&format!("{KEY}{APP_KEY}")),
            instance: r#"{"id":"old-instance","name":"Koel Plus","created_at":"2021-04-06 14:08:46"}"#,
            meta: "{}",
        })
        .await
        .unwrap();
}

async fn seed_plus() {
    seed_license().await;
    app::models::license::cache_status(100, true, Duration::from_secs(60))
        .await
        .unwrap();
}

async fn invite(
    app: &Application,
    playlist: &str,
    authorization: &str,
) -> laravel::testing::TestResponse {
    app.post(format!("/api/playlists/{playlist}/collaborators/invite"))
        .header("Authorization", authorization)
        .json(json!({}))
        .await
}

#[derive(db::FromRow)]
struct Token {
    playlist_id: String,
    token: String,
    is_created_now: bool,
}

async fn tokens() -> Vec<Token> {
    db::query!(
        "SELECT playlist_id, token, created_at = updated_at \
         AND abs(extract(epoch FROM (now() AT TIME ZONE 'UTC') - created_at)) < 60 \
         AS is_created_now FROM playlist_collaboration_tokens ORDER BY id"
    )
    .select_as::<Token>()
    .await
    .unwrap()
}

#[laravel::test(app = create)]
async fn the_owner_gets_a_new_token_each_time(app: Application) {
    seed_playlist().await;
    seed_plus().await;

    for count in 1..=2 {
        let response = invite(&app, PLAYLIST, OWNER_TOKEN).await;

        response
            .assert_status(201)
            .assert_header("content-type", "application/json");
        let tokens = tokens().await;
        assert_eq!(tokens.len(), count);
        let created = &tokens[count - 1];
        assert_eq!(created.playlist_id, PLAYLIST);
        assert_eq!(created.token.len(), 36);
        assert!(created.is_created_now);
        assert_eq!(
            response.text(),
            format!(
                r#"{{"type":"playlist_collaboration_tokens","token":"{}"}}"#,
                created.token
            )
        );
    }
}

#[laravel::test(app = create)]
async fn an_uncached_license_is_validated_once(app: Application) {
    seed_playlist().await;
    seed_license().await;
    let http = client::fake().with(
        VALIDATE,
        json!({
            "license_key": {
                "key": KEY,
                "created_at": "2021-03-25 11:10:18",
                "expires_at": null,
            },
            "instance": { "id": "47596ad9", "name": "Test", "created_at": "2021-04-06 14:08:46" },
            "meta": {
                "store_id": 62_685,
                "customer_id": 6,
                "customer_name": "Luke Skywalker",
                "customer_email": "luke@skywalker.com",
            },
        }),
    );

    for _ in 0..2 {
        invite(&app, PLAYLIST, OWNER_TOKEN).await.assert_status(201);
    }

    http.assert_sent_count(1);
    http.assert_sent(|request| {
        request.has_header("accept", "application/json")
            && request.body() == format!("license_key={KEY}&instance_id=old-instance").as_bytes()
    });
}

#[laravel::test(app = create)]
async fn an_invalid_or_unverifiable_license_answers_the_community_404(app: Application) {
    seed_playlist().await;
    seed_license().await;

    for status in [404, 503] {
        laravel::cache::forget("license_status").await.unwrap();
        let http = client::fake().with(VALIDATE, client::response().status(status));

        for _ in 0..2 {
            let response = invite(&app, PLAYLIST, OWNER_TOKEN).await;
            response.assert_status(404);
            assert_eq!(response.text(), COMMUNITY);
        }
        http.assert_sent_count(1);
    }
    assert!(tokens().await.is_empty());
}

#[laravel::test(app = create)]
async fn the_community_license_answers_404_before_the_policy(app: Application) {
    seed_playlist().await;

    for authorization in [OWNER_TOKEN, COLLABORATOR_TOKEN] {
        let response = invite(&app, PLAYLIST, authorization).await;

        response
            .assert_status(404)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), COMMUNITY);
    }
    assert!(tokens().await.is_empty());
}

#[laravel::test(app = create)]
async fn a_missing_playlist_answers_the_model_not_found_404(app: Application) {
    seed_playlist().await;

    for playlist in [MISSING_PLAYLIST, "99999999"] {
        let response = invite(&app, playlist, OWNER_TOKEN).await;

        response
            .assert_status(404)
            .assert_header("content-type", "application/json");
        assert_eq!(
            response.json()["message"],
            format!("No query results for model [App\\Models\\Playlist] {playlist}")
        );
    }
}

#[laravel::test(app = create)]
async fn a_collaborator_is_refused(app: Application) {
    seed_playlist().await;
    seed_plus().await;

    let response = invite(&app, PLAYLIST, COLLABORATOR_TOKEN).await;

    response
        .assert_status(403)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), FORBIDDEN);
    assert!(tokens().await.is_empty());
}

#[laravel::test(app = create)]
async fn a_smart_playlist_is_refused(app: Application) {
    seed_playlist().await;
    seed_plus().await;
    let rules = json!([{
        "id": "7a1bc2d3-0000-4000-8000-000000000001",
        "rules": [{
            "id": "7a1bc2d3-0000-4000-8000-000000000002",
            "model": "title",
            "operator": "is",
            "value": ["Bohemian Rhapsody"],
        }],
    }])
    .to_string();
    db::query!("UPDATE playlists SET rules = {rules}")
        .update()
        .await
        .unwrap();

    let response = invite(&app, PLAYLIST, OWNER_TOKEN).await;

    response.assert_status(403);
    assert_eq!(response.text(), FORBIDDEN);
    assert!(tokens().await.is_empty());
}

#[laravel::test(app = create)]
async fn a_playlist_without_an_owner_is_a_server_error(app: Application) {
    seed_playlist().await;
    seed_plus().await;
    db::query!("DELETE FROM playlist_user WHERE role = 'owner'")
        .update()
        .await
        .unwrap();

    let response = invite(&app, PLAYLIST, OWNER_TOKEN).await;

    response.assert_status(500);
    assert_eq!(response.text(), SERVER_ERROR);
}

#[laravel::test(app = create)]
async fn guests_and_forged_tokens_are_unauthenticated(app: Application) {
    seed_playlist().await;
    seed_plus().await;

    for authorization in ["", "Bearer 1|futago-2"] {
        let response = invite(&app, PLAYLIST, authorization).await;

        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert!(tokens().await.is_empty());
}
