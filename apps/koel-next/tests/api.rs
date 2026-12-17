use laravel::testing::prelude::*;

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .create()
}

#[laravel::test(app = create)]
async fn ping_answers_an_empty_html_page_like_php(app: Application) {
    let response = app.get("/api/ping").header("Host", "127.0.0.1:8014").await;

    response
        .assert_ok()
        .assert_header("content-type", "text/html; charset=utf-8");

    futago_laravel::php_page::assert_same(
        &response.text(),
        include_str!("php/get-api-ping/req-b20bb12d1d0ebce8.html"),
    );
}
