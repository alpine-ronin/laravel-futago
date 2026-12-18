use laravel::testing::prelude::*;

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .create()
}

#[laravel::test(app = create)]
async fn google_callback_answers_a_bearer_token_with_the_community_license_404(app: Application) {
    let response = app
        .get("/auth/google/callback")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", "Bearer 1|futago-1")
        .await;

    response
        .assert_status(404)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-auth-google-callback/req-d989660964339728.json.body"),
    );
}

#[laravel::test(app = create)]
async fn google_callback_answers_a_guest_with_the_same_404(app: Application) {
    let response = app
        .get("/auth/google/callback?code=abc&state=xyz")
        .header("Host", "127.0.0.1:8001")
        .await;

    response
        .assert_status(404)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-auth-google-callback/req-d989660964339728.json.body"),
    );
}
