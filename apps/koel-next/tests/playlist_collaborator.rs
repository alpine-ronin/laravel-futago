use laravel::db::{self, values};
use laravel::testing::prelude::*;

/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";

const PLAYLIST_URI: &str = "/api/playlists/01a284c4-b0fc-73fb-b95b-45a16e67e4a7/collaborators";

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

async fn seed_user() {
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

async fn seed_playlist() {
    db::table("playlists")
        .insert(values! { id: "01a284c4-b0fc-73fb-b95b-45a16e67e4a7", name: "Road Trip" })
        .await
        .unwrap();
}

#[laravel::test(app = create)]
async fn index_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app.get(PLAYLIST_URI).header("Host", "127.0.0.1:8001").await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-playlists-playlist-collaborators/req-15494fcead406cbe.json.body"),
    );
}

#[laravel::test(app = create)]
async fn index_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user().await;
    seed_playlist().await;

    app.get(PLAYLIST_URI)
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create)]
async fn index_answers_an_existing_playlist_with_the_community_license_404(app: Application) {
    seed_user().await;
    seed_playlist().await;

    let response = app
        .get(PLAYLIST_URI)
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_status(404)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-playlists-playlist-collaborators/req-4af0b7db59cd6fd8.json.body"),
    );
}

#[laravel::test(app = create)]
async fn index_answers_a_missing_playlist_with_the_model_not_found_404(app: Application) {
    seed_user().await;

    let response = app
        .get("/api/playlists/99999999/collaborators")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_status(404)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-playlists-playlist-collaborators/req-88dafdc3883274d2.json.body"),
    );
}
