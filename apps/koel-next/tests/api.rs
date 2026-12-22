use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .create()
}

#[laravel::test(app = create)]
async fn ping_answers_an_empty_html_page_like_php(app: Application) {
    let response = app.get("/api/ping").header("Host", "127.0.0.1:8014").await;

    response
        .assert_ok()
        .assert_header("content-type", "text/html; charset=utf-8");

    futago_laravel::php_page::assert_same(
        &response.text(),
        include_str!("php/get-api-ping/req-b20bb12d1d0ebce8.html"),
    );
}

/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";

#[laravel::test(app = create_with_legacy_schema)]
async fn album_song_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .get("/api/albums/01ma2c9c326wr56kyr4mqh001p/songs/01a284c4-b082-7c5a-9771-f46c8e181674")
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-albums-album-songs-song/req-c19914a90eb629b8.json.body"),
    );
}

#[laravel::test(app = create_with_legacy_schema)]
async fn album_song_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    app.get("/api/albums/01ma2c9c326wr56kyr4mqh001p/songs/01a284c4-b082-7c5a-9771-f46c8e181674")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn album_song_answers_a_signed_in_user_with_phps_server_error(app: Application) {
    seed_user_1().await;

    for (target, body) in [
        (
            "/api/albums/01ma2c9c326wr56kyr4mqh001p/songs/01a284c4-b082-7c5a-9771-f46c8e181674",
            include_str!("php/get-api-albums-album-songs-song/req-33137028fa74b4a2.json.body"),
        ),
        (
            "/api/albums/99999999/songs/99999999",
            include_str!("php/get-api-albums-album-songs-song/req-878f4df753e725f8.json.body"),
        ),
    ] {
        let response = app
            .get(target)
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), body);
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_album_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .get("/api/artists/01ma2c9c2fjzjvq0nwq6xyahes/albums/01ma2c9c326wr56kyr4mqh001p")
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-artists-artist-albums-album/req-9e7e9ad8c26665df.json.body"),
    );
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_album_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    app.get("/api/artists/01ma2c9c2fjzjvq0nwq6xyahes/albums/01ma2c9c326wr56kyr4mqh001p")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_album_answers_a_signed_in_user_with_phps_server_error(app: Application) {
    seed_user_1().await;

    for (target, body) in [
        (
            "/api/artists/01ma2c9c2fjzjvq0nwq6xyahes/albums/01ma2c9c326wr56kyr4mqh001p",
            include_str!("php/get-api-artists-artist-albums-album/req-e96d8f420feb58df.json.body"),
        ),
        (
            "/api/artists/99999999/albums/99999999",
            include_str!("php/get-api-artists-artist-albums-album/req-97f7853dc08901b6.json.body"),
        ),
    ] {
        let response = app
            .get(target)
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), body);
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_song_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .get("/api/artists/01ma2c9c2fjzjvq0nwq6xyahes/songs/01a284c4-b082-7c5a-9771-f46c8e181674")
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-artists-artist-songs-song/req-a631ccfc74e0472b.json.body"),
    );
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_song_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    app.get("/api/artists/01ma2c9c2fjzjvq0nwq6xyahes/songs/01a284c4-b082-7c5a-9771-f46c8e181674")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_song_answers_a_signed_in_user_with_phps_server_error(app: Application) {
    seed_user_1().await;

    for (target, body) in [
        (
            "/api/artists/01ma2c9c2fjzjvq0nwq6xyahes/songs/01a284c4-b082-7c5a-9771-f46c8e181674",
            include_str!("php/get-api-artists-artist-songs-song/req-85978a5f0b19d003.json.body"),
        ),
        (
            "/api/artists/99999999/songs/99999999",
            include_str!("php/get-api-artists-artist-songs-song/req-81c4d995910df5de.json.body"),
        ),
    ] {
        let response = app
            .get(target)
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), body);
    }
}

fn create_with_legacy_schema() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

async fn seed_user_1() {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    db::table("users")
        .insert(values! {
            id: 1,
            name: "Flavio Raynor",
            email: "admin@koel.test",
            password: "$2y$12$2s1oJ0j7mEJbYcUtl3ZQnuqXvUnVf1GXXl7b0kF0CTGh2Y8hHd9vK",
            public_id: "81c923bc-f3c1-4bf3-b0d4-85d5b015a22a",
            organization_id: "01jf0000000000000000000000",
        })
        .await
        .unwrap();
    app::testing::seed_sanctum_token(1).await.unwrap();
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_folder_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .get("/api/playlist-folders/1")
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-playlist-folders-playlist-folder/req-201ddc02166310e6.json.body"),
    );
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_folder_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    app.get("/api/playlist-folders/1")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_folder_answers_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    app.get("/api/playlist-folders/1")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_folder_answers_a_signed_in_user_with_phps_server_error(app: Application) {
    seed_user_1().await;

    for (target, body) in [
        (
            "/api/playlist-folders/1",
            include_str!(
                "php/get-api-playlist-folders-playlist-folder/req-605fd85de8b798e0.json.body"
            ),
        ),
        (
            "/api/playlist-folders/99999999",
            include_str!(
                "php/get-api-playlist-folders-playlist-folder/req-1c9c0646f0d6db97.json.body"
            ),
        ),
    ] {
        let response = app
            .get(target)
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), body);
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_folder_playlists_answer_a_guest_with_koels_unauthenticated_body(
    app: Application,
) {
    let response = app
        .get("/api/playlist-folders/1/playlists")
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!(
            "php/get-api-playlist-folders-playlist-folder-playlists/req-1e50eb91f4a8129a.json.body"
        ),
    );
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_folder_playlists_answer_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    app.get("/api/playlist-folders/1/playlists")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_folder_playlists_answer_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    app.get("/api/playlist-folders/1/playlists")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_folder_playlists_answer_a_signed_in_user_with_phps_server_error(
    app: Application,
) {
    seed_user_1().await;

    for (target, body) in [
        (
            "/api/playlist-folders/1/playlists",
            include_str!(
                "php/get-api-playlist-folders-playlist-folder-playlists/req-8b3effd46b752b7c.json.body"
            ),
        ),
        (
            "/api/playlist-folders/99999999/playlists",
            include_str!(
                "php/get-api-playlist-folders-playlist-folder-playlists/req-480a251947a6374f.json.body"
            ),
        ),
    ] {
        let response = app
            .get(target)
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), body);
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_folder_playlist_answers_a_guest_with_koels_unauthenticated_body(
    app: Application,
) {
    let response = app
        .get("/api/playlist-folders/1/playlists/01a284c4-b0fc-73fb-b95b-45a16e67e4a7")
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!(
            "php/get-api-playlist-folders-playlist-folder-playlists-playlist/req-e72aca5410987ac8.json.body"
        ),
    );
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_folder_playlist_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    app.get("/api/playlist-folders/1/playlists/01a284c4-b0fc-73fb-b95b-45a16e67e4a7")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_folder_playlist_answers_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    app.get("/api/playlist-folders/1/playlists/01a284c4-b0fc-73fb-b95b-45a16e67e4a7")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_folder_playlist_answers_a_signed_in_user_with_phps_server_error(
    app: Application,
) {
    seed_user_1().await;

    for (target, body) in [
        (
            "/api/playlist-folders/1/playlists/01a284c4-b0fc-73fb-b95b-45a16e67e4a7",
            include_str!(
                "php/get-api-playlist-folders-playlist-folder-playlists-playlist/req-8bb3ee1fff448692.json.body"
            ),
        ),
        (
            "/api/playlist-folders/99999999/playlists/99999999",
            include_str!(
                "php/get-api-playlist-folders-playlist-folder-playlists-playlist/req-70c1ae2b60ffc7e7.json.body"
            ),
        ),
    ] {
        let response = app
            .get(target)
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), body);
    }
}

const PLAYLIST_FOLDER_PLAYLIST: &str =
    "/api/playlist-folders/1/playlists/01a284c4-b0fc-73fb-b95b-45a16e67e4a7";

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_folder_playlist_update_answers_a_guest_with_koels_unauthenticated_body(
    app: Application,
) {
    for request in [
        app.put(PLAYLIST_FOLDER_PLAYLIST),
        app.patch(PLAYLIST_FOLDER_PLAYLIST),
    ] {
        let response = request.header("Host", "127.0.0.1:8014").await;

        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_folder_playlist_update_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    for request in [
        app.put(PLAYLIST_FOLDER_PLAYLIST),
        app.patch(PLAYLIST_FOLDER_PLAYLIST),
    ] {
        request
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", "Bearer 1|futago-2")
            .await
            .assert_status(401);
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_folder_playlist_update_answers_a_token_without_a_user_as_a_guest(
    app: Application,
) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    for request in [
        app.put(PLAYLIST_FOLDER_PLAYLIST),
        app.patch(PLAYLIST_FOLDER_PLAYLIST),
    ] {
        request
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .await
            .assert_status(401);
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_folder_playlist_update_answers_a_signed_in_user_with_phps_server_error(
    app: Application,
) {
    seed_user_1().await;

    for target in [
        PLAYLIST_FOLDER_PLAYLIST,
        "/api/playlist-folders/99999999/playlists/99999999",
    ] {
        for request in [app.put(target), app.patch(target)] {
            let response = request
                .header("Host", "127.0.0.1:8014")
                .header("Authorization", TOKEN_USER_1)
                .header("Content-Type", "application/json")
                .body(r#"{"name":"New Playlist"}"#)
                .await;

            response
                .assert_status(500)
                .assert_header("content-type", "application/json");
            assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
        }
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .get("/api/playlists/01a284c4-b0fc-73fb-b95b-45a16e67e4a7")
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-playlists-playlist/req-1a5519c235ffbd76.json.body"),
    );
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    app.get("/api/playlists/01a284c4-b0fc-73fb-b95b-45a16e67e4a7")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_answers_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    app.get("/api/playlists/01a284c4-b0fc-73fb-b95b-45a16e67e4a7")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_answers_a_signed_in_user_with_phps_server_error(app: Application) {
    seed_user_1().await;

    for (target, body) in [
        (
            "/api/playlists/01a284c4-b0fc-73fb-b95b-45a16e67e4a7",
            include_str!("php/get-api-playlists-playlist/req-9e6ff4a9114eadd0.json.body"),
        ),
        (
            "/api/playlists/99999999",
            include_str!("php/get-api-playlists-playlist/req-79d0ffac028857b2.json.body"),
        ),
    ] {
        let response = app
            .get(target)
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), body);
    }
}

const PLAYLIST_SONG: &str = "/api/playlists/01a284c4-b0fc-73fb-b95b-45a16e67e4a7/songs/01a284c4-b082-7c5a-9771-f46c8e181674";

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_song_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .get(PLAYLIST_SONG)
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-playlists-playlist-songs-song/req-b762ff47feacfd2f.json.body"),
    );
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_song_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    app.get(PLAYLIST_SONG)
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_song_answers_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    app.get(PLAYLIST_SONG)
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_song_answers_a_signed_in_user_with_phps_server_error(app: Application) {
    seed_user_1().await;

    for (target, body) in [
        (
            PLAYLIST_SONG,
            include_str!(
                "php/get-api-playlists-playlist-songs-song/req-253de460d6cbec4f.json.body"
            ),
        ),
        (
            "/api/playlists/99999999/songs/99999999",
            include_str!(
                "php/get-api-playlists-playlist-songs-song/req-0617dbc16f6ec3c9.json.body"
            ),
        ),
    ] {
        let response = app
            .get(target)
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), body);
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_song_update_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    for request in [app.put(PLAYLIST_SONG), app.patch(PLAYLIST_SONG)] {
        let response = request.header("Host", "127.0.0.1:8014").await;

        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_song_update_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    for request in [app.put(PLAYLIST_SONG), app.patch(PLAYLIST_SONG)] {
        request
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", "Bearer 1|futago-2")
            .await
            .assert_status(401);
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_song_update_answers_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    for request in [app.put(PLAYLIST_SONG), app.patch(PLAYLIST_SONG)] {
        request
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .await
            .assert_status(401);
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn playlist_song_update_answers_a_signed_in_user_with_phps_server_error(app: Application) {
    seed_user_1().await;

    for target in [PLAYLIST_SONG, "/api/playlists/99999999/songs/99999999"] {
        for request in [app.put(target), app.patch(target)] {
            let response = request
                .header("Host", "127.0.0.1:8014")
                .header("Authorization", TOKEN_USER_1)
                .header("Content-Type", "application/json")
                .body(r#"{"songs":["01a284c4-b082-7c5a-9771-f46c8e181674"]}"#)
                .await;

            response
                .assert_status(500)
                .assert_header("content-type", "application/json");
            assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
        }
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn album_delete_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .delete("/api/albums/1")
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn album_delete_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    app.delete("/api/albums/1")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn album_delete_answers_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    app.delete("/api/albums/1")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn album_delete_answers_a_signed_in_user_with_phps_server_error(app: Application) {
    seed_user_1().await;

    for target in ["/api/albums/1", "/api/albums/99999999"] {
        let response = app
            .delete(target)
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn album_store_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .post("/api/albums")
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn album_store_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    app.post("/api/albums")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn album_store_answers_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    app.post("/api/albums")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn album_store_answers_a_signed_in_user_with_phps_server_error(app: Application) {
    seed_user_1().await;

    let response = app
        .post("/api/albums")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .header("Content-Type", "application/json")
        .body(r#"{"name":"New Album"}"#)
        .await;

    response
        .assert_status(500)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
}

#[laravel::test(app = create_with_legacy_schema)]
async fn album_song_store_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .post("/api/albums/1/songs")
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn album_song_store_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    app.post("/api/albums/1/songs")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn album_song_store_answers_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    app.post("/api/albums/1/songs")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn album_song_store_answers_a_signed_in_user_with_phps_server_error(app: Application) {
    seed_user_1().await;

    let response = app
        .post("/api/albums/1/songs")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .header("Content-Type", "application/json")
        .body(r#"{"songs":["song-1"]}"#)
        .await;

    response
        .assert_status(500)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_delete_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .delete("/api/artists/1")
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_delete_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    app.delete("/api/artists/1")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_delete_answers_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    app.delete("/api/artists/1")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_delete_answers_a_signed_in_user_with_phps_server_error(app: Application) {
    seed_user_1().await;

    for target in ["/api/artists/1", "/api/artists/99999999"] {
        let response = app
            .delete(target)
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_store_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .post("/api/artists")
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_store_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    app.post("/api/artists")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_store_answers_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    app.post("/api/artists")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_store_answers_a_signed_in_user_with_phps_server_error(app: Application) {
    seed_user_1().await;

    let response = app
        .post("/api/artists")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .header("Content-Type", "application/json")
        .body(r#"{"name":"New Artist"}"#)
        .await;

    response
        .assert_status(500)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
}

const ALBUM_SONG: &str =
    "/api/albums/01ma2c9c326wr56kyr4mqh001p/songs/01a284c4-b082-7c5a-9771-f46c8e181674";

#[laravel::test(app = create_with_legacy_schema)]
async fn album_song_delete_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .delete(ALBUM_SONG)
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn album_song_delete_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    app.delete(ALBUM_SONG)
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn album_song_delete_answers_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    app.delete(ALBUM_SONG)
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn album_song_delete_answers_a_signed_in_user_with_phps_server_error(app: Application) {
    seed_user_1().await;

    for target in [ALBUM_SONG, "/api/albums/99999999/songs/99999999"] {
        let response = app
            .delete(target)
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn album_song_update_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    for request in [app.put(ALBUM_SONG), app.patch(ALBUM_SONG)] {
        let response = request.header("Host", "127.0.0.1:8014").await;

        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn album_song_update_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    for request in [app.put(ALBUM_SONG), app.patch(ALBUM_SONG)] {
        request
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", "Bearer 1|futago-2")
            .await
            .assert_status(401);
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn album_song_update_answers_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    for request in [app.put(ALBUM_SONG), app.patch(ALBUM_SONG)] {
        request
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .await
            .assert_status(401);
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn album_song_update_answers_a_signed_in_user_with_phps_server_error(app: Application) {
    seed_user_1().await;

    for target in [ALBUM_SONG, "/api/albums/99999999/songs/99999999"] {
        for request in [app.put(target), app.patch(target)] {
            let response = request
                .header("Host", "127.0.0.1:8014")
                .header("Authorization", TOKEN_USER_1)
                .await;

            response
                .assert_status(500)
                .assert_header("content-type", "application/json");
            assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
        }
    }
}

const ARTIST_ALBUM: &str =
    "/api/artists/01ma2c9c326wr56kyr4mqh001p/albums/01ma2c9c326wr56kyr4mqh001q";

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_album_delete_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .delete(ARTIST_ALBUM)
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_album_delete_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    app.delete(ARTIST_ALBUM)
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_album_delete_answers_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    app.delete(ARTIST_ALBUM)
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_album_delete_answers_a_signed_in_user_with_phps_server_error(app: Application) {
    seed_user_1().await;

    for target in [ARTIST_ALBUM, "/api/artists/99999999/albums/99999999"] {
        let response = app
            .delete(target)
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_album_update_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    for request in [app.put(ARTIST_ALBUM), app.patch(ARTIST_ALBUM)] {
        let response = request.header("Host", "127.0.0.1:8014").await;

        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_album_update_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    for request in [app.put(ARTIST_ALBUM), app.patch(ARTIST_ALBUM)] {
        request
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", "Bearer 1|futago-2")
            .await
            .assert_status(401);
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_album_update_answers_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    for request in [app.put(ARTIST_ALBUM), app.patch(ARTIST_ALBUM)] {
        request
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .await
            .assert_status(401);
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_album_update_answers_a_signed_in_user_with_phps_server_error(app: Application) {
    seed_user_1().await;

    for target in [ARTIST_ALBUM, "/api/artists/99999999/albums/99999999"] {
        for request in [app.put(target), app.patch(target)] {
            let response = request
                .header("Host", "127.0.0.1:8014")
                .header("Authorization", TOKEN_USER_1)
                .header("Content-Type", "application/json")
                .body(r#"{"name":"New Album"}"#)
                .await;

            response
                .assert_status(500)
                .assert_header("content-type", "application/json");
            assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
        }
    }
}

const ARTIST_ALBUMS: &str = "/api/artists/01ma2c9c326wr56kyr4mqh001p/albums";

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_album_store_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .post(ARTIST_ALBUMS)
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_album_store_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    app.post(ARTIST_ALBUMS)
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_album_store_answers_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    app.post(ARTIST_ALBUMS)
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_album_store_answers_a_signed_in_user_with_phps_server_error(app: Application) {
    seed_user_1().await;

    for target in [ARTIST_ALBUMS, "/api/artists/99999999/albums"] {
        let response = app
            .post(target)
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .header("Content-Type", "application/json")
            .body(r#"{"name":"New Album"}"#)
            .await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
    }
}

const ARTIST_SONG: &str =
    "/api/artists/01ma2c9c2fjzjvq0nwq6xyahes/songs/01a284c4-b082-7c5a-9771-f46c8e181674";

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_song_delete_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .delete(ARTIST_SONG)
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_song_delete_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    app.delete(ARTIST_SONG)
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_song_delete_answers_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    app.delete(ARTIST_SONG)
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_song_delete_answers_a_signed_in_user_with_phps_server_error(app: Application) {
    seed_user_1().await;

    for target in [ARTIST_SONG, "/api/artists/99999999/songs/99999999"] {
        let response = app
            .delete(target)
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_song_update_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    for request in [app.put(ARTIST_SONG), app.patch(ARTIST_SONG)] {
        let response = request.header("Host", "127.0.0.1:8014").await;

        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_song_update_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    for request in [app.put(ARTIST_SONG), app.patch(ARTIST_SONG)] {
        request
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", "Bearer 1|futago-2")
            .await
            .assert_status(401);
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_song_update_answers_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    for request in [app.put(ARTIST_SONG), app.patch(ARTIST_SONG)] {
        request
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .await
            .assert_status(401);
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_song_update_answers_a_signed_in_user_with_phps_server_error(app: Application) {
    seed_user_1().await;

    for target in [ARTIST_SONG, "/api/artists/99999999/songs/99999999"] {
        for request in [app.put(target), app.patch(target)] {
            let response = request
                .header("Host", "127.0.0.1:8014")
                .header("Authorization", TOKEN_USER_1)
                .header("Content-Type", "application/json")
                .body(r#"{"title":"New Song"}"#)
                .await;

            response
                .assert_status(500)
                .assert_header("content-type", "application/json");
            assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
        }
    }
}

const ARTIST_SONGS: &str = "/api/artists/01ma2c9c2fjzjvq0nwq6xyahes/songs";

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_song_store_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .post(ARTIST_SONGS)
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_song_store_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    app.post(ARTIST_SONGS)
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_song_store_answers_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    app.post(ARTIST_SONGS)
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn artist_song_store_answers_a_signed_in_user_with_phps_server_error(app: Application) {
    seed_user_1().await;

    for target in [ARTIST_SONGS, "/api/artists/99999999/songs"] {
        let response = app
            .post(target)
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .header("Content-Type", "application/json")
            .body(r#"{"title":"New Song"}"#)
            .await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn song_store_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .post("/api/songs")
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn song_store_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    app.post("/api/songs")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn song_store_answers_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    app.post("/api/songs")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn song_store_answers_a_signed_in_user_with_phps_server_error(app: Application) {
    seed_user_1().await;

    let response = app
        .post("/api/songs")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .header("Content-Type", "application/json")
        .body(r#"{"title":"New Song"}"#)
        .await;

    response
        .assert_status(500)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
}

fn assert_theme_update_is_not_allowed(response: &TestResponse, method: &str, theme: &str) {
    response
        .assert_status(405)
        .assert_header("content-type", "application/json")
        .assert_header("allow", "GET, HEAD, DELETE");
    assert_eq!(
        response.text(),
        format!(
            "{{\n    \"message\": \"The {method} method is not supported for route api/themes/{theme}. Supported methods: GET, HEAD, DELETE.\"\n}}"
        ),
    );
}

#[laravel::test(app = create_with_legacy_schema)]
async fn theme_update_answers_a_guest_with_phps_method_not_allowed(app: Application) {
    for (method, request) in [
        ("PUT", app.put("/api/themes/1?name=x")),
        ("PATCH", app.patch("/api/themes/1?name=x")),
    ] {
        let response = request.header("Host", "127.0.0.1:8014").await;

        assert_theme_update_is_not_allowed(&response, method, "1");
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn theme_update_answers_any_token_with_phps_method_not_allowed(app: Application) {
    seed_user_1().await;

    for token in [TOKEN_USER_1, "Bearer 1|futago-2"] {
        for theme in ["1", "99999999", "a%20b"] {
            let target = format!("/api/themes/{theme}");

            for (method, request) in [("PUT", app.put(&target)), ("PATCH", app.patch(&target))] {
                let response = request
                    .header("Host", "127.0.0.1:8014")
                    .header("Authorization", token)
                    .header("Content-Type", "application/json")
                    .body(r#"{"name":"New Theme"}"#)
                    .await;

                assert_theme_update_is_not_allowed(&response, method, theme);
            }
        }
    }
}

#[laravel::test(app = create_with_legacy_schema)]
async fn radio_station_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .get("/api/radio/stations/1")
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-radio-stations-station/req-0441464773a55597.json.body"),
    );
}

#[laravel::test(app = create_with_legacy_schema)]
async fn radio_station_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user_1().await;

    app.get("/api/radio/stations/1")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn radio_station_answers_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    app.get("/api/radio/stations/1")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_legacy_schema)]
async fn radio_station_answers_a_signed_in_user_with_phps_server_error(app: Application) {
    seed_user_1().await;

    for (target, body) in [
        (
            "/api/radio/stations/1",
            include_str!("php/get-api-radio-stations-station/req-b06ebdab5f9d8bf7.json.body"),
        ),
        (
            "/api/radio/stations/99999999",
            include_str!("php/get-api-radio-stations-station/req-92877e9362ea6996.json.body"),
        ),
    ] {
        let response = app
            .get(target)
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), body);
    }
}
