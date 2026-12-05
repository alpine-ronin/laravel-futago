use laravel::testing::prelude::*;

fn test_app() -> Application {
    app::testing::create()
}

#[laravel::test(app = test_app)]
async fn contact_submission_requires_a_signed_identity(app: Application) {
    app.post("/contacts")
        .header("Sec-Fetch-Site", "same-origin")
        .await
        .assert_status(401);
}

#[laravel::test(app = test_app)]
async fn contact_submission_rejects_a_cross_site_request_without_a_csrf_token(app: Application) {
    app.post("/contacts")
        .header("Sec-Fetch-Site", "cross-site")
        .await
        .assert_status(419);
}
