use laravel::testing::prelude::*;
use serde_json::json;

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_NAME", "Chirper TDD"),
            ("CACHE_STORE", "memory"),
            ("SESSION_DRIVER", "memory"),
        ])
        .create()
}

/// `printf 'v1.1.1700000000' | openssl dgst -sha256 -hmac secret`, accepted with a long max age.
const SIGNED_USER_1: &str =
    "v1.1.1700000000.23c666bffe3fc56aa87e33775011c98f64a7c8d838292c02ad9d3c8c39852bd9";

fn create_with_identity_secret() -> Application {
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

#[laravel::test(app = create_with_identity_secret)]
async fn a_signed_in_user_is_redirected_to_the_dashboard(app: Application) {
    app.get("/login")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/dashboard");
}

#[laravel::test(app = create_with_identity_secret)]
async fn an_unsigned_or_forged_identity_is_treated_as_a_guest(app: Application) {
    app.get("/login")
        .header("X-Futago-Identity", "1")
        .await
        .assert_ok()
        .assert_see("Log in");
    app.get("/login")
        .header(
            "X-Futago-Identity",
            SIGNED_USER_1.replacen("v1.1.", "v1.2.", 1),
        )
        .await
        .assert_ok()
        .assert_see("Log in");
}

#[laravel::test(app = create)]
async fn login_screen_can_be_rendered(app: Application) {
    app.get("/login")
        .await
        .assert_ok()
        .assert_see("<title>Chirper TDD</title>")
        .assert_see(r#"<form method="POST" action="http://localhost/login">"#)
        .assert_see(r#"<input type="hidden" name="_token""#)
        .assert_see(r#"name="email""#)
        .assert_see(r#"autocomplete="current-password""#)
        .assert_see(r#"name="remember""#)
        .assert_see(r#"href="http://localhost/forgot-password""#)
        .assert_see("Forgot your password?")
        .assert_see("Log in")
        .assert_dont_see("text-green-600")
        .assert_dont_see("text-red-600");
}

#[laravel::test(app = create)]
async fn login_screen_shows_the_flashed_status_errors_and_old_email(app: Application) {
    app.get("/login")
        .with_session(json!({
            "status": "Your password has been reset.",
            "_old_input": { "email": "taylor@example.com" },
            "errors": { "default": { "email": ["These credentials do not match our records."] } },
        }))
        .await
        .assert_ok()
        .assert_see(r#"<div class="font-medium text-sm text-green-600 mb-4">"#)
        .assert_see("Your password has been reset.")
        .assert_see(r#"value="taylor@example.com""#)
        .assert_see(r#"<ul class="text-sm text-red-600 space-y-1 mt-2">"#)
        .assert_see("<li>These credentials do not match our records.</li>");
}
