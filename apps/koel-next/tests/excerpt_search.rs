use laravel::db::{self, values};
use laravel::testing::prelude::*;

/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";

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

#[laravel::test(app = create)]
async fn index_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .get("/api/search")
        .header("Host", "127.0.0.1:8001")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-search/req-784916984458a48e.json.body"),
    );
}

#[laravel::test(app = create)]
async fn index_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user().await;

    app.get("/api/search?q=love")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create)]
async fn index_without_q_answers_the_required_validation_error(app: Application) {
    seed_user().await;

    let response = app
        .get("/api/search")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_status(422)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-search/req-0a0cc536e78e5248.json.body"),
    );
}

#[laravel::test(app = create)]
async fn index_with_a_blank_q_answers_the_required_validation_error(app: Application) {
    seed_user().await;

    app.get("/api/search?q=%20%20")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(422);
}

#[laravel::test(app = create)]
async fn index_answers_empty_collections_without_a_search_index(app: Application) {
    seed_user().await;

    let response = app
        .get("/api/search?q=love")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_status(200)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        r#"{"songs":[],"artists":[],"albums":[],"podcasts":[],"radio_stations":[]}"#,
    );
}
