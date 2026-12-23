use app::http::handlers::reset_password::PasswordChanged;
use laravel::db::{self, values};
use laravel::http::client;
use laravel::mail;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const EMAIL: &str = "flavio@koel.test";
const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const PASSWORD: &str = " new-password ";
const INVALID_TOKEN: &str =
    r#"{"message":"Invalid or expired token.","errors":{"token":["Invalid or expired token."]}}"#;
const PWNED_PASSWORDS: &str = "api.pwnedpasswords.com/*";

fn create() -> Application {
    create_with_envs(&[("MAIL_MAILER", "resend")])
}

fn create_without_mailer() -> Application {
    create_with_envs(&[("MAIL_MAILER", "log")])
}

fn create_demo() -> Application {
    create_with_envs(&[("KOEL_DEMO", "true")])
}

/// Without a database, which can't be refreshed in production.
fn create_production() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("APP_ENV", "production")])
        .create()
}

fn create_with_envs(envs: &[(&'static str, &'static str)]) -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(envs.iter().copied())
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

async fn seed_user(id: i64, email: &str, invitation_token: Option<&str>) {
    db::query!(
        "INSERT INTO organizations (id, name) VALUES ('01jf0000000000000000000000', 'Koel') \
         ON CONFLICT DO NOTHING"
    )
    .update()
    .await
    .unwrap();
    db::table("users")
        .insert(values! {
            id: id,
            name: "Flavio <b>",
            email: email,
            password: "old",
            remember_token: "remembered",
            invitation_token: invitation_token,
            organization_id: "01jf0000000000000000000000",
        })
        .await
        .unwrap();
    app::testing::seed_sanctum_token(id).await.unwrap();
}

async fn seed_reset_token(age_in_seconds: i64) {
    let hashed = laravel::hash::make(TOKEN).await.unwrap().into_string();
    db::query!(
        "INSERT INTO password_resets (email, token, created_at) VALUES ({EMAIL}, {hashed}, \
         (now() AT TIME ZONE 'UTC') - {age_in_seconds} * interval '1 second')"
    )
    .update()
    .await
    .unwrap();
}

fn credentials() -> Value {
    json!({ "token": TOKEN, "email": EMAIL, "password": PASSWORD })
}

async fn password_of(user_id: i64) -> String {
    db::query!("SELECT password FROM users WHERE id = {user_id}")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap()
}

async fn reset_tokens() -> Vec<String> {
    db::query!("SELECT email FROM password_resets")
        .select_as::<String>()
        .await
        .unwrap()
}

async fn access_token_owners() -> Vec<i64> {
    db::query!("SELECT tokenable_id FROM personal_access_tokens")
        .select_as::<i64>()
        .await
        .unwrap()
}

async fn audits() -> Vec<String> {
    db::query!(
        "SELECT concat_ws(' ', event, auditable_type, auditable_id, coalesce(user_id::text, '-'), \
         url, user_agent, old_values, new_values) FROM audits ORDER BY id"
    )
    .select_as::<String>()
    .await
    .unwrap()
}

#[laravel::test(app = create)]
async fn a_valid_token_resets_the_password_once_and_signs_out_everywhere(app: Application) {
    seed_user(1, EMAIL, None).await;
    seed_user(2, "other@koel.test", None).await;
    seed_reset_token(3_500).await;
    let mails = mail::fake();

    let response = app
        .post("/api/reset-password")
        .header("Host", "koel.test")
        .header("User-Agent", "Futago")
        .json(credentials())
        .await;

    response.assert_status(204);
    assert_eq!(response.text(), "");
    let hash = password_of(1).await;
    assert!(hash.starts_with("$2y$"));
    assert!(laravel::hash::check(PASSWORD, &hash).await);
    assert_eq!(password_of(2).await, "old");
    let is_touched_and_still_remembered = db::query!(
        "SELECT updated_at IS NOT NULL AND remember_token = 'remembered' \
         AND invitation_accepted_at IS NULL FROM users WHERE id = 1"
    )
    .select_one_as::<bool>()
    .await
    .unwrap();
    assert_eq!(is_touched_and_still_remembered, Some(true));

    assert!(reset_tokens().await.is_empty());
    assert_eq!(access_token_owners().await, [2]);
    assert_eq!(
        audits().await,
        ["updated App\\Models\\User 1 - http://koel.test/api/reset-password Futago [] []"]
    );

    let sent = mails.sent::<PasswordChanged>();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].has_to(EMAIL));
    assert_eq!(sent[0].subject(), "Your password was changed");
    let html = sent[0].html().unwrap();
    assert!(html.contains("Hey Flavio &lt;b&gt;,"));
    assert!(html.contains("The password of your Koel account was changed."));

    let again = app.post("/api/reset-password").json(credentials()).await;
    again.assert_status(422);
    assert_eq!(again.text(), INVALID_TOKEN);
}

#[laravel::test(app = create)]
async fn the_audit_names_a_signed_in_user_whose_token_is_then_revoked(app: Application) {
    seed_user(1, EMAIL, None).await;
    seed_reset_token(0).await;
    let _mails = mail::fake();

    app.post("/api/reset-password")
        .header("Host", "koel.test")
        .header("User-Agent", "Futago")
        .header("Authorization", "Bearer 1|futago-1")
        .json(credentials())
        .await
        .assert_status(204);

    assert_eq!(
        audits().await,
        ["updated App\\Models\\User 1 1 http://koel.test/api/reset-password Futago [] []"]
    );
    assert!(access_token_owners().await.is_empty());
}

#[laravel::test(app = create_without_mailer)]
async fn a_prospect_accepts_its_invitation_and_no_mail_goes_to_the_log(app: Application) {
    seed_user(1, EMAIL, Some("invitation")).await;
    seed_reset_token(0).await;
    let mails = mail::fake();

    app.post("/api/reset-password")
        .json(credentials())
        .await
        .assert_status(204);

    mails.assert_nothing_sent();
    let has_accepted = db::query!(
        "SELECT invitation_token IS NULL \
         AND abs(extract(epoch FROM (now() AT TIME ZONE 'UTC') - invitation_accepted_at)) < 60 \
         FROM users WHERE id = 1"
    )
    .select_one_as::<bool>()
    .await
    .unwrap();
    assert_eq!(has_accepted, Some(true));

    let values = db::query!("SELECT old_values || new_values FROM audits")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap();
    let accepted_at = values
        .strip_prefix(r#"{"invitation_accepted_at":null}{"invitation_accepted_at":""#)
        .and_then(|rest| rest.strip_suffix(r#""}"#))
        .expect("the invitation date alone");
    assert_eq!(accepted_at.len(), "2026-01-01T00:00:00.000000Z".len());
}

#[laravel::test(app = create)]
async fn an_unknown_address_and_a_wrong_or_expired_token_get_the_same_answer(app: Application) {
    seed_user(1, EMAIL, None).await;
    seed_reset_token(3_605).await;
    let mails = mail::fake();

    let expired = app.post("/api/reset-password").json(credentials()).await;
    db::query!("DELETE FROM password_resets")
        .delete()
        .await
        .unwrap();
    seed_reset_token(0).await;
    let mut wrong_token = credentials();
    wrong_token["token"] = json!("wrong");
    let wrong_token = app.post("/api/reset-password").json(wrong_token).await;
    let mut unknown = credentials();
    unknown["email"] = json!("nobody@koel.test");
    let unknown = app.post("/api/reset-password").json(unknown).await;

    for response in [expired, wrong_token, unknown] {
        response
            .assert_status(422)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), INVALID_TOKEN);
    }
    assert_eq!(password_of(1).await, "old");
    assert_eq!(reset_tokens().await, [EMAIL]);
    assert_eq!(access_token_owners().await, [1]);
    assert!(audits().await.is_empty());
    mails.assert_nothing_sent();
}

#[laravel::test(app = create)]
async fn invalid_fields_answer_phps_validation_errors(app: Application) {
    for (body, expected) in [
        (
            json!({}),
            r#"{"message":"The token field is required. (and 1 more error)","errors":{"token":["The token field is required."],"email":["The email field is required."]}}"#,
        ),
        (
            json!({ "token": [], "email": " ", "password": "" }),
            r#"{"message":"The token field is required. (and 3 more errors)","errors":{"token":["The token field is required."],"email":["The email field is required."],"password":["The password must be a string.","The password must be at least 6 characters."]}}"#,
        ),
        (
            json!({ "token": TOKEN, "email": [EMAIL], "password": PASSWORD }),
            r#"{"message":"The email must be a valid email address.","errors":{"email":["The email must be a valid email address."]}}"#,
        ),
        (
            json!({ "token": TOKEN, "email": EMAIL, "password": "éàüöï" }),
            r#"{"message":"The password must be at least 6 characters.","errors":{"password":["The password must be at least 6 characters."]}}"#,
        ),
        (
            json!({ "token": TOKEN, "email": EMAIL, "password": 1_234_567 }),
            r#"{"message":"The password must be a string.","errors":{"password":["The password must be a string."]}}"#,
        ),
    ] {
        let response = app.post("/api/reset-password").json(&body).await;

        response
            .assert_status(422)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), expected, "{body}");
    }
}

#[laravel::test(app = create)]
async fn a_field_the_service_cannot_take_is_a_server_error(app: Application) {
    for body in [
        json!({ "token": TOKEN, "email": EMAIL }),
        json!({ "token": [TOKEN], "email": EMAIL, "password": PASSWORD }),
    ] {
        let response = app.post("/api/reset-password").json(&body).await;

        response.assert_status(500);
        assert_eq!(
            response.text(),
            "{\n    \"message\": \"Server Error\"\n}",
            "{body}"
        );
    }
}

#[laravel::test(app = create)]
async fn a_form_works_and_only_72_bytes_of_the_password_count(app: Application) {
    seed_user(1, EMAIL, None).await;
    seed_reset_token(0).await;
    let _mails = mail::fake();
    let password = "a".repeat(80);

    app.post("/api/reset-password")
        .form([("token", TOKEN), ("email", EMAIL), ("password", &password)])
        .await
        .assert_status(204);

    assert!(laravel::hash::check(&password, password_of(1).await).await);
}

#[laravel::test(app = create_production)]
async fn production_requires_a_strong_password_that_never_leaked(app: Application) {
    let http = client::fake().with(
        PWNED_PASSWORDS,
        client::response().body("0000000000000000000000000000000000A:3\r\n"),
    );
    // Once the password passes, an array token stops the request before the database.
    let mut body = json!({ "token": [TOKEN], "email": EMAIL, "password": "été" });

    let weak = app.post("/api/reset-password").json(&body).await;
    weak.assert_status(422);
    assert_eq!(
        weak.text(),
        r#"{"message":"The password must be at least 10 characters. (and 2 more errors)","errors":{"password":["The password must be at least 10 characters.","The password field must contain at least one symbol.","The password field must contain at least one number."]}}"#
    );
    http.assert_nothing_sent();

    body["password"] = json!("password-1");
    let unleaked = app.post("/api/reset-password").json(&body).await;
    unleaked.assert_status(500);

    let hash = futago_laravel::legacy_rate_limiter::sha1_hex("password-1").to_uppercase();
    http.assert_sent(|request| request.url().ends_with(&format!("/range/{}", &hash[..5])));
    drop(http);
    let _http = client::fake().with(
        PWNED_PASSWORDS,
        client::response().body(format!("{}:3\r\n", &hash[5..])),
    );
    let leaked = app.post("/api/reset-password").json(&body).await;
    leaked.assert_status(422);
    assert_eq!(
        leaked.text(),
        r#"{"message":"The given password has appeared in a data leak. Please choose a different password.","errors":{"password":["The given password has appeared in a data leak. Please choose a different password."]}}"#
    );
}

#[laravel::test(app = create)]
async fn the_eleventh_request_in_a_minute_is_throttled(app: Application) {
    for _ in 0..10 {
        app.post("/api/reset-password")
            .json(json!({}))
            .await
            .assert_status(422);
    }

    app.post("/api/reset-password")
        .json(json!({}))
        .await
        .assert_status(429);
}

#[laravel::test(app = create_demo)]
async fn demo_mode_refuses_everyone_but_admins(app: Application) {
    seed_user(1, EMAIL, None).await;

    let response = app.post("/api/reset-password").json(credentials()).await;
    response.assert_status(403);
    assert_eq!(
        response.text(),
        r#"{"message":"This action is disabled in demo mode."}"#
    );

    db::table("roles")
        .insert(values! { id: 1, name: "admin", guard_name: "web" })
        .await
        .unwrap();
    db::table("model_has_roles")
        .insert(values! { role_id: 1, model_type: "App\\Models\\User", model_id: 1 })
        .await
        .unwrap();
    let admin = app
        .post("/api/reset-password")
        .header("Authorization", "Bearer 1|futago-1")
        .json(credentials())
        .await;
    admin.assert_status(422);
    assert_eq!(admin.text(), INVALID_TOKEN);
}
