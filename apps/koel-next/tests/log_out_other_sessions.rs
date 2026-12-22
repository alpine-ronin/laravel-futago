use std::time::Duration;

use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use sha2::{Digest, Sha256};

const URI: &str = "/api/me/sessions/others";
/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";
const CACHE_KEY: &str = "app.composite-tokens.1|futago-1";

fn create() -> Application {
    create_with_demo("false")
}

fn create_demo() -> Application {
    create_with_demo("true")
}

fn create_with_demo(demo: &str) -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("KOEL_DEMO", demo)])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

/// Users 1 and 2 with the token of their id, then tokens 11 to 13 of user 1 and token 14, which
/// belongs to another model with id 1.
async fn seed_sessions() {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    for id in 1..=2 {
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
    for (id, tokenable_type) in [
        (11, "App\\Models\\User"),
        (12, "App\\Models\\User"),
        (13, "App\\Models\\User"),
        (14, "App\\Models\\Other"),
    ] {
        db::table("personal_access_tokens")
            .insert(values! {
                id: id,
                tokenable_type: tokenable_type,
                tokenable_id: 1,
                name: "Koel",
                token: hex::encode(Sha256::digest(format!("session-{id}").as_bytes())),
            })
            .await
            .unwrap();
    }
}

async fn cache_audio_token(audio_token: &str) {
    laravel::cache::put(CACHE_KEY, audio_token, Duration::from_secs(60))
        .await
        .unwrap();
}

async fn log_out_others(app: &Application, authorization: &str) -> TestResponse {
    app.delete(URI).header("Authorization", authorization).await
}

async fn token_ids() -> Vec<i64> {
    db::query!("SELECT id FROM personal_access_tokens ORDER BY id")
        .select_as::<i64>()
        .await
        .unwrap()
}

#[laravel::test(app = create)]
async fn destroy_keeps_the_current_api_and_audio_tokens(app: Application) {
    seed_sessions().await;
    cache_audio_token("11|session-11").await;

    let response = log_out_others(&app, TOKEN_USER_1).await;

    response.assert_status(204);
    assert_eq!(response.text(), "");
    assert_eq!(token_ids().await, [1, 2, 11, 14]);
    assert_eq!(
        laravel::cache::get::<String>(CACHE_KEY).await.unwrap(),
        Some("11|session-11".to_owned())
    );
}

#[laravel::test(app = create)]
async fn destroy_keeps_only_the_api_token_without_a_valid_audio_token(app: Application) {
    seed_sessions().await;
    cache_audio_token("11|forged").await;

    log_out_others(&app, TOKEN_USER_1).await.assert_status(204);

    assert_eq!(token_ids().await, [1, 2, 14]);
}

#[laravel::test(app = create)]
async fn destroy_keeps_the_current_session_whatever_the_header_form(app: Application) {
    seed_sessions().await;

    for authorization in [
        "Bearer futago-1",
        "bearer 1|futago-1, other",
        "Basic abc Bearer 1|futago-1",
    ] {
        log_out_others(&app, authorization).await.assert_status(204);
        assert_eq!(token_ids().await, [1, 2, 14], "{authorization}");
    }
}

#[laravel::test(app = create_demo)]
async fn destroy_answers_a_guest_or_a_forged_token_with_401_even_in_demo_mode(app: Application) {
    seed_sessions().await;

    let guest = app.delete(URI).await;
    let forged = log_out_others(&app, "Bearer 1|futago-2").await;

    for response in [guest, forged] {
        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert_eq!(token_ids().await, [1, 2, 11, 12, 13, 14]);
}

#[laravel::test(app = create_demo)]
async fn destroy_is_for_admins_only_in_demo_mode(app: Application) {
    seed_sessions().await;

    let response = log_out_others(&app, TOKEN_USER_1).await;

    response
        .assert_status(403)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        "{\n    \"message\": \"This action is disabled in demo mode.\"\n}",
    );
    assert_eq!(token_ids().await, [1, 2, 11, 12, 13, 14]);

    db::table("roles")
        .insert(values! { id: 1, name: "admin", guard_name: "web" })
        .await
        .unwrap();
    db::table("model_has_roles")
        .insert(values! { role_id: 1, model_type: "App\\Models\\User", model_id: 1 })
        .await
        .unwrap();

    log_out_others(&app, TOKEN_USER_1).await.assert_status(204);
    assert_eq!(token_ids().await, [1, 2, 14]);
}
