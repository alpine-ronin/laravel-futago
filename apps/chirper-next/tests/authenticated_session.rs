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
