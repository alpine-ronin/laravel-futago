use laravel::db::{self, values};
use laravel::testing::prelude::*;

fn create() -> Application {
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

async fn status_with(app: &Application, authorization: &str) -> u16 {
    app.get("/api/playlist-folders")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", authorization)
        .await
        .status()
        .as_u16()
}

#[laravel::test(app = create)]
async fn the_token_is_read_as_laravels_bearer_token(app: Application) {
    seed_user_1().await;

    assert_eq!(status_with(&app, "bearer 1|futago-1").await, 200);
    assert_eq!(
        status_with(&app, "Basic x, Bearer 1|futago-1,other").await,
        200
    );
    assert_eq!(status_with(&app, "Bearer futago-1").await, 200);
    assert_eq!(status_with(&app, "Bearer 0").await, 401);
    assert_eq!(status_with(&app, "Token 1|futago-1").await, 401);
}

#[laravel::test(app = create)]
async fn an_expired_token_or_one_of_another_model_is_a_guest(app: Application) {
    seed_user_1().await;

    db::query!("UPDATE personal_access_tokens SET expires_at = '2000-01-01 00:00:00'")
        .update()
        .await
        .unwrap();
    assert_eq!(status_with(&app, "Bearer 1|futago-1").await, 401);

    db::query!("UPDATE personal_access_tokens SET expires_at = NULL, tokenable_type = 'playlist'")
        .update()
        .await
        .unwrap();
    assert_eq!(status_with(&app, "Bearer 1|futago-1").await, 401);
}

#[laravel::test(app = create)]
async fn a_valid_token_refreshes_last_used_at_once_a_minute(app: Application) {
    seed_user_1().await;
    let last_used_at = || async {
        db::query!("SELECT extract(epoch FROM last_used_at)::bigint FROM personal_access_tokens")
            .select_one_as::<Option<i64>>()
            .await
            .unwrap()
            .flatten()
    };

    assert_eq!(status_with(&app, "Bearer 1|futago-2").await, 401);
    assert_eq!(last_used_at().await, None);

    assert_eq!(status_with(&app, "Bearer 1|futago-1").await, 200);
    let now = laravel::now().timestamp().as_second();
    assert!(last_used_at().await.is_some_and(|at| (now - at).abs() <= 1));

    db::query!("UPDATE personal_access_tokens SET last_used_at = now() - interval '30 seconds'")
        .update()
        .await
        .unwrap();
    let recent = last_used_at().await;
    status_with(&app, "Bearer 1|futago-1").await;
    assert_eq!(last_used_at().await, recent);
}
