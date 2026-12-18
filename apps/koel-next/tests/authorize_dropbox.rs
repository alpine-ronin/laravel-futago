use laravel::testing::prelude::*;

/// `printf 'v1.1.1700000000' | openssl dgst -sha256 -hmac secret`, accepted with a long max age.
const SIGNED_USER_1: &str =
    "v1.1.1700000000.23c666bffe3fc56aa87e33775011c98f64a7c8d838292c02ad9d3c8c39852bd9";

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("FUTAGO_IDENTITY_SECRET", "secret"),
            ("FUTAGO_IDENTITY_MAX_AGE", "4000000000"),
        ])
        .create()
}

#[laravel::test(app = create)]
async fn dropbox_authorize_answers_a_signed_in_user_with_the_community_license_404(
    app: Application,
) {
    for (target, body) in [
        (
            "/dropbox/authorize/1",
            include_str!("php/get-dropbox-authorize-key/req-d22638f360008e7e.json.body"),
        ),
        (
            "/dropbox/authorize/99999999",
            include_str!("php/get-dropbox-authorize-key/req-8a1504fc01fa9249.json.body"),
        ),
    ] {
        let response = app
            .get(target)
            .header("Host", "127.0.0.1:8014")
            .header("X-Futago-Identity", SIGNED_USER_1)
            .await;

        response
            .assert_status(404)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), body);
    }
}

#[laravel::test(app = create)]
async fn dropbox_authorize_answers_a_guest_with_the_same_404(app: Application) {
    let response = app
        .get("/dropbox/authorize/1")
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(404)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-dropbox-authorize-key/req-d22638f360008e7e.json.body"),
    );
}
