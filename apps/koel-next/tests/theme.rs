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
        .get("/api/themes")
        .header("Host", "127.0.0.1:8001")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-themes/req-3614dde233252b92.json.body"),
    );
}

#[laravel::test(app = create)]
async fn index_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user().await;

    app.get("/api/themes")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create)]
async fn index_answers_a_signed_in_user_with_the_community_license_404(app: Application) {
    seed_user().await;

    let response = app
        .get("/api/themes")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_status(404)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-themes/req-106d3d4ccfe2e634.json.body"),
    );
}

const THEME_ID: &str = "01jf0000000000000000000001";

async fn seed_theme() {
    db::table("themes")
        .insert(values! { id: THEME_ID, user_id: 1, name: "Midnight", properties: "{}" })
        .await
        .unwrap();
}

async fn assert_theme_is_kept() {
    let themes = db::query!("SELECT id FROM themes")
        .select_as::<String>()
        .await
        .unwrap();
    assert_eq!(themes, [THEME_ID]);
}

#[laravel::test(app = create)]
async fn destroy_answers_a_guest_or_a_forged_token_with_koels_unauthenticated_body(
    app: Application,
) {
    seed_user().await;
    seed_theme().await;

    let uri = format!("/api/themes/{THEME_ID}");
    for request in [
        app.delete(&uri),
        app.delete(&uri)
            .header("Authorization", "Bearer 1|futago-2"),
        app.delete("/api/themes/99999999"),
    ] {
        let response = request.header("Host", "127.0.0.1:8001").await;

        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert_theme_is_kept().await;
}

#[laravel::test(app = create)]
async fn destroy_answers_an_existing_theme_with_the_community_license_404(app: Application) {
    seed_user().await;
    seed_theme().await;

    let response = app
        .delete(format!("/api/themes/{THEME_ID}"))
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_status(404)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), "{\n    \"message\": \"\"\n}");
    assert_theme_is_kept().await;
}

#[laravel::test(app = create)]
async fn destroy_answers_a_missing_theme_with_the_model_not_found_404(app: Application) {
    seed_user().await;
    seed_theme().await;

    for (segment, id) in [
        ("99999999", "99999999"),
        ("01jf0000000000000000000002", "01jf0000000000000000000002"),
        ("a%00b", "a\\u0000b"),
    ] {
        let response = app
            .delete(format!("/api/themes/{segment}"))
            .header("Host", "127.0.0.1:8001")
            .header("Authorization", TOKEN_USER_1)
            .await;

        response
            .assert_status(404)
            .assert_header("content-type", "application/json");
        assert_eq!(
            response.text(),
            format!(
                "{{\n    \"message\": \"No query results for model [App\\\\Models\\\\Theme] {id}\"\n}}"
            ),
        );
    }
    assert_theme_is_kept().await;
}
