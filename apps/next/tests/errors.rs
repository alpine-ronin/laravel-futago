use laravel::testing::prelude::*;

fn test_app() -> Application {
    app::testing::create()
}

#[laravel::test(app = test_app)]
async fn a_missing_page_renders_the_laravel_minimal_error_view(app: Application) {
    app.get("/missing")
        .await
        .assert_status(404)
        .assert_see_html("<title>Not Found</title>")
        .assert_see_in_order(&["404", "Not Found"])
        .assert_dont_see("data-page");
}

#[laravel::test(app = test_app)]
async fn a_missing_write_target_renders_the_same_error_view(app: Application) {
    app.delete("/contacts/99999999")
        .await
        .assert_status(404)
        .assert_see_html("<title>Not Found</title>");
}
