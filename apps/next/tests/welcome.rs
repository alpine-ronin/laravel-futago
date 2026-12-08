use laravel::testing::prelude::*;

fn app_with_identity_secret() -> Application {
    app::testing::configure()
        .with_env("FUTAGO_IDENTITY_SECRET", "secret")
        .create()
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_dashboard_rejects_requests_without_an_identity(app: Application) {
    app.get("/").await.assert_redirect_to("/login");
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_dashboard_rejects_an_unsigned_identity(app: Application) {
    app.get("/")
        .header("X-Futago-Identity", "1")
        .await
        .assert_redirect_to("/login");
    app.get("/")
        .header("X-Futago-User", "1")
        .await
        .assert_redirect_to("/login");
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_dashboard_rejects_a_forged_identity(app: Application) {
    app.get("/")
        .header(
            "X-Futago-Identity",
            "v1.1.9999999999.23c666bffe3fc56aa87e33775011c98f64a7c8d838292c02ad9d3c8c39852bd9",
        )
        .await
        .assert_redirect_to("/login");
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_guest_expecting_json_gets_a_401(app: Application) {
    app.get("/")
        .header("Accept", "application/json")
        .await
        .assert_status(401)
        .assert_json(serde_json::json!({ "message": "Unauthenticated." }));
}
