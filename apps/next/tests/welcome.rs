use laravel::testing::prelude::*;

#[laravel::test]
async fn the_dashboard_rejects_requests_without_a_local_test_user(app: Application) {
    app.get("/").await.assert_status(401);
}

#[laravel::test]
async fn the_dashboard_rejects_the_test_user_header_outside_local(app: Application) {
    app.get("/").header("X-Futago-User", "1").await.assert_status(401);
}
