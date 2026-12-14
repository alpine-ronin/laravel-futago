use laravel::testing::prelude::*;
use serde_json::json;

/// `printf 'v1.1.1700000000' | openssl dgst -sha256 -hmac secret`, accepted with a long max age.
const SIGNED_USER_1: &str =
    "v1.1.1700000000.23c666bffe3fc56aa87e33775011c98f64a7c8d838292c02ad9d3c8c39852bd9";

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_NAME", "Chirper TDD"),
            ("CACHE_STORE", "memory"),
            ("SESSION_DRIVER", "memory"),
            ("FUTAGO_IDENTITY_SECRET", "secret"),
            ("FUTAGO_IDENTITY_MAX_AGE", "4000000000"),
        ])
        .create()
}

#[laravel::test(app = create)]
async fn reset_password_link_screen_can_be_rendered(app: Application) {
    app.get("/forgot-password")
        .await
        .assert_ok()
        .assert_see("<title>Chirper TDD</title>")
        .assert_see(
            "Forgot your password? No problem. Just let us know your email address and we will \
             email you a password reset link that will allow you to choose a new one.",
        )
        .assert_see(r#"<form method="POST" action="http://localhost/forgot-password">"#)
        .assert_see(r#"<input type="hidden" name="_token""#)
        .assert_see(r#"name="email""#)
        .assert_see("Email Password Reset Link")
        .assert_dont_see("autocomplete=\"username\"")
        .assert_dont_see("text-green-600")
        .assert_dont_see("text-red-600");
}

#[laravel::test(app = create)]
async fn the_screen_shows_the_flashed_status_errors_and_old_email(app: Application) {
    app.get("/forgot-password")
        .with_session(json!({
            "status": "We have emailed your password reset link.",
            "_old_input": { "email": "taylor@example.com" },
            "errors": { "default": { "email": ["Please wait before retrying."] } },
        }))
        .await
        .assert_ok()
        .assert_see(r#"<div class="font-medium text-sm text-green-600 mb-4">"#)
        .assert_see("We have emailed your password reset link.")
        .assert_see(r#"value="taylor@example.com""#)
        .assert_see(r#"<ul class="text-sm text-red-600 space-y-1 mt-2">"#)
        .assert_see("<li>Please wait before retrying.</li>");
}

#[laravel::test(app = create)]
async fn a_signed_in_user_is_redirected_to_the_dashboard(app: Application) {
    app.get("/forgot-password")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/dashboard");
}

#[laravel::test(app = create)]
async fn an_unsigned_or_forged_identity_is_treated_as_a_guest(app: Application) {
    for identity in ["1".to_owned(), SIGNED_USER_1.replacen("v1.1.", "v1.2.", 1)] {
        app.get("/forgot-password")
            .header("X-Futago-Identity", identity)
            .await
            .assert_ok()
            .assert_see("Email Password Reset Link");
    }
}
