use std::time::Duration;

use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const APP_KEY: &str = "base64:NObpYeJPZGYzFbO6ACVLDgnCiyMjW6xEnE2PpoezaOg=";
const ORGANIZATION: &str = "01jf0000000000000000000000";
const USER: i64 = 1;
const OTHER_USER: i64 = 2;

const ARTIST: &str = "01jf00000000000000000000a1";
const ALBUM: &str = "01jf00000000000000000000b1";
const SONG: &str = "01a284c4-b0fc-73fb-b95b-45a16e67e4a1";
const EPISODE: &str = "01a284c4-b0fc-73fb-b95b-45a16e67e4a2";
const PODCAST: &str = "01a284c4-b0fc-73fb-b95b-45a16e67e4a3";
const PLAYLIST: &str = "01a284c4-b0fc-73fb-b95b-45a16e67e4a7";

const NOT_FOUND: &str = "{\n    \"message\": \"\"\n}";
const FORBIDDEN: &str = "{\n    \"message\": \"This action is unauthorized.\"\n}";
const SERVER_ERROR: &str = "{\n    \"message\": \"Server Error\"\n}";

fn create_with(embeds: &str, musicbrainz: &str) -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_KEY", APP_KEY),
            ("EMBED_ENABLED", embeds),
            ("USE_MUSICBRAINZ", musicbrainz),
            ("CDN_URL", "https://cdn.koel.test/"),
            ("IMAGE_STORAGE_DIR", "storage/images"),
            ("IMAGE_STORAGE_URL", ""),
        ])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

fn create() -> Application {
    create_with("true", "true")
}

fn create_without_musicbrainz() -> Application {
    create_with("true", "false")
}

fn create_with_embeds_disabled() -> Application {
    create_with("false", "true")
}

/// User 1, an admin who may manage songs, and user 2, a plain user, in one organization.
async fn seed_users() {
    db::table("organizations")
        .insert(values! { id: ORGANIZATION, name: "Koel" })
        .await
        .unwrap();
    db::table("permissions")
        .insert(values! { id: 1, name: "manage songs", guard_name: "web" })
        .await
        .unwrap();
    for (id, name, role) in [(USER, "Ada", "admin"), (OTHER_USER, "Bob", "user")] {
        db::table("users")
            .insert(values! {
                id: id,
                name: name,
                email: format!("user{id}@koel.test"),
                password: "",
                public_id: format!("public-{id}"),
                organization_id: ORGANIZATION,
            })
            .await
            .unwrap();
        app::testing::seed_sanctum_token(id).await.unwrap();
        db::table("roles")
            .insert(values! { id: id, name: role, guard_name: "web" })
            .await
            .unwrap();
        db::table("model_has_roles")
            .insert(values! { role_id: id, model_type: "App\\Models\\User", model_id: id })
            .await
            .unwrap();
    }
    db::table("role_has_permissions")
        .insert(values! { permission_id: 1, role_id: 1 })
        .await
        .unwrap();
}

/// User 1's artist, album and private song.
async fn seed_library() {
    for sql in [
        "INSERT INTO artists (id, name, user_id, mbid, created_at) \
         VALUES ('01jf00000000000000000000a1', 'Simon &amp; Garfunkel', 1, 'artist-mbid', \
         '2025-01-02 03:04:05')",
        "INSERT INTO albums (id, name, cover, user_id, artist_id, year, mbid, created_at) \
         VALUES ('01jf00000000000000000000b1', 'Bookends', 'cover.webp', 1, \
         '01jf00000000000000000000a1', 1968, 'album-mbid', '2025-01-02 03:04:05')",
        "INSERT INTO songs (id, title, title_sort, length, lyrics, path, mtime, track, disc, year, \
         owner_id, artist_id, album_id, artist_name, album_name, file_size, mbid, created_at) \
         VALUES ('01a284c4-b0fc-73fb-b95b-45a16e67e4a1', '', 'America', 215.5, 'a<br />b', \
         '/music/America.mp3', 1, 3, 1, 1968, 1, '01jf00000000000000000000a1', \
         '01jf00000000000000000000b1', 'Simon', 'Bookends', 1234, 'song-mbid', \
         '2025-01-02 03:04:05')",
        "INSERT INTO genres (id, public_id, name) VALUES (1, 'g1', 'Rock'), (2, 'g2', 'Folk')",
        "INSERT INTO genre_song (song_id, genre_id) \
         VALUES ('01a284c4-b0fc-73fb-b95b-45a16e67e4a1', 1), \
         ('01a284c4-b0fc-73fb-b95b-45a16e67e4a1', 2)",
    ] {
        run(sql).await;
    }
}

async fn seed_playlist() {
    db::table("playlists")
        .insert(values! { id: PLAYLIST, name: "Road Trip" })
        .await
        .unwrap();
    db::table("playlist_user")
        .insert(values! { user_id: USER, playlist_id: PLAYLIST, role: "owner" })
        .await
        .unwrap();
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

async fn run(sql: &'static str) {
    db::default_connection()
        .unwrap()
        .query(sql)
        .update()
        .await
        .unwrap();
}

async fn resolve_as(app: &Application, user_id: i64, body: Value) -> TestResponse {
    app.post("/api/embeds/resolve")
        .header(
            "Authorization",
            format!("Bearer {user_id}|futago-{user_id}"),
        )
        .json(body)
        .await
}

fn input(embeddable_type: &str, id: &str) -> Value {
    json!({ "embeddable_type": embeddable_type, "embeddable_id": id })
}

fn assert_exception(response: &TestResponse, status: u16, body: &str) {
    response
        .assert_status(status)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), body);
}

async fn embed_ids() -> Vec<String> {
    db::query!("SELECT id FROM embeds ORDER BY id")
        .select_as::<String>()
        .await
        .unwrap()
}

/// Asserts the whole answer to a new embed of user 1.
async fn assert_embed(response: &TestResponse, embeddable_type: &str, id: &str, resource: &str) {
    response
        .assert_status(201)
        .assert_header("content-type", "application/json");
    let ids = embed_ids().await;
    assert_eq!(ids.len(), 1);
    assert_eq!(
        response.text(),
        format!(
            r#"{{"type":"embeds","id":"{}","embeddable_type":"{embeddable_type}","embeddable_id":{id},"user_id":"public-1","embeddable":{resource}}}"#,
            ids[0]
        )
    );
}

#[laravel::test(app = create)]
async fn a_song_is_embedded_once(app: Application) {
    seed_users().await;
    seed_library().await;

    let response = resolve_as(&app, USER, input("playable", SONG)).await;

    assert_embed(
        &response,
        "playable",
        &format!("\"{SONG}\""),
        concat!(
            r#"{"type":"songs","id":"01a284c4-b0fc-73fb-b95b-45a16e67e4a1","title":"America","#,
            r#""title_sort":"America","lyrics":"a\nb","album_id":"01jf00000000000000000000b1","#,
            r#""album_name":"Bookends","artist_id":"01jf00000000000000000000a1","#,
            r#""artist_name":"Simon & Garfunkel","#,
            r#""album_artist_id":"01jf00000000000000000000a1","#,
            r#""album_artist_name":"Simon & Garfunkel","#,
            r#""album_cover":"https:\/\/cdn.koel.test\/storage\/images\/cover.webp","#,
            r#""album_small_cover":"https:\/\/cdn.koel.test\/storage\/images\/cover.webp","#,
            r#""length":215.5,"liked":null,"favorite":null,"rating":0,"play_count":0,"track":3,"#,
            r#""track_label":null,"disc":1,"genre":"Folk, Rock","year":1968,"is_public":false,"#,
            r#""created_at":"2025-01-02T03:04:05.000000Z","mbid":"song-mbid","#,
            r#""owner_id":"public-1","file_size":1234,"is_external":false}"#,
        ),
    )
    .await;

    let again = resolve_as(&app, USER, input("playable", SONG)).await;
    again.assert_status(200);
    assert_eq!(again.text(), response.text());
    resolve_as(&app, OTHER_USER, input("playable", SONG))
        .await
        .assert_status(201);
    assert_eq!(embed_ids().await.len(), 2);
}

#[laravel::test(app = create)]
async fn an_album_is_embedded(app: Application) {
    seed_users().await;
    seed_library().await;

    let response = resolve_as(&app, USER, input("album", ALBUM)).await;

    assert_embed(
        &response,
        "album",
        &format!("\"{ALBUM}\""),
        concat!(
            r#"{"type":"albums","id":"01jf00000000000000000000b1","name":"Bookends","#,
            r#""artist_id":"01jf00000000000000000000a1","artist_name":"Simon & Garfunkel","#,
            r#""cover":"https:\/\/cdn.koel.test\/storage\/images\/cover.webp","#,
            r#""small_cover":"https:\/\/cdn.koel.test\/storage\/images\/cover.webp","#,
            r#""created_at":"2025-01-02T03:04:05.000000Z","mbid":"album-mbid","year":1968,"#,
            r#""description":null,"is_external":false,"favorite":null,"length":0,"rating":0,"#,
            r#""permissions":{"edit":true}}"#,
        ),
    )
    .await;
}

#[laravel::test(app = create_without_musicbrainz)]
async fn an_artist_is_embedded_without_its_mbid_when_musicbrainz_is_off(app: Application) {
    seed_users().await;
    seed_library().await;

    let response = resolve_as(&app, USER, input("artist", ARTIST)).await;

    assert_embed(
        &response,
        "artist",
        &format!("\"{ARTIST}\""),
        concat!(
            r#"{"type":"artists","id":"01jf00000000000000000000a1","name":"Simon & Garfunkel","#,
            r#""image":null,"album_cover":null,"description":null,"#,
            r#""created_at":"2025-01-02T03:04:05.000000Z","is_external":false,"favorite":null,"#,
            r#""rating":0,"permissions":{"edit":true}}"#,
        ),
    )
    .await;
}

#[laravel::test(app = create)]
async fn a_playlist_is_embedded(app: Application) {
    seed_users().await;
    seed_playlist().await;

    let response = resolve_as(&app, USER, input("playlist", PLAYLIST)).await;

    assert_embed(
        &response,
        "playlist",
        &format!("\"{PLAYLIST}\""),
        concat!(
            r#"{"type":"playlists","id":"01a284c4-b0fc-73fb-b95b-45a16e67e4a7","#,
            r#""name":"Road Trip","description":"","folder_id":null,"user_id":"public-1","#,
            r#""owner_id":"public-1","is_smart":false,"is_collaborative":false,"rules":null,"#,
            r#""limit":null,"order":null,"cover":null,"created_at":null,"#,
            r#""permissions":{"edit":true,"delete":true}}"#,
        ),
    )
    .await;
}

#[laravel::test(app = create)]
async fn favorites_are_embedded_once_without_an_id(app: Application) {
    seed_users().await;

    let response = resolve_as(&app, USER, json!({ "embeddable_type": "favorites" })).await;

    assert_embed(
        &response,
        "favorites",
        "null",
        r#"{"type":"favorites","owner_name":"Ada"}"#,
    )
    .await;

    let again = resolve_as(&app, USER, input("favorites", "ignored")).await;
    again.assert_status(200);
    assert_eq!(again.text(), response.text());
}

#[laravel::test(app = create)]
async fn an_episode_is_embedded_with_its_podcast(app: Application) {
    seed_users().await;
    run(
        "INSERT INTO podcasts (id, url, link, title, image, description, categories, explicit, \
         language, metadata, last_synced_at) VALUES ('01a284c4-b0fc-73fb-b95b-45a16e67e4a3', \
         'https://pod.test/feed', 'https://pod.test', 'Pod', 'https://pod.test/i.png', '', '[]', \
         false, 'en', '{\"author\":\"Host\"}', '2025-01-02 03:04:05')",
    )
    .await;
    run(
        "INSERT INTO songs (id, title, length, lyrics, path, mtime, podcast_id, episode_metadata) \
         VALUES ('01a284c4-b0fc-73fb-b95b-45a16e67e4a2', 'Pilot', 60, '', 'https://pod.test/1', 0, \
         '01a284c4-b0fc-73fb-b95b-45a16e67e4a3', \
         '{\"link\":\"https://pod.test/1\",\"description\":\"First\",\"image\":null}')",
    )
    .await;

    let response = resolve_as(&app, USER, input("playable", EPISODE)).await;

    response.assert_status(201);
    let body = response.json();
    let episode = &body["embeddable"];
    assert_eq!(episode["type"], "episodes");
    assert_eq!(episode["artist_name"], Value::Null);
    assert_eq!(episode["genre"], "");
    assert_eq!(episode["episode_description"], "First");
    assert_eq!(episode["episode_link"], "https://pod.test/1");
    assert_eq!(episode["episode_image"], "https://pod.test/i.png");
    assert_eq!(episode["podcast_id"], PODCAST);
    assert_eq!(episode["podcast_title"], "Pod");
    assert_eq!(episode["podcast_author"], "Host");
    assert!(episode.get("owner_id").is_none());

    seed_plus().await;
    let refused = resolve_as(&app, OTHER_USER, input("playable", EPISODE)).await;
    assert_exception(&refused, 403, FORBIDDEN);
    db::table("podcast_user")
        .insert(values! { user_id: OTHER_USER, podcast_id: PODCAST })
        .await
        .unwrap();
    resolve_as(&app, OTHER_USER, input("playable", EPISODE))
        .await
        .assert_status(201);
}

#[laravel::test(app = create)]
async fn a_plus_user_embeds_only_what_others_share(app: Application) {
    seed_users().await;
    seed_library().await;
    seed_plus().await;
    let library = [("playable", SONG), ("album", ALBUM), ("artist", ARTIST)];

    for (embeddable_type, id) in library {
        let response = resolve_as(&app, OTHER_USER, input(embeddable_type, id)).await;
        assert_exception(&response, 403, FORBIDDEN);
    }
    assert!(embed_ids().await.is_empty());

    run("UPDATE songs SET is_public = true").await;
    for (embeddable_type, id) in library {
        let response = resolve_as(&app, OTHER_USER, input(embeddable_type, id)).await;
        response.assert_status(201);
        let embeddable = &response.json()["embeddable"];
        assert_eq!(embeddable["is_external"], true, "{embeddable_type}");
        if embeddable_type != "playable" {
            assert_eq!(embeddable["permissions"]["edit"], false);
        }
    }

    run("UPDATE users SET preferences = '{\"include_public_media\":false}' WHERE id = 2").await;
    resolve_as(&app, OTHER_USER, input("playable", SONG))
        .await
        .assert_status(200);
    for (embeddable_type, id) in &library[1..] {
        let response = resolve_as(&app, OTHER_USER, input(embeddable_type, id)).await;
        assert_exception(&response, 403, FORBIDDEN);
    }
}

#[laravel::test(app = create)]
async fn a_plus_song_has_its_loudness_before_its_owner(app: Application) {
    seed_users().await;
    seed_library().await;
    seed_plus().await;
    run(
        "INSERT INTO song_analyses (song_id, loudness, true_peak, waveform) \
         VALUES ('01a284c4-b0fc-73fb-b95b-45a16e67e4a1', -9.5, 1, '[]')",
    )
    .await;

    let response = resolve_as(&app, USER, input("playable", SONG)).await;

    response.assert_status(201);
    assert!(response.text().ends_with(concat!(
        r#""mbid":"song-mbid","loudness":-9.5,"true_peak":1,"hidden":false,"#,
        r#""owner_id":"public-1","file_size":1234,"is_external":false}}"#,
    )));
}

#[laravel::test(app = create)]
async fn a_playlist_is_embedded_only_by_its_owner_and_collaborators(app: Application) {
    seed_users().await;
    seed_playlist().await;

    let response = resolve_as(&app, OTHER_USER, input("playlist", PLAYLIST)).await;
    assert_exception(&response, 403, FORBIDDEN);
    assert!(embed_ids().await.is_empty());

    db::table("playlist_user")
        .insert(values! { user_id: OTHER_USER, playlist_id: PLAYLIST, role: "collaborator" })
        .await
        .unwrap();
    let response = resolve_as(&app, OTHER_USER, input("playlist", PLAYLIST)).await;
    response.assert_status(201);
    let playlist = &response.json()["embeddable"];
    assert_eq!(playlist["owner_id"], "public-1");
    assert_eq!(playlist["is_collaborative"], false);
    assert_eq!(
        playlist["permissions"],
        json!({ "edit": false, "delete": false })
    );

    seed_plus().await;
    let response = resolve_as(&app, OTHER_USER, input("playlist", PLAYLIST)).await;
    response.assert_status(200);
    assert_eq!(response.json()["embeddable"]["is_collaborative"], true);
}

#[laravel::test(app = create)]
async fn a_guest_role_cannot_embed(app: Application) {
    seed_users().await;
    seed_library().await;
    seed_playlist().await;
    run("UPDATE roles SET name = 'guest' WHERE id = 2").await;

    for body in [
        input("playable", SONG),
        input("album", ALBUM),
        input("artist", ARTIST),
        input("playlist", PLAYLIST),
        json!({ "embeddable_type": "favorites" }),
    ] {
        assert_exception(&resolve_as(&app, OTHER_USER, body).await, 403, FORBIDDEN);
    }
    assert!(embed_ids().await.is_empty());
}

#[laravel::test(app = create)]
async fn a_missing_embeddable_is_not_found(app: Application) {
    seed_users().await;

    for embeddable_type in ["playable", "album", "artist", "playlist"] {
        for id in [SONG, "missing"] {
            let response = resolve_as(&app, USER, input(embeddable_type, id)).await;
            assert_exception(&response, 404, NOT_FOUND);
        }
    }
}

#[laravel::test(app = create)]
async fn an_album_without_an_artist_is_a_server_error(app: Application) {
    seed_users().await;
    seed_library().await;
    run("UPDATE albums SET artist_id = NULL").await;

    let response = resolve_as(&app, USER, input("album", ALBUM)).await;

    assert_exception(&response, 500, SERVER_ERROR);
}

#[laravel::test(app = create)]
async fn invalid_input_is_refused(app: Application) {
    seed_users().await;

    for (body, expected) in [
        (
            json!({}),
            concat!(
                r#"{"message":"The embeddable id field is required. (and 1 more error)","#,
                r#""errors":{"embeddable_id":["The embeddable id field is required."],"#,
                r#""embeddable_type":["The embeddable type field is required."]}}"#,
            ),
        ),
        (
            json!({ "embeddable_type": "song", "embeddable_id": SONG }),
            concat!(
                r#"{"message":"The selected embeddable type is invalid.","#,
                r#""errors":{"embeddable_type":["The selected embeddable type is invalid."]}}"#,
            ),
        ),
        (
            json!({ "embeddable_type": "album", "embeddable_id": ["x"] }),
            concat!(
                r#"{"message":"The embeddable id must be a string.","#,
                r#""errors":{"embeddable_id":["The embeddable id must be a string."]}}"#,
            ),
        ),
    ] {
        let response = resolve_as(&app, USER, body).await;
        assert_exception(&response, 422, expected);
    }
}

#[laravel::test(app = create_with_embeds_disabled)]
async fn disabled_embeds_answer_404_to_signed_in_users_only(app: Application) {
    seed_users().await;

    assert_exception(&resolve_as(&app, USER, json!({})).await, 404, NOT_FOUND);
    app.post("/api/embeds/resolve")
        .json(json!({}))
        .await
        .assert_status(401);
}

#[laravel::test(app = create)]
async fn guests_and_forged_tokens_are_unauthenticated(app: Application) {
    seed_users().await;

    for authorization in ["", "Bearer 1|futago-2"] {
        let response = app
            .post("/api/embeds/resolve")
            .header("Authorization", authorization)
            .json(json!({ "embeddable_type": "favorites" }))
            .await;
        assert_exception(&response, 401, r#"{"error":"Unauthenticated."}"#);
    }
    assert!(embed_ids().await.is_empty());
}
