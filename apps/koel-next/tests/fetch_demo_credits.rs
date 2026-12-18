use laravel::testing::prelude::*;

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .create()
}

#[laravel::test(app = create)]
async fn demo_credits_answer_a_signed_in_user_with_phps_empty_list(app: Application) {
    let response = app
        .get("/api/demo/credits")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", "Bearer 1|futago-1")
        .await;

    response
        .assert_ok()
        .assert_header("content-type", "application/json");
    futago_laravel::php_page::assert_same(
        &response.text(),
        include_str!("php/get-api-demo-credits/req-01eb0324194e28ac.json.body"),
    );
}

#[laravel::test(app = create)]
async fn demo_credits_are_open_to_guests(app: Application) {
    let response = app
        .get("/api/demo/credits")
        .header("Host", "127.0.0.1:8001")
        .await;

    response.assert_ok();
    assert_eq!(response.text(), "[]");
}
