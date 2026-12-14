use laravel::testing::prelude::*;
use serde_json::json;

/// `printf 'v1.1.1700000000' | openssl dgst -sha256 -hmac secret`, accepted with a long max age.
const SIGNED_USER_1: &str =
    "v1.1.1700000000.23c666bffe3fc56aa87e33775011c98f64a7c8d838292c02ad9d3c8c39852bd9";

const LINK: &str = "/reset-password/reset-token?email=test%40example.com";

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
async fn reset_password_screen_can_be_rendered(app: Application) {
    app.get(LINK)
        .await
        .assert_ok()
        .assert_see("<title>Chirper TDD</title>")
        .assert_see(r#"<form method="POST" action="http://localhost/reset-password">"#)
        .assert_see(r#"<input type="hidden" name="_token""#)
        .assert_see(r#"<input type="hidden" name="token" value="reset-token">"#)
        .assert_see(r#"value="test@example.com""#)
        .assert_see(r#"autofocus="autofocus" autocomplete="username""#)
        .assert_see(r#"name="password" required="required" autocomplete="new-password""#)
        .assert_see(
            r#"name="password_confirmation" required="required" autocomplete="new-password""#,
        )
        .assert_see("Confirm Password")
        .assert_see("Reset Password")
        .assert_dont_see("text-red-600");
}

#[laravel::test(app = create)]
async fn the_email_is_left_out_when_the_link_has_none(app: Application) {
    for query in ["", "?email=", "?email[]=test%40example.com"] {
        app.get(format!("/reset-password/reset-token{query}"))
            .await
            .assert_ok()
            .assert_see(r#"name="email" required="required""#)
            .assert_dont_see("test@example.com");
    }
}

#[laravel::test(app = create)]
async fn the_token_and_email_are_escaped(app: Application) {
    app.get("/reset-password/%22%3E%3Cb%3E?email=%22%3E%3Ci%3E")
        .await
        .assert_ok()
        .assert_see(r#"name="token" value="&quot;&gt;&lt;b&gt;""#)
        .assert_dont_see_html("<b>")
        .assert_dont_see_html("<i>");
}

#[laravel::test(app = create)]
async fn the_screen_shows_the_flashed_errors_and_prefers_the_old_email(app: Application) {
    app.get(LINK)
        .with_session(json!({
            "_old_input": { "email": "taylor@example.com" },
            "errors": { "default": {
                "email": ["This password reset token is invalid."],
                "password": ["The password field confirmation does not match."],
            } },
        }))
        .await
        .assert_ok()
        .assert_see(r#"value="taylor@example.com""#)
        .assert_dont_see("test@example.com")
        .assert_see(r#"<ul class="text-sm text-red-600 space-y-1 mt-2">"#)
        .assert_see("<li>This password reset token is invalid.</li>")
        .assert_see("<li>The password field confirmation does not match.</li>");
}

#[laravel::test(app = create)]
async fn a_signed_in_user_is_redirected_to_the_dashboard(app: Application) {
    app.get(LINK)
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/dashboard");
}

#[laravel::test(app = create)]
async fn an_unsigned_or_forged_identity_is_treated_as_a_guest(app: Application) {
    for identity in ["1".to_owned(), SIGNED_USER_1.replacen("v1.1.", "v1.2.", 1)] {
        app.get(LINK)
            .header("X-Futago-Identity", identity)
            .await
            .assert_ok()
            .assert_see("Reset Password");
    }
}
