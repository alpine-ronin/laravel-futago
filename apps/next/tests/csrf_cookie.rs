use laravel::testing::prelude::*;

#[laravel::test]
async fn the_csrf_cookie_route_is_an_empty_no_content(app: Application) {
    app.get("/sanctum/csrf-cookie")
        .header("Accept", "text/html")
        .await
        .assert_no_content()
        .assert_header_missing("content-type")
        .assert_cookie_present("XSRF-TOKEN");
    app.get("/sanctum/csrf-cookie")
        .header("Accept", "application/json")
        .await
        .assert_no_content()
        .assert_header("content-type", "application/json");
}
