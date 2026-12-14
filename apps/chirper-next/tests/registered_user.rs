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
async fn registration_screen_can_be_rendered(app: Application) {
    app.get("/register")
        .await
        .assert_ok()
        .assert_see("<title>Chirper TDD</title>")
        .assert_see(r#"<form method="POST" action="http://localhost/register">"#)
        .assert_see(r#"<input type="hidden" name="_token""#)
        .assert_see(r#"name="name""#)
        .assert_see(r#"autocomplete="name""#)
        .assert_see(r#"name="email""#)
        .assert_see(r#"autocomplete="username""#)
        .assert_see(r#"name="password""#)
        .assert_see(r#"name="password_confirmation""#)
        .assert_see(r#"autocomplete="new-password""#)
        .assert_see("Confirm Password")
        .assert_see(r#"href="http://localhost/login""#)
        .assert_see("Already registered?")
        .assert_see("Register")
        .assert_dont_see(r#"value="""#)
        .assert_dont_see("text-red-600");
}

#[laravel::test(app = create)]
async fn registration_screen_shows_the_flashed_errors_and_old_input(app: Application) {
    app.get("/register")
        .with_session(json!({
            "_old_input": { "name": "Taylor <Otwell>", "email": "taylor@example.com" },
            "errors": { "default": {
                "name": ["The name field is required."],
                "email": ["The email has already been taken."],
                "password": [
                    "The password field must be at least 8 characters.",
                    "The password field confirmation does not match.",
                ],
                "password_confirmation": ["The password confirmation field is required."],
            } },
        }))
        .await
        .assert_ok()
        .assert_see(r#"value="Taylor &lt;Otwell&gt;""#)
        .assert_see(r#"value="taylor@example.com""#)
        .assert_see(r#"<ul class="text-sm text-red-600 space-y-1 mt-2">"#)
        .assert_see("<li>The name field is required.</li>")
        .assert_see("<li>The email has already been taken.</li>")
        .assert_see("<li>The password field must be at least 8 characters.</li>")
        .assert_see("<li>The password field confirmation does not match.</li>")
        .assert_see("<li>The password confirmation field is required.</li>");
}

#[laravel::test(app = create)]
async fn a_signed_in_user_is_redirected_to_the_dashboard(app: Application) {
    app.get("/register")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/dashboard");
}

#[laravel::test(app = create)]
async fn an_unsigned_or_forged_identity_is_treated_as_a_guest(app: Application) {
    for identity in ["1".to_owned(), SIGNED_USER_1.replacen("v1.1.", "v1.2.", 1)] {
        app.get("/register")
            .header("X-Futago-Identity", identity)
            .await
            .assert_ok()
            .assert_see("Already registered?");
    }
}
