use laravel::testing::prelude::*;

const PHP_MANIFEST: &str =
    include_str!("php/get-manifest-remote-json/req-56c7a31a0c623838.json.body");

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .create()
}

#[laravel::test(app = create)]
async fn manifest_remote_answers_a_signed_in_user_with_the_php_manifest(app: Application) {
    let response = app
        .get("/manifest-remote.json")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", "Bearer 1|futago-1")
        .await;

    response
        .assert_status(200)
        .assert_header("content-type", "application/manifest+json");
    futago_laravel::php_page::assert_same(&response.text(), PHP_MANIFEST);
}

#[laravel::test(app = create)]
async fn manifest_remote_answers_a_guest_with_the_same_bytes(app: Application) {
    let response = app
        .get("/manifest-remote.json")
        .header("Host", "127.0.0.1:8001")
        .await;

    response
        .assert_status(200)
        .assert_header("content-type", "application/manifest+json");
    assert_eq!(response.text(), PHP_MANIFEST);
}
