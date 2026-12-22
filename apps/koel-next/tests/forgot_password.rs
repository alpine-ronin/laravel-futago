use app::http::handlers::forgot_password::ResetPassword;
use laravel::db::{self, values};
use laravel::mail;
use laravel::testing::prelude::*;

const EMAIL: &str = "flavio@koel.test";
const REQUIRED: &str = r#"{"message":"The email field is required.","errors":{"email":["The email field is required."]}}"#;
const INVALID: &str = r#"{"message":"The email must be a valid email address.","errors":{"email":["The email must be a valid email address."]}}"#;

fn create() -> Application {
    create_with_envs(&[])
}

fn create_demo() -> Application {
    create_with_envs(&[("KOEL_DEMO", "true")])
}

fn create_with_clean_urls() -> Application {
    create_with_envs(&[("CLEAN_URLS_ENABLED", "true")])
}

fn create_with_envs(envs: &[(&'static str, &'static str)]) -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("APP_URL", "https://music.example.com/")])
        .with_envs(envs.iter().copied())
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

async fn seed_user() {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    db::table("users")
        .insert(values! {
            id: 1,
            name: "Flavio <b>",
            email: EMAIL,
            password: "",
            organization_id: "01jf0000000000000000000000",
        })
        .await
        .unwrap();
}

async fn stored_tokens() -> Vec<String> {
    db::query!("SELECT token FROM password_resets WHERE email = {EMAIL}")
        .select_as::<String>()
        .await
        .unwrap()
}

fn base64_decode(encoded: &str) -> String {
    const ALPHABET: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    let (mut bits, mut count, mut bytes) = (0_usize, 0, Vec::new());
    for character in encoded.trim_end_matches('=').chars() {
        bits = (bits << 6 | ALPHABET.find(character).unwrap()) & 0xffff;
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push(u8::try_from(bits >> count & 0xff).unwrap());
        }
    }
    String::from_utf8(bytes).unwrap()
}

#[laravel::test(app = create)]
async fn a_reset_link_on_app_url_is_mailed_whatever_the_request_host(app: Application) {
    seed_user().await;
    let mails = mail::fake();

    let response = app
        .post("/api/forgot-password")
        .header("X-Forwarded-Host", "evil.example")
        .json(serde_json::json!({ "email": format!(" {EMAIL} ") }))
        .await;

    response.assert_status(204);
    assert_eq!(response.text(), "");

    let sent = mails.sent::<ResetPassword>();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].has_to(EMAIL));
    assert_eq!(sent[0].subject(), "Reset your Koel password");
    let html = sent[0].html().unwrap();
    assert!(html.contains("Hey Flavio &lt;b&gt;,"));
    assert!(html.contains("The link expires in 60 minutes."));
    let url = &sent[0].mailable().url;
    assert!(html.contains(&format!("href=\"{url}\"")));

    let payload = url
        .strip_prefix("https://music.example.com/#/reset-password/")
        .expect("Koel's client URL");
    let payload = base64_decode(payload);
    let token = payload
        .strip_prefix("flavio@koel.test|")
        .expect("the email before the token");
    assert_eq!(token.len(), 64);
    let hashes = stored_tokens().await;
    assert_eq!(hashes.len(), 1);
    assert!(laravel::hash::check(token, &hashes[0]).await);

    let is_current = db::query!(
        "SELECT abs(extract(epoch FROM (now() AT TIME ZONE 'UTC') - created_at)) < 60 \
         FROM password_resets WHERE email = {EMAIL}"
    )
    .select_one_as::<bool>()
    .await
    .unwrap();
    assert_eq!(is_current, Some(true));
}

#[laravel::test(app = create_with_clean_urls)]
async fn clean_urls_drop_the_hash_from_the_link(app: Application) {
    seed_user().await;
    let mails = mail::fake();

    app.post("/api/forgot-password")
        .json(serde_json::json!({ "email": EMAIL }))
        .await
        .assert_status(204);

    assert!(
        mails.sent::<ResetPassword>()[0]
            .mailable()
            .url
            .starts_with("https://music.example.com/reset-password/")
    );
}

#[laravel::test(app = create)]
async fn a_second_request_replaces_the_token_without_waiting(app: Application) {
    seed_user().await;
    let mails = mail::fake();

    let mut hashes = Vec::new();
    for _ in 0..2 {
        app.post("/api/forgot-password")
            .json(serde_json::json!({ "email": EMAIL }))
            .await
            .assert_status(204);
        hashes.push(stored_tokens().await);
    }

    mails.assert_sent_times::<ResetPassword>(2);
    assert_eq!(hashes[1].len(), 1);
    assert_ne!(hashes[0], hashes[1]);
}

#[laravel::test(app = create)]
async fn an_address_without_an_account_gets_the_same_answer(app: Application) {
    let mails = mail::fake();

    let response = app
        .post("/api/forgot-password")
        .json(serde_json::json!({ "email": "foo@bar.com" }))
        .await;

    response.assert_status(204);
    assert_eq!(response.text(), "");
    mails.assert_nothing_sent();
}

#[laravel::test(app = create)]
async fn a_missing_or_invalid_email_answers_phps_validation_error(app: Application) {
    for (body, expected) in [
        (serde_json::json!({}), REQUIRED),
        (serde_json::json!({ "email": "  " }), REQUIRED),
        (serde_json::json!({ "email": [] }), REQUIRED),
        (serde_json::json!({ "email": "foo" }), INVALID),
        (serde_json::json!({ "email": 12 }), INVALID),
        (serde_json::json!({ "email": [EMAIL] }), INVALID),
    ] {
        let response = app.post("/api/forgot-password").json(&body).await;

        response
            .assert_status(422)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), expected, "{body}");
    }

    let response = app
        .post("/api/forgot-password")
        .form([("email[]", EMAIL)])
        .await;
    response.assert_status(422);
    assert_eq!(response.text(), INVALID);
}

#[laravel::test(app = create)]
async fn the_eleventh_request_in_a_minute_is_throttled(app: Application) {
    for _ in 0..10 {
        app.post("/api/forgot-password")
            .json(serde_json::json!({}))
            .await
            .assert_status(422);
    }

    let response = app
        .post("/api/forgot-password")
        .header("Accept", "application/json")
        .json(serde_json::json!({}))
        .await;

    response.assert_status(429);
    assert_eq!(response.text(), r#"{"message":"Too Many Attempts."}"#);
}

#[laravel::test(app = create_demo)]
async fn demo_mode_refuses_everyone_but_admins(app: Application) {
    seed_user().await;
    let mails = mail::fake();
    let request = || {
        app.post("/api/forgot-password")
            .json(serde_json::json!({ "email": EMAIL }))
    };

    let response = request().await;
    response.assert_status(403);
    assert_eq!(
        response.text(),
        r#"{"message":"This action is disabled in demo mode."}"#
    );

    app::testing::seed_sanctum_token(1).await.unwrap();
    request()
        .header("Authorization", "Bearer 1|futago-1")
        .await
        .assert_status(403);
    mails.assert_nothing_sent();

    db::table("roles")
        .insert(values! { id: 1, name: "admin", guard_name: "web" })
        .await
        .unwrap();
    db::table("model_has_roles")
        .insert(values! { role_id: 1, model_type: "App\\Models\\User", model_id: 1 })
        .await
        .unwrap();
    request()
        .header("Authorization", "Bearer 1|futago-1")
        .await
        .assert_status(204);
    mails.assert_sent_times::<ResetPassword>(1);
}
