use std::time::Duration;

use laravel::db::{self, values};
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const ORGANIZATION: &str = "01jf0000000000000000000000";
const PLAYLIST: &str = "01a284c4-b0fc-73fb-b95b-45a16e67e4a7";
const INVITE: &str = "7a1bc2d3-0000-4000-8000-0000000000aa";
const OWNER_TOKEN: &str = "Bearer 1|futago-1";
const JOINER_TOKEN: &str = "Bearer 2|futago-2";

const COMMUNITY: &str = "{\n    \"message\": \"\"\n}";
const SERVER_ERROR: &str = "{\n    \"message\": \"Server Error\"\n}";
const UNKNOWN_INVITE: &str = "{\n    \"message\": \"No query results for model [App\\\\Models\\\\PlaylistCollaborationToken].\"\n}";

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

async fn run(sql: &'static str) {
    db::default_connection()
        .unwrap()
        .query(sql)
        .update()
        .await
        .unwrap();
}

/// User 1's playlist and an invite to it. Users 2 and 3 are not on it.
async fn seed() {
    db::table("organizations")
        .insert(values! { id: ORGANIZATION, name: "Koel" })
        .await
        .unwrap();
    for id in 1..=3 {
        db::table("users")
            .insert(values! {
                id: id,
                name: "Koel",
                email: format!("user{id}@koel.test"),
                password: "",
                public_id: format!("public-{id}"),
                organization_id: ORGANIZATION,
            })
            .await
            .unwrap();
        app::testing::seed_sanctum_token(id).await.unwrap();
    }
    run(
        "INSERT INTO playlists (id, name, description, cover, created_at) \
         VALUES ('01a284c4-b0fc-73fb-b95b-45a16e67e4a7', 'Road/Trip', 'é', 'cover.webp', \
         '2025-01-02 03:04:05')",
    )
    .await;
    link_user(1, "owner").await;
    run(
        "INSERT INTO playlist_collaboration_tokens (playlist_id, token, created_at) \
         VALUES ('01a284c4-b0fc-73fb-b95b-45a16e67e4a7', '7a1bc2d3-0000-4000-8000-0000000000aa', \
         (now() AT TIME ZONE 'UTC') - interval '6 days 23 hours')",
    )
    .await;
}

async fn seed_plus() {
    db::table("licenses")
        .insert(values! { id: 100, key: "unread", hash: "hash", instance: "{}", meta: "{}" })
        .await
        .unwrap();
    app::models::license::cache_status(100, true, Duration::from_secs(60))
        .await
        .unwrap();
}

async fn link_user(user_id: i64, role: &str) {
    db::table("playlist_user")
        .insert(values! { user_id: user_id, playlist_id: PLAYLIST, role: role })
        .await
        .unwrap();
}

async fn accept(
    app: &Application,
    authorization: &str,
    body: Value,
) -> laravel::testing::TestResponse {
    app.post("/api/playlists/collaborators/accept")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", authorization)
        .json(body)
        .await
}

fn invite() -> Value {
    json!({ "token": INVITE })
}

async fn collaborators() -> Vec<i64> {
    db::query!("SELECT user_id::bigint FROM playlist_user WHERE role = 'collaborator' ORDER BY id")
        .select_as::<i64>()
        .await
        .unwrap()
}

async fn public_songs() -> Vec<String> {
    db::query!("SELECT id FROM songs WHERE is_public ORDER BY id")
        .select_as::<String>()
        .await
        .unwrap()
}

/// `a` and `b` are in the playlist, the owner's and user 3's; `c` is the owner's, outside it.
async fn seed_songs() {
    run(
        "INSERT INTO songs (id, title, length, lyrics, path, mtime, owner_id) VALUES \
         ('a', 'A', 1, '', '/a.mp3', 1, 1), ('b', 'B', 1, '', '/b.mp3', 1, 3), \
         ('c', 'C', 1, '', '/c.mp3', 1, 1)",
    )
    .await;
    run(
        "INSERT INTO playlist_song (playlist_id, song_id, user_id) VALUES \
         ('01a284c4-b0fc-73fb-b95b-45a16e67e4a7', 'a', 1), \
         ('01a284c4-b0fc-73fb-b95b-45a16e67e4a7', 'b', 1)",
    )
    .await;
}

#[laravel::test(app = create)]
async fn a_user_joins_the_playlist_and_its_owners_songs_become_public(app: Application) {
    seed().await;
    seed_plus().await;
    seed_songs().await;

    let response = accept(&app, JOINER_TOKEN, invite()).await;

    response
        .assert_status(200)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        concat!(
            r#"{"type":"playlists","id":"01a284c4-b0fc-73fb-b95b-45a16e67e4a7","#,
            r#""name":"Road\/Trip","description":"\u00e9","folder_id":null,"#,
            r#""user_id":"public-1","owner_id":"public-1","is_smart":false,"#,
            r#""is_collaborative":false,"rules":null,"limit":null,"order":null,"#,
            r#""cover":"http:\/\/127.0.0.1:8001\/storage\/images\/cover.webp","#,
            r#""created_at":"2025-01-02T03:04:05.000000Z","#,
            r#""permissions":{"edit":false,"delete":false}}"#,
        )
    );
    assert_eq!(collaborators().await, [2]);
    assert_eq!(public_songs().await, ["a"]);
    let timestamped = db::query!(
        "SELECT (SELECT count(*) FROM playlist_user WHERE user_id = 2 \
         AND created_at IS NOT NULL AND updated_at = created_at) \
         + (SELECT count(*) FROM songs WHERE updated_at IS NOT NULL)"
    )
    .select_one_as::<i64>()
    .await
    .unwrap();
    assert_eq!(timestamped, Some(2));
}

#[laravel::test(app = create)]
async fn a_playlist_with_collaborators_is_collaborative_and_nobody_joins_twice(app: Application) {
    seed().await;
    seed_plus().await;
    link_user(3, "collaborator").await;

    for _ in 0..2 {
        let response = accept(&app, JOINER_TOKEN, invite()).await;

        response.assert_status(200);
        assert_eq!(response.json()["is_collaborative"], true);
    }
    assert_eq!(collaborators().await, [3, 2]);
}

#[laravel::test(app = create)]
async fn the_owner_gets_the_playlist_unchanged(app: Application) {
    seed().await;
    seed_plus().await;
    seed_songs().await;
    run(
        "INSERT INTO playlist_folders (id, name, user_id) VALUES ('folder-1', 'Mine', 1), \
         ('folder-2', 'Theirs', 2)",
    )
    .await;
    run(
        "INSERT INTO playlist_playlist_folder (folder_id, playlist_id) VALUES \
         ('folder-2', '01a284c4-b0fc-73fb-b95b-45a16e67e4a7'), \
         ('folder-1', '01a284c4-b0fc-73fb-b95b-45a16e67e4a7')",
    )
    .await;

    let response = accept(&app, OWNER_TOKEN, invite()).await;

    response.assert_status(200);
    let playlist = response.json();
    assert_eq!(playlist["folder_id"], "folder-1");
    assert_eq!(
        playlist["permissions"],
        json!({ "edit": true, "delete": true })
    );
    assert!(collaborators().await.is_empty());
    assert!(public_songs().await.is_empty());
}

#[laravel::test(app = create)]
async fn an_expired_invite_answers_404(app: Application) {
    seed().await;
    seed_plus().await;
    run("UPDATE playlist_collaboration_tokens \
         SET created_at = (now() AT TIME ZONE 'UTC') - interval '7 days 1 minute'")
    .await;

    for authorization in [JOINER_TOKEN, OWNER_TOKEN] {
        let response = accept(&app, authorization, invite()).await;

        response
            .assert_status(404)
            .assert_header("content-type", "application/json");
        assert_eq!(
            response.text(),
            r#"{"message":"The collaboration invite has expired."}"#
        );
    }
    assert!(collaborators().await.is_empty());
}

#[laravel::test(app = create)]
async fn an_unknown_invite_answers_the_model_not_found_404(app: Application) {
    seed().await;
    seed_plus().await;

    for token in [json!("unknown"), json!(5), json!(false)] {
        let response = accept(&app, JOINER_TOKEN, json!({ "token": token })).await;

        response
            .assert_status(404)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), UNKNOWN_INVITE);
    }
}

#[laravel::test(app = create)]
async fn a_token_that_is_no_string_is_a_server_error(app: Application) {
    seed().await;
    seed_plus().await;

    for body in [
        json!({}),
        json!({ "token": null }),
        json!({ "token": "  " }),
        json!({ "token": [INVITE] }),
    ] {
        let response = accept(&app, JOINER_TOKEN, body).await;

        response.assert_status(500);
        assert_eq!(response.text(), SERVER_ERROR);
    }
    assert!(collaborators().await.is_empty());
}

#[laravel::test(app = create)]
async fn a_padded_token_is_trimmed(app: Application) {
    seed().await;
    seed_plus().await;

    accept(
        &app,
        JOINER_TOKEN,
        json!({ "token": format!(" {INVITE}\n") }),
    )
    .await
    .assert_status(200);
}

#[laravel::test(app = create)]
async fn a_playlist_without_an_owner_is_a_server_error(app: Application) {
    seed().await;
    seed_plus().await;
    run("DELETE FROM playlist_user").await;

    let response = accept(&app, JOINER_TOKEN, invite()).await;

    response.assert_status(500);
    assert_eq!(response.text(), SERVER_ERROR);
    assert!(collaborators().await.is_empty());
}

#[laravel::test(app = create)]
async fn the_community_license_answers_404_whatever_the_token(app: Application) {
    seed().await;

    for body in [invite(), json!({})] {
        let response = accept(&app, JOINER_TOKEN, body).await;

        response
            .assert_status(404)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), COMMUNITY);
    }
    assert!(collaborators().await.is_empty());
}

#[laravel::test(app = create)]
async fn guests_and_forged_tokens_are_unauthenticated(app: Application) {
    seed().await;
    seed_plus().await;

    for authorization in ["", "Bearer 2|futago-1"] {
        let response = accept(&app, authorization, invite()).await;

        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert!(collaborators().await.is_empty());
}
