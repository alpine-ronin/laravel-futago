use std::time::Duration;

use laravel::db::{self, values};
use laravel::testing::TestResponse;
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

/// Users 1 to 3, each with the token of their id.
async fn seed_users() {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    for id in 1..=3 {
        db::table("users")
            .insert(values! {
                id: id,
                name: "Flavio Raynor",
                email: format!("user{id}@koel.test"),
                organization_id: "01jf0000000000000000000000",
            })
            .await
            .unwrap();
        app::testing::seed_sanctum_token(id).await.unwrap();
    }
}

async fn logout(app: &Application, authorization: &str) -> TestResponse {
    app.delete("/api/me")
        .header("Authorization", authorization)
        .await
}

async fn token_ids() -> Vec<i64> {
    db::query!("SELECT id FROM personal_access_tokens ORDER BY id")
        .select_as::<i64>()
        .await
        .unwrap()
}

#[laravel::test(app = create)]
async fn destroy_deletes_only_the_bearer_token(app: Application) {
    seed_users().await;

    let response = logout(&app, TOKEN_USER_1).await;

    response.assert_status(204);
    assert_eq!(response.text(), "");
    assert_eq!(token_ids().await, [2, 3]);
    app.get("/api/me")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(401);
}

#[laravel::test(app = create)]
async fn destroy_deletes_the_audio_token_created_with_the_api_token(app: Application) {
    const CACHE_KEY: &str = "app.composite-tokens.1|futago-1";
    seed_users().await;
    laravel::cache::put(CACHE_KEY, "2|futago-2", Duration::from_secs(60))
        .await
        .unwrap();

    logout(&app, TOKEN_USER_1).await.assert_status(204);

    assert_eq!(token_ids().await, [3]);
    assert_eq!(
        laravel::cache::get::<String>(CACHE_KEY).await.unwrap(),
        None
    );
}

#[laravel::test(app = create)]
async fn destroy_finds_a_token_without_its_id_and_stops_at_a_comma(app: Application) {
    seed_users().await;

    logout(&app, "Bearer futago-1").await.assert_status(204);
    logout(&app, "bearer 2|futago-2, other")
        .await
        .assert_status(204);

    assert_eq!(token_ids().await, [3]);
}

#[laravel::test(app = create)]
async fn destroy_answers_a_guest_or_a_forged_token_with_204_and_deletes_nothing(app: Application) {
    seed_users().await;

    let guest = app.delete("/api/me").await;
    let forged = logout(&app, "Bearer 1|futago-2").await;
    let unknown = logout(&app, "Bearer 99|futago-99").await;

    for response in [guest, forged, unknown] {
        response.assert_status(204);
        assert_eq!(response.text(), "");
    }
    assert_eq!(token_ids().await, [1, 2, 3]);
}

#[laravel::test(app = create)]
async fn destroy_fails_on_a_token_whose_id_is_not_an_integer(app: Application) {
    seed_users().await;

    logout(&app, "Bearer abc|futago-1").await.assert_status(500);

    assert_eq!(token_ids().await, [1, 2, 3]);
}

#[laravel::test(app = create)]
async fn the_eleventh_request_in_a_minute_is_throttled(app: Application) {
    for _ in 0..10 {
        app.delete("/api/me").await.assert_status(204);
    }

    app.delete("/api/me").await.assert_status(429);
}
