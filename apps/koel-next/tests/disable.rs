use app::http::handlers::disable::TwoFactorDisabled;
use laravel::crypt::{decrypt_string, encrypt_string};
use laravel::db::{self, values};
use laravel::mail;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};

/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";
const HOST: &str = "127.0.0.1:8001";
const PATH: &str = "/api/me/two-factor";
const EMAIL: &str = "flavio@koel.test";

/// RFC 6238's test secret, whose password at `NOW` is `TOTP`.
const SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
const NOW: i64 = 1_234_567_890;
const TOTP: &str = "005924";

const RECOVERY_CODES: &str = r#"["AAAA BBBB","CCCC DDDD"]"#;
const CONFIRMED_AT: &str = "2009-01-02 03:04:05";

fn create() -> Application {
    create_with_envs("resend", "false")
}

fn create_without_mailer() -> Application {
    create_with_envs("log", "false")
}

fn create_demo() -> Application {
    create_with_envs("log", "true")
}

fn create_with_envs(mailer: &str, demo: &str) -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            (
                "APP_KEY",
                "base64:NObpYeJPZGYzFbO6ACVLDgnCiyMjW6xEnE2PpoezaOg=",
            ),
            ("MAIL_MAILER", mailer),
            ("KOEL_DEMO", demo),
        ])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

/// The two-factor columns as stored.
#[derive(db::FromRow, Debug, PartialEq)]
struct Stored {
    secret: Option<String>,
    codes: Option<String>,
    confirmed_at: Option<String>,
    updated_at: Option<String>,
}

async fn stored(user_id: i64) -> Stored {
    db::query!(
        "SELECT two_factor_secret AS secret, two_factor_recovery_codes AS codes, \
         two_factor_confirmed_at::text AS confirmed_at, updated_at::text AS updated_at \
         FROM users WHERE id = {user_id}"
    )
    .select_one_as::<Stored>()
    .await
    .unwrap()
    .unwrap()
}

/// Users 1 and 2, both with two-factor, at `NOW`. Returns the columns of user 1.
async fn seed_users(app: &Application) -> Stored {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    for (id, email) in [(1, EMAIL), (2, "other@koel.test")] {
        db::table("users")
            .insert(values! {
                id: id,
                name: "Flavio <b>",
                email: email,
                organization_id: "01jf0000000000000000000000",
            })
            .await
            .unwrap();
        let secret = encrypt_string(SECRET).unwrap();
        let codes = encrypt_string(RECOVERY_CODES).unwrap();
        db::query!(
            "UPDATE users SET two_factor_secret = {secret}, two_factor_recovery_codes = {codes}, \
             two_factor_confirmed_at = CAST({CONFIRMED_AT} AS timestamp) WHERE id = {id}"
        )
        .update()
        .await
        .unwrap();
    }
    app::testing::seed_sanctum_token(1).await.unwrap();
    app.travel_to(Timestamp::from_second(NOW).unwrap());
    stored(1).await
}

async fn disable(app: &Application, body: Value) -> TestResponse {
    app.delete(PATH)
        .header("Host", HOST)
        .header("User-Agent", "Futago")
        .header("Authorization", TOKEN_USER_1)
        .json(&body)
        .await
}

#[derive(db::FromRow)]
struct Audit {
    summary: String,
    old_values: String,
    new_values: String,
}

impl Audit {
    fn old(&self) -> Value {
        serde_json::from_str(&self.old_values).unwrap()
    }
}

async fn audits() -> Vec<Audit> {
    db::query!(
        "SELECT concat_ws(' ', event, auditable_type, auditable_id, user_type, user_id, url, \
         user_agent) AS summary, old_values, new_values FROM audits ORDER BY id"
    )
    .select_as::<Audit>()
    .await
    .unwrap()
}

async fn assert_disabled(response: &TestResponse) {
    response.assert_status(204);
    assert_eq!(response.text(), "");
    assert_eq!(
        stored(1).await,
        Stored {
            secret: None,
            codes: None,
            confirmed_at: None,
            updated_at: Some("2009-02-13 23:31:30".to_owned()),
        }
    );
}

async fn assert_unchanged(before: &Stored) {
    assert_eq!(&stored(1).await, before);
    assert!(audits().await.is_empty());
}

#[laravel::test(app = create)]
async fn destroy_clears_two_factor_for_a_one_time_password_audits_it_and_notifies(
    app: Application,
) {
    let before = seed_users(&app).await;
    let other = stored(2).await;
    let mails = mail::fake();

    assert_disabled(&disable(&app, json!({ "code": format!(" {TOTP} ") })).await).await;

    assert_eq!(stored(2).await, other);
    let audits = audits().await;
    assert_eq!(audits.len(), 1);
    assert_eq!(
        audits[0].summary,
        format!("updated App\\Models\\User 1 App\\Models\\User 1 http://{HOST}{PATH} Futago"),
    );
    assert_eq!(
        audits[0].old(),
        json!({
            "two_factor_secret": before.secret,
            "two_factor_recovery_codes": before.codes,
            "two_factor_confirmed_at": CONFIRMED_AT,
        })
    );
    assert_eq!(
        audits[0].new_values,
        r#"{"two_factor_secret":null,"two_factor_recovery_codes":null,"two_factor_confirmed_at":null}"#,
    );

    let sent = mails.sent::<TwoFactorDisabled>();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].has_to(EMAIL));
    assert_eq!(
        sent[0].subject(),
        "Two-factor authentication was turned off"
    );
    let html = sent[0].html().unwrap();
    assert!(html.contains("Hey Flavio &lt;b&gt;,"));
    assert!(html.contains("Two-factor authentication was turned off for your Koel account."));
}

#[laravel::test(app = create_without_mailer)]
async fn destroy_consumes_a_recovery_code_first_and_audits_only_what_was_set(app: Application) {
    seed_users(&app).await;
    db::query!(
        "UPDATE users SET two_factor_secret = NULL, two_factor_confirmed_at = NULL WHERE id = 1"
    )
    .update()
    .await
    .unwrap();
    let before = stored(1).await;
    let mails = mail::fake();

    assert_disabled(&disable(&app, json!({ "code": "CC CCDD\tDD" })).await).await;

    mails.assert_nothing_sent();
    let audits = audits().await;
    assert_eq!(audits.len(), 2);
    assert_eq!(
        audits[0].old(),
        json!({ "two_factor_recovery_codes": before.codes })
    );
    let consumed: Value = serde_json::from_str(&audits[0].new_values).unwrap();
    let remaining = consumed["two_factor_recovery_codes"].as_str().unwrap();
    assert_eq!(decrypt_string(remaining).unwrap(), r#"["AAAA BBBB"]"#);
    assert_eq!(audits[1].old(), consumed);
    assert_eq!(
        audits[1].new_values,
        r#"{"two_factor_recovery_codes":null}"#
    );
}

#[laravel::test(app = create)]
async fn destroy_refuses_an_invalid_code(app: Application) {
    let before = seed_users(&app).await;
    let mails = mail::fake();

    for code in ["000000", "cccc dddd", "CCCC"] {
        let response = disable(&app, json!({ "code": code })).await;

        response
            .assert_status(422)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"message":"Invalid code."}"#);
    }
    assert_unchanged(&before).await;
    mails.assert_nothing_sent();
}

#[laravel::test(app = create)]
async fn destroy_validates_the_code(app: Application) {
    const REQUIRED: &str = r#"{"message":"The code field is required.","errors":{"code":["The code field is required."]}}"#;
    const STRING: &str = r#"{"message":"The code must be a string.","errors":{"code":["The code must be a string."]}}"#;
    let before = seed_users(&app).await;

    for (body, expected) in [
        (json!({}), REQUIRED),
        (json!({ "code": "  " }), REQUIRED),
        (json!({ "code": [] }), REQUIRED),
        (json!({ "code": 5924 }), STRING),
        (json!({ "code": [TOTP] }), STRING),
    ] {
        let response = disable(&app, body.clone()).await;

        response
            .assert_status(422)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), expected, "{body}");
    }
    assert_unchanged(&before).await;
}

#[laravel::test(app = create)]
async fn destroy_fails_on_an_unreadable_secret(app: Application) {
    seed_users(&app).await;
    db::query!("UPDATE users SET two_factor_secret = 'unreadable' WHERE id = 1")
        .update()
        .await
        .unwrap();
    let before = stored(1).await;

    let response = disable(&app, json!({ "code": TOTP })).await;

    response
        .assert_status(500)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
    assert_unchanged(&before).await;
}

#[laravel::test(app = create)]
async fn destroy_answers_a_guest_or_a_forged_token_with_401(app: Application) {
    let before = seed_users(&app).await;

    for request in [
        app.delete(PATH),
        app.delete(PATH)
            .header("Authorization", "Bearer 1|futago-2"),
    ] {
        let response = request.json(json!({ "code": TOTP })).await;

        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert_unchanged(&before).await;
}

#[laravel::test(app = create_demo)]
async fn destroy_is_allowed_in_demo_mode(app: Application) {
    seed_users(&app).await;

    assert_disabled(&disable(&app, json!({ "code": TOTP })).await).await;
}
