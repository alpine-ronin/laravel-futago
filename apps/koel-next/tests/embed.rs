use std::time::Duration;

use futago_laravel::php_page::assert_same;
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

const EMBED: &str = "01jf00000000000000000000e1";
const THEME: &str = "01jf00000000000000000000t1";
const PROBE_HOST: &str = "127.0.0.1:8001";
const NO_OPTIONS: &str = "a:0:{}";
const UNREADABLE: &str = r#"{"message":"Not found."}"#;

async fn seed_embed(user_id: i64, embeddable_type: &str, embeddable_id: Option<&str>) {
    db::table("embeds")
        .insert(values! {
            id: EMBED,
            user_id: user_id,
            embeddable_type: embeddable_type,
            embeddable_id: embeddable_id,
        })
        .await
        .unwrap();
}

/// The path of the payload with these options, serialized as PHP's `encrypt()` does.
fn payload_path(options: &str) -> String {
    let encrypted = laravel::crypt::encrypt_string(options).unwrap();
    format!("/api/embeds/{EMBED}/{encrypted}")
}

async fn payload(app: &Application, path: &str) -> TestResponse {
    app.get(path).header("Host", PROBE_HOST).await
}

async fn playable_ids(app: &Application) -> Vec<String> {
    let response = payload(app, &payload_path(NO_OPTIONS)).await;
    response.assert_status(200);
    let body: Value = response.json();
    body["embed"]["playables"]
        .as_array()
        .unwrap()
        .iter()
        .map(|song| song["id"].as_str().unwrap().to_owned())
        .collect()
}

fn hmac_sha256(key: &str, message: &str) -> String {
    use sha2::{Digest, Sha256};

    assert!(key.len() <= 64);
    let pad = |byte: u8| -> Vec<u8> {
        let key = key.bytes().chain(std::iter::repeat(0)).take(64);
        key.map(|key_byte| key_byte ^ byte).collect()
    };
    let inner = Sha256::digest([pad(0x36), message.as_bytes().to_vec()].concat());
    hex::encode(Sha256::digest([pad(0x5c), inner.to_vec()].concat()))
}

/// The JSON-encoded URL Laravel signs for a song's stream, a day from now.
fn stream_url(payload_path: &str, song_id: &str) -> String {
    let options = payload_path.rsplit('/').next().unwrap();
    let expires = laravel::now().timestamp().as_second() + 86_400;
    let url =
        format!("http://{PROBE_HOST}/embeds/{EMBED}/stream/{song_id}/{options}?expires={expires}");
    let signature = hmac_sha256(APP_KEY, &url);
    format!("{url}&signature={signature}").replace('/', "\\/")
}

fn embedded_song(payload_path: &str, plus_fields: &str) -> String {
    format!(
        concat!(
            r#"{{"type":"songs","id":"{}","title":"America","title_sort":"America","#,
            r#""album_name":"Bookends","artist_name":"Simon & Garfunkel","#,
            r#""album_cover":"https:\/\/cdn.koel.test\/storage\/images\/cover.webp","#,
            r#""album_small_cover":"https:\/\/cdn.koel.test\/storage\/images\/cover.webp","#,
            r#""length":215.5,"track":3,"track_label":null,{}"embed_stream_url":"{}"}}"#,
        ),
        SONG,
        plus_fields,
        stream_url(payload_path, SONG),
    )
}

const DEFAULT_OPTIONS: &str =
    r#"{"type":"embed-options","theme":"classic","layout":"full","preview":false}"#;

fn payload_body(
    embeddable_type: &str,
    id: &str,
    embeddable: &str,
    playables: &str,
    rest: &str,
) -> String {
    format!(
        r#"{{"embed":{{"type":"embeds","id":"{EMBED}","embeddable_type":"{embeddable_type}","embeddable_id":{id},"embeddable":{embeddable},"playables":[{playables}]}},{rest}}}"#
    )
}

#[laravel::test(app = create)]
async fn the_probed_missing_embeds_answer_as_php_does(app: Application) {
    seed_users().await;

    for (target, body) in [
        (
            "/api/embeds/1/1",
            include_str!("php/get-api-embeds-embed-options/req-cf6f84a9db4d0e4b.json.body"),
        ),
        (
            "/api/embeds/99999999/99999999",
            include_str!("php/get-api-embeds-embed-options/req-f524f0ee15b49285.json.body"),
        ),
    ] {
        let response = app
            .get(target)
            .header("Host", PROBE_HOST)
            .header("Authorization", "Bearer 1|futago-1")
            .await;
        response
            .assert_status(404)
            .assert_header("content-type", "application/json");
        assert_same(&response.text(), body);
        assert_eq!(response.text(), body);
    }

    let missing_ulid = app.get(format!("/api/embeds/{EMBED}/1")).await;
    assert_exception(
        &missing_ulid,
        404,
        &format!(
            "{{\n    \"message\": \"No query results for model [App\\\\Models\\\\Embed] {EMBED}\"\n}}"
        ),
    );
}

#[laravel::test(app = create)]
async fn a_guest_reads_the_payload_of_each_embeddable(app: Application) {
    app.freeze_second();
    seed_users().await;
    seed_library().await;
    seed_playlist().await;
    run(
        "INSERT INTO playlist_song (id, playlist_id, song_id, user_id) \
         VALUES (1, '01a284c4-b0fc-73fb-b95b-45a16e67e4a7', \
         '01a284c4-b0fc-73fb-b95b-45a16e67e4a1', 1)",
    )
    .await;
    run("INSERT INTO favorites (id, user_id, favoriteable_id) \
         VALUES (1, 1, '01a284c4-b0fc-73fb-b95b-45a16e67e4a1')")
    .await;

    let path = payload_path(NO_OPTIONS);
    let song = embedded_song(&path, "");
    for (embeddable_type, id, embeddable) in [
        ("playable", Some(SONG), song.as_str()),
        (
            "album",
            Some(ALBUM),
            concat!(
                r#"{"type":"albums","id":"01jf00000000000000000000b1","name":"Bookends","#,
                r#""artist_id":"01jf00000000000000000000a1","artist_name":"Simon & Garfunkel","#,
                r#""cover":"https:\/\/cdn.koel.test\/storage\/images\/cover.webp","#,
                r#""small_cover":"https:\/\/cdn.koel.test\/storage\/images\/cover.webp","#,
                r#""year":1968}"#,
            ),
        ),
        (
            "artist",
            Some(ARTIST),
            concat!(
                r#"{"type":"artists","id":"01jf00000000000000000000a1","#,
                r#""name":"Simon & Garfunkel","image":null,"album_cover":null}"#,
            ),
        ),
        (
            "playlist",
            Some(PLAYLIST),
            concat!(
                r#"{"type":"playlists","id":"01a284c4-b0fc-73fb-b95b-45a16e67e4a7","#,
                r#""name":"Road Trip","description":"","cover":null}"#,
            ),
        ),
        (
            "favorites",
            None,
            r#"{"type":"favorites","owner_name":"Ada"}"#,
        ),
    ] {
        run("DELETE FROM embeds").await;
        seed_embed(USER, embeddable_type, id).await;

        let response = payload(&app, &path).await;

        response
            .assert_status(200)
            .assert_header("content-type", "application/json");
        let id = id.map_or("null".to_owned(), |id| format!("\"{id}\""));
        let rest = format!(r#""options":{DEFAULT_OPTIONS},"theme":null"#);
        assert_eq!(
            response.text(),
            payload_body(embeddable_type, &id, embeddable, &song, &rest)
        );
    }
}

#[laravel::test(app = create)]
async fn only_plus_customizes_the_theme_and_the_preview(app: Application) {
    app.freeze_second();
    seed_users().await;
    seed_library().await;
    seed_embed(USER, "playable", Some(SONG)).await;
    run(
        "INSERT INTO themes (id, user_id, name, thumbnail, properties) \
         VALUES ('01jf00000000000000000000t1', 1, 'Night', 'thumb.avif', \
         '{\"--color-fg\":\"#fff\",\"--color-bg\":\"#000\",\"--bg-image\":\"bg.avif\",\
         \"--font-size\":14.5}')",
    )
    .await;
    let path = payload_path(&format!(
        r#"a:3:{{s:6:"layout";s:7:"compact";s:7:"preview";b:1;s:5:"theme";s:26:"{THEME}";}}"#
    ));

    let community: Value = payload(&app, &path).await.json();
    assert_eq!(
        community["options"],
        json!({ "type": "embed-options", "theme": "classic", "layout": "compact", "preview": false })
    );
    assert_eq!(community["theme"], Value::Null);

    seed_plus().await;
    run(
        "INSERT INTO song_analyses (song_id, loudness, true_peak, waveform) \
         VALUES ('01a284c4-b0fc-73fb-b95b-45a16e67e4a1', -9.5, 1, '[]')",
    )
    .await;
    let song = embedded_song(&path, r#""loudness":-9.5,"true_peak":1,"#);
    let rest = concat!(
        r#""options":{"type":"embed-options","theme":"01jf00000000000000000000t1","#,
        r#""layout":"compact","preview":true},"theme":{"type":"themes","#,
        r##""id":"01jf00000000000000000000t1","name":"Night","thumbnail_color":"#000","##,
        r#""thumbnail_image":"https:\/\/cdn.koel.test\/storage\/images\/thumb.avif","#,
        r##""properties":{"--color-fg":"#fff","--color-bg":"#000","##,
        r#""--bg-image":"url(\"https:\/\/cdn.koel.test\/storage\/images\/bg.avif\")","#,
        r#""--color-highlight":"","--font-family":"","--font-size":"14.5px"},"is_custom":true}"#,
    );
    assert_eq!(
        payload(&app, &path).await.text(),
        payload_body("playable", &format!("\"{SONG}\""), &song, &song, rest)
    );

    run("UPDATE themes SET user_id = 2").await;
    let others_theme: Value = payload(&app, &path).await.json();
    assert_eq!(others_theme["options"]["theme"], THEME);
    assert_eq!(others_theme["theme"], Value::Null);
}

#[laravel::test(app = create)]
async fn favorites_keep_their_order_and_plus_skips_inaccessible_ones(app: Application) {
    seed_users().await;
    seed_library().await;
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
         '01a284c4-b0fc-73fb-b95b-45a16e67e4a3', '{\"link\":\"https://pod.test/1\"}')",
    )
    .await;
    run(
        "INSERT INTO favorites (id, user_id, favoriteable_id, position) VALUES \
         (1, 2, '01a284c4-b0fc-73fb-b95b-45a16e67e4a1', 1), \
         (2, 2, '01a284c4-b0fc-73fb-b95b-45a16e67e4a2', 0)",
    )
    .await;
    seed_embed(OTHER_USER, "favorites", None).await;

    let response = payload(&app, &payload_path(NO_OPTIONS)).await;
    let body: Value = response.json();
    let episode = body["embed"]["playables"][0].as_object().unwrap();
    let keys: Vec<&str> = episode.keys().map(String::as_str).collect();
    assert_eq!(
        keys[keys.len() - 5..],
        [
            "embed_stream_url",
            "episode_link",
            "episode_image",
            "podcast_title",
            "podcast_author"
        ]
    );
    assert_eq!(episode["type"], "episodes");
    assert_eq!(episode["podcast_author"], "Host");
    assert_eq!(playable_ids(&app).await, [EPISODE, SONG]);

    seed_plus().await;
    assert!(playable_ids(&app).await.is_empty());
    run("UPDATE songs SET is_public = true WHERE owner_id = 1").await;
    assert_eq!(playable_ids(&app).await, [SONG]);
    db::table("podcast_user")
        .insert(values! { user_id: OTHER_USER, podcast_id: PODCAST })
        .await
        .unwrap();
    assert_eq!(playable_ids(&app).await, [EPISODE, SONG]);
}

/// Songs `s1` to `s3` of user 1, the first played, favorited, rated and in a playlist.
async fn seed_smart_library() {
    for sql in [
        "INSERT INTO songs (id, title, title_sort, length, lyrics, path, mtime, year, owner_id, \
         album_name, created_at) VALUES \
         ('s1', 'Alpha', 'Alpha', 100, '', '1', 1, 1968, 1, 'Bookends', '2025-01-02 23:00:00'), \
         ('s2', 'Beta', 'Beta', 200, '', '2', 1, 1999, 1, 'Other', '2025-01-04 00:00:00'), \
         ('s3', 'Gamma', 'Gamma', 300, '', '3', 1, NULL, 1, NULL, now() AT TIME ZONE 'UTC')",
        "INSERT INTO interactions (id, user_id, song_id, play_count, last_played_at) \
         VALUES (1, 1, 's1', 5, '2025-01-02 00:00:00')",
        "INSERT INTO favorites (id, user_id, favoriteable_id) VALUES (1, 1, 's1')",
        "INSERT INTO ratings (id, user_id, rateable_id, rateable_type, rating) \
         VALUES (1, 1, 's1', 'playable', 4)",
        "INSERT INTO genres (id, public_id, name) VALUES (1, 'g1', 'Rock')",
        "INSERT INTO genre_song (song_id, genre_id) VALUES ('s1', 1)",
        "INSERT INTO playlist_song (id, playlist_id, song_id, user_id) \
         VALUES (1, '01a284c4-b0fc-73fb-b95b-45a16e67e4a7', 's1', 1)",
        "INSERT INTO playlists (id, name) VALUES ('01a284c4-b0fc-73fb-b95b-45a16e67e4a8', 'Smart')",
        "INSERT INTO playlist_user (user_id, playlist_id, role) \
         VALUES (1, '01a284c4-b0fc-73fb-b95b-45a16e67e4a8', 'owner')",
    ] {
        run(sql).await;
    }
}

const SMART_PLAYLIST: &str = "01a284c4-b0fc-73fb-b95b-45a16e67e4a8";

/// Gives the smart playlist these groups of `[model, operator, value]` rules.
async fn set_rules(groups: Value) {
    let groups: Vec<Value> = groups
        .as_array()
        .unwrap()
        .iter()
        .map(|rules| {
            let rules: Vec<Value> = rules
                .as_array()
                .unwrap()
                .iter()
                .map(|rule| json!({ "model": rule[0], "operator": rule[1], "value": rule[2] }))
                .collect();
            json!({ "id": SONG, "rules": rules })
        })
        .collect();
    let rules = Value::Array(groups).to_string();
    db::query!("UPDATE playlists SET rules = {rules} WHERE id = {SMART_PLAYLIST}")
        .update()
        .await
        .unwrap();
}

#[laravel::test(app = create)]
async fn a_smart_playlist_plays_the_songs_its_rules_match(app: Application) {
    seed_users().await;
    seed_playlist().await;
    seed_smart_library().await;
    seed_embed(USER, "playlist", Some(SMART_PLAYLIST)).await;

    for (groups, expected) in [
        (json!([[["title", "is", ["ALPHA"]]]]), "s1"),
        (json!([[["title", "contains", ["ET"]]]]), "s2"),
        (
            json!([
                [["title", "beginsWith", ["g"]]],
                [["title", "endsWith", ["HA"]]]
            ]),
            "s1 s3",
        ),
        (json!([[["album.name", "isNot", ["bookends"]]]]), "s2 s3"),
        (json!([[["album.name", "notContain", ["book"]]]]), "s2 s3"),
        (json!([[["year", "isBetween", [1960, "1970"]]]]), "s1"),
        (json!([[["year", "isNotBetween", [1960, 1970]]]]), "s2 s3"),
        (json!([[["year", "contains", ["99"]]]]), "s2"),
        (
            json!([[
                ["length", "isGreaterThan", [100]],
                ["length", "isLessThan", ["250.5"]]
            ]]),
            "s2",
        ),
        (json!([[["created_at", "is", ["2025-01-02"]]]]), "s1"),
        (json!([[["created_at", "isNot", ["2025-01-02"]]]]), "s2 s3"),
        (json!([[["created_at", "inLast", [7]]]]), "s3"),
        (json!([[["created_at", "notInLast", ["7"]]]]), "s1 s2"),
        (
            json!([[["interactions.last_played_at", "notInLast", [7]]]]),
            "s1 s2 s3",
        ),
        (
            json!([[["interactions.play_count", "isGreaterThan", [4]]]]),
            "s1",
        ),
        (json!([[["interactions.play_count", "is", [0]]]]), "s2 s3"),
        (json!([[["genre", "is", ["rock"]]]]), "s1"),
        (json!([[["genre", "isNot", ["rock"]]]]), "s2 s3"),
        (json!([[["favorite", "is", [true]]]]), "s1"),
        (json!([[["favorite", "is", [false]]]]), "s2 s3"),
        (json!([[["rating", "isBetween", [3, 5]]]]), "s1"),
        (json!([[["rating", "is", [0]]]]), "s2 s3"),
        (json!([[["playlist", "is", [PLAYLIST]]]]), "s1"),
        (json!([[["playlist", "isNot", [PLAYLIST]]]]), "s2 s3"),
        (json!([[], [["title", "is", ["alpha"]]]]), "s1"),
        (json!([[]]), "s1 s2 s3"),
    ] {
        set_rules(groups.clone()).await;
        assert_eq!(playable_ids(&app).await.join(" "), expected, "{groups}");
    }
}

#[laravel::test(app = create)]
async fn a_smart_playlist_is_ordered_and_limited(app: Application) {
    seed_users().await;
    seed_playlist().await;
    seed_smart_library().await;
    seed_embed(USER, "playlist", Some(SMART_PLAYLIST)).await;
    set_rules(json!([[]])).await;

    for (order, limit, unit, expected) in [
        (None, Some(2), Some("songs"), "s1 s2"),
        (Some("title"), Some(5), Some("minutes"), "s1 s2"),
        (Some("title"), Some(1), Some("hours"), "s1 s2 s3"),
        (Some("recently_added"), None, None, "s3 s2 s1"),
        (Some("least_played"), None, None, "s2 s3 s1"),
        (Some("most_played"), None, None, "s1 s2 s3"),
        (Some("recently_played"), None, None, "s1 s2 s3"),
        (Some("least_recently_played"), None, None, "s2 s3 s1"),
        (Some("highest_rated"), None, None, "s1 s2 s3"),
    ] {
        db::query!(
            "UPDATE playlists SET smart_order = {order}, smart_limit = {limit}, \
             smart_limit_unit = {unit} WHERE id = {SMART_PLAYLIST}"
        )
        .update()
        .await
        .unwrap();
        assert_eq!(playable_ids(&app).await.join(" "), expected, "{order:?}");
    }

    run("UPDATE playlists SET smart_order = 'random'").await;
    assert_eq!(playable_ids(&app).await.len(), 3);

    run("UPDATE playlists SET smart_order = NULL").await;
    run("INSERT INTO hidden_songs (id, user_id, song_id) VALUES (1, 1, 's2')").await;
    assert_eq!(playable_ids(&app).await, ["s1", "s2", "s3"]);
    seed_plus().await;
    assert_eq!(playable_ids(&app).await, ["s1", "s3"]);
}

#[laravel::test(app = create)]
async fn a_payload_is_not_found_once_its_owner_cannot_embed(app: Application) {
    seed_users().await;
    seed_library().await;
    seed_playlist().await;
    let path = payload_path(NO_OPTIONS);
    db::table("playlist_user")
        .insert(values! { user_id: OTHER_USER, playlist_id: PLAYLIST, role: "collaborator" })
        .await
        .unwrap();
    seed_embed(OTHER_USER, "playlist", Some(PLAYLIST)).await;
    payload(&app, &path).await.assert_status(200);

    run("DELETE FROM playlist_user WHERE user_id = 2").await;
    assert_exception(&payload(&app, &path).await, 404, NOT_FOUND);

    run("DELETE FROM playlists").await;
    assert_exception(&payload(&app, &path).await, 404, NOT_FOUND);

    run("UPDATE embeds SET embeddable_type = 'favorites', embeddable_id = NULL").await;
    payload(&app, &path).await.assert_status(200);
    run("UPDATE roles SET name = 'guest' WHERE id = 2").await;
    assert_exception(&payload(&app, &path).await, 404, NOT_FOUND);

    run("UPDATE roles SET name = 'user' WHERE id = 2").await;
    seed_plus().await;
    for (embeddable_type, id) in [("playable", SONG), ("album", ALBUM), ("artist", ARTIST)] {
        run("DELETE FROM embeds").await;
        seed_embed(OTHER_USER, embeddable_type, Some(id)).await;
        assert_exception(&payload(&app, &path).await, 404, NOT_FOUND);
    }
}

#[laravel::test(app = create)]
async fn unreadable_options_are_not_found(app: Application) {
    seed_users().await;
    seed_embed(USER, "favorites", None).await;

    let unreadable = format!("/api/embeds/{EMBED}/unreadable");
    for path in [
        unreadable,
        payload_path("s:3:\"cat\";"),
        payload_path("cat"),
    ] {
        assert_exception(&payload(&app, &path).await, 404, UNREADABLE);
    }
    assert_exception(
        &payload(&app, &payload_path(r#"a:1:{s:6:"layout";N;}"#)).await,
        500,
        SERVER_ERROR,
    );
}

#[laravel::test(app = create_with_embeds_disabled)]
async fn a_disabled_payload_is_not_found_after_a_missing_embed(app: Application) {
    seed_users().await;
    seed_embed(USER, "favorites", None).await;

    let response = payload(&app, &payload_path(NO_OPTIONS)).await;
    assert_exception(&response, 404, NOT_FOUND);
    let missing = payload(&app, "/api/embeds/1/1").await;
    assert!(missing.text().contains("No query results"));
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
