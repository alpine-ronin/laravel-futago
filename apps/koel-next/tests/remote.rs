use laravel::testing::prelude::*;

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .create()
}

#[laravel::test(app = create)]
async fn remote_renders_the_php_remote_controller_page(app: Application) {
    let response = app.get("/remote").header("Host", "127.0.0.1:8014").await;

    response
        .assert_status(200)
        .assert_header("content-type", "text/html; charset=utf-8");
    futago_laravel::php_page::assert_same(
        &response.text(),
        include_str!("php/get-remote/req-0145ed511e593234.html"),
    );
}

#[laravel::test(app = create)]
async fn remote_answers_head_with_an_empty_body_like_php(app: Application) {
    let response = app
        .request("HEAD".parse().expect("HEAD is a method"), "/remote")
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(200)
        .assert_header("content-type", "text/html; charset=utf-8");
    assert_eq!(
        response.text(),
        include_str!("php/get-remote/req-812d3a038c760ad0.html")
    );
}
