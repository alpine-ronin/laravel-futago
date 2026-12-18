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

/// `printf 'v1.1.1700000000' | openssl dgst -sha256 -hmac secret`, accepted with a long max age.
const SIGNED_USER_1: &str =
    "v1.1.1700000000.23c666bffe3fc56aa87e33775011c98f64a7c8d838292c02ad9d3c8c39852bd9";

fn create_with_identity_secret() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("FUTAGO_IDENTITY_SECRET", "secret"),
            ("FUTAGO_IDENTITY_MAX_AGE", "4000000000"),
        ])
        .create()
}

#[laravel::test(app = create_with_identity_secret)]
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

#[laravel::test(app = create_with_identity_secret)]
async fn album_song_answers_a_forged_identity_as_a_guest(app: Application) {
    app.get("/api/albums/01ma2c9c326wr56kyr4mqh001p/songs/01a284c4-b082-7c5a-9771-f46c8e181674")
        .header("Host", "127.0.0.1:8014")
        .header(
            "X-Futago-Identity",
            SIGNED_USER_1.replacen("v1.1.", "v1.2.", 1),
        )
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_identity_secret)]
async fn album_song_answers_a_signed_in_user_with_phps_server_error(app: Application) {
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
            .header("X-Futago-Identity", SIGNED_USER_1)
            .await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), body);
    }
}

#[laravel::test(app = create_with_identity_secret)]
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

#[laravel::test(app = create_with_identity_secret)]
async fn artist_album_answers_a_forged_identity_as_a_guest(app: Application) {
    app.get("/api/artists/01ma2c9c2fjzjvq0nwq6xyahes/albums/01ma2c9c326wr56kyr4mqh001p")
        .header("Host", "127.0.0.1:8014")
        .header(
            "X-Futago-Identity",
            SIGNED_USER_1.replacen("v1.1.", "v1.2.", 1),
        )
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_identity_secret)]
async fn artist_album_answers_a_signed_in_user_with_phps_server_error(app: Application) {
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
            .header("X-Futago-Identity", SIGNED_USER_1)
            .await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), body);
    }
}

#[laravel::test(app = create_with_identity_secret)]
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

#[laravel::test(app = create_with_identity_secret)]
async fn artist_song_answers_a_forged_identity_as_a_guest(app: Application) {
    app.get("/api/artists/01ma2c9c2fjzjvq0nwq6xyahes/songs/01a284c4-b082-7c5a-9771-f46c8e181674")
        .header("Host", "127.0.0.1:8014")
        .header(
            "X-Futago-Identity",
            SIGNED_USER_1.replacen("v1.1.", "v1.2.", 1),
        )
        .await
        .assert_status(401);
}

#[laravel::test(app = create_with_identity_secret)]
async fn artist_song_answers_a_signed_in_user_with_phps_server_error(app: Application) {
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
            .header("X-Futago-Identity", SIGNED_USER_1)
            .await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), body);
    }
}
