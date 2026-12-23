use app::http::handlers::confirm::TwoFactorEnabled;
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
const PATH: &str = "/api/me/two-factor/confirm";
const EMAIL: &str = "flavio@koel.test";

/// RFC 6238's test secret, whose password at `NOW` is `TOTP`.
const SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
const NOW: i64 = 1_234_567_890;
const NOW_STORED: &str = "2009-02-13 23:31:30";
const TOTP: &str = "005924";

const RECOVERY_CODES: &str = r#"["AAAA BBBB","CCCC DDDD"]"#;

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

/// Users 1 and 2, both enrolled but not confirmed, at `NOW`. Returns the columns of user 1.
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
        db::query!("UPDATE users SET two_factor_secret = {secret} WHERE id = {id}")
            .update()
            .await
            .unwrap();
    }
    app::testing::seed_sanctum_token(1).await.unwrap();
    app.travel_to(Timestamp::from_second(NOW).unwrap());
    stored(1).await
}

/// Stores raw recovery codes and a confirmation time for user 1.
async fn set_confirmed(codes: &str, confirmed_at: &str) {
    db::query!(
        "UPDATE users SET two_factor_recovery_codes = {codes}, \
         two_factor_confirmed_at = CAST({confirmed_at} AS timestamp) WHERE id = 1"
    )
    .update()
    .await
    .unwrap();
}

async fn confirm(app: &Application, body: Value) -> TestResponse {
    app.post(PATH)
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

async fn audits() -> Vec<Audit> {
    db::query!(
        "SELECT concat_ws(' ', event, auditable_type, auditable_id, user_type, user_id, url, \
         user_agent) AS summary, old_values, new_values FROM audits ORDER BY id"
    )
    .select_as::<Audit>()
    .await
    .unwrap()
}

fn json_of(audited: &str) -> Value {
    serde_json::from_str(audited).unwrap()
}

/// Asserts the whole body and that user 1 is confirmed with its codes, which it returns as stored.
async fn assert_confirmed(response: &TestResponse, before: &Stored) -> String {
    response
        .assert_ok()
        .assert_header("content-type", "application/json");
    let codes: Vec<String> =
        serde_json::from_value(response.json()["recovery_codes"].clone()).unwrap();
    assert_eq!(
        response.text(),
        format!(r#"{{"recovery_codes":["{}"]}}"#, codes.join(r#"",""#)),
    );
    assert_eq!(codes.len(), 8);
    for code in &codes {
        let groups: Vec<&str> = code.split(' ').collect();
        assert_eq!(groups.len(), 8, "{code}");
        assert!(
            groups.iter().all(|group| group.len() == 4
                && group
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())),
            "{code}",
        );
    }
    let distinct: std::collections::HashSet<&String> = codes.iter().collect();
    assert_eq!(distinct.len(), 8);

    let user = stored(1).await;
    assert_eq!(user.secret, before.secret);
    assert_eq!(user.confirmed_at.as_deref(), Some(NOW_STORED));
    assert_eq!(user.updated_at.as_deref(), Some(NOW_STORED));
    let encrypted = user.codes.unwrap();
    assert_eq!(
        decrypt_string(&encrypted).unwrap(),
        serde_json::to_string(&codes).unwrap(),
    );
    encrypted
}

async fn assert_unchanged(before: &Stored) {
    assert_eq!(&stored(1).await, before);
    assert!(audits().await.is_empty());
}

#[laravel::test(app = create)]
async fn store_confirms_two_factor_for_a_one_time_password_audits_it_and_notifies(
    app: Application,
) {
    let before = seed_users(&app).await;
    let other = stored(2).await;
    let mails = mail::fake();

    let response = confirm(&app, json!({ "code": format!(" {TOTP} ") })).await;
    let codes = assert_confirmed(&response, &before).await;

    assert_eq!(stored(2).await, other);
    let audits = audits().await;
    assert_eq!(audits.len(), 1);
    assert_eq!(
        audits[0].summary,
        format!("updated App\\Models\\User 1 App\\Models\\User 1 http://{HOST}{PATH} Futago"),
    );
    assert_eq!(
        audits[0].old_values,
        r#"{"two_factor_recovery_codes":null,"two_factor_confirmed_at":null}"#,
    );
    assert_eq!(
        json_of(&audits[0].new_values),
        json!({ "two_factor_recovery_codes": codes, "two_factor_confirmed_at": NOW_STORED }),
    );

    let sent = mails.sent::<TwoFactorEnabled>();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].has_to(EMAIL));
    assert_eq!(sent[0].subject(), "Two-factor authentication was turned on");
    let html = sent[0].html().unwrap();
    assert!(html.contains("Hey Flavio &lt;b&gt;,"));
    assert!(html.contains("Two-factor authentication was turned on for your Koel account."));
    assert!(html.contains("If this wasn't expected, change your password right away."));
}

#[laravel::test(app = create_without_mailer)]
async fn store_consumes_a_recovery_code_before_confirming_again(app: Application) {
    const CONFIRMED_AT: &str = "2009-01-02 03:04:05";
    seed_users(&app).await;
    set_confirmed(&encrypt_string(RECOVERY_CODES).unwrap(), CONFIRMED_AT).await;
    let before = stored(1).await;
    let mails = mail::fake();

    let response = confirm(&app, json!({ "code": "CC CCDD\tDD" })).await;
    let codes = assert_confirmed(&response, &before).await;

    mails.assert_nothing_sent();
    let audits = audits().await;
    assert_eq!(audits.len(), 2);
    assert_eq!(
        json_of(&audits[0].old_values),
        json!({ "two_factor_recovery_codes": before.codes }),
    );
    let consumed = json_of(&audits[0].new_values);
    let remaining = consumed["two_factor_recovery_codes"].as_str().unwrap();
    assert_eq!(decrypt_string(remaining).unwrap(), r#"["AAAA BBBB"]"#);
    assert_eq!(
        json_of(&audits[1].old_values),
        json!({ "two_factor_recovery_codes": remaining, "two_factor_confirmed_at": CONFIRMED_AT }),
    );
    assert_eq!(
        json_of(&audits[1].new_values),
        json!({ "two_factor_recovery_codes": codes, "two_factor_confirmed_at": NOW_STORED }),
    );
}

#[laravel::test(app = create_without_mailer)]
async fn store_audits_only_the_codes_when_confirmed_again_within_the_second(app: Application) {
    seed_users(&app).await;
    set_confirmed(&encrypt_string(RECOVERY_CODES).unwrap(), NOW_STORED).await;
    let before = stored(1).await;

    let response = confirm(&app, json!({ "code": TOTP })).await;
    let codes = assert_confirmed(&response, &before).await;

    let audits = audits().await;
    assert_eq!(audits.len(), 1);
    assert_eq!(
        json_of(&audits[0].old_values),
        json!({ "two_factor_recovery_codes": before.codes }),
    );
    assert_eq!(
        json_of(&audits[0].new_values),
        json!({ "two_factor_recovery_codes": codes }),
    );
}

#[laravel::test(app = create)]
async fn store_refuses_an_invalid_code(app: Application) {
    let before = seed_users(&app).await;
    let mails = mail::fake();

    let response = confirm(&app, json!({ "code": "000000" })).await;

    response
        .assert_status(422)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), r#"{"message":"Invalid code."}"#);
    assert_unchanged(&before).await;
    mails.assert_nothing_sent();
}

#[laravel::test(app = create)]
async fn store_refuses_any_code_of_a_user_who_has_not_enrolled(app: Application) {
    seed_users(&app).await;
    db::query!("UPDATE users SET two_factor_secret = NULL WHERE id = 1")
        .update()
        .await
        .unwrap();
    let before = stored(1).await;

    let response = confirm(&app, json!({ "code": TOTP })).await;

    response.assert_status(422);
    assert_eq!(response.text(), r#"{"message":"Invalid code."}"#);
    assert_unchanged(&before).await;
}

#[laravel::test(app = create)]
async fn store_validates_the_code(app: Application) {
    const REQUIRED: &str = r#"{"message":"The code field is required.","errors":{"code":["The code field is required."]}}"#;
    const STRING: &str = r#"{"message":"The code must be a string.","errors":{"code":["The code must be a string."]}}"#;
    let before = seed_users(&app).await;

    for (body, expected) in [
        (json!({}), REQUIRED),
        (json!({ "code": null }), REQUIRED),
        (json!({ "code": "  " }), REQUIRED),
        (json!({ "code": [] }), REQUIRED),
        (json!({ "code": 5924 }), STRING),
        (json!({ "code": [TOTP] }), STRING),
        (json!({ "code": { "0": TOTP } }), STRING),
    ] {
        let response = confirm(&app, body.clone()).await;

        response
            .assert_status(422)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), expected, "{body}");
    }
    assert_unchanged(&before).await;
}

#[laravel::test(app = create)]
async fn store_fails_on_unreadable_two_factor_columns(app: Application) {
    seed_users(&app).await;
    let mails = mail::fake();
    let secret = encrypt_string(SECRET).unwrap();

    for (secret, codes) in [
        ("unreadable", None),
        // The password is right, but Eloquent compares the codes when it saves them.
        (secret.as_str(), Some("unreadable")),
    ] {
        db::query!(
            "UPDATE users SET two_factor_secret = {secret}, two_factor_recovery_codes = {codes} \
             WHERE id = 1"
        )
        .update()
        .await
        .unwrap();
        let before = stored(1).await;

        let response = confirm(&app, json!({ "code": TOTP })).await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
        assert_unchanged(&before).await;
    }
    mails.assert_nothing_sent();
}

#[laravel::test(app = create_demo)]
async fn store_answers_a_guest_or_a_forged_token_with_401_even_in_demo_mode(app: Application) {
    let before = seed_users(&app).await;

    for request in [
        app.post(PATH),
        app.post(PATH).header("Authorization", "Bearer 1|futago-2"),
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
async fn store_is_for_admins_only_in_demo_mode(app: Application) {
    let before = seed_users(&app).await;

    // Refused before the missing code is.
    let response = confirm(&app, json!({})).await;

    response
        .assert_status(403)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        "{\n    \"message\": \"This action is disabled in demo mode.\"\n}",
    );
    assert_unchanged(&before).await;

    db::table("roles")
        .insert(values! { id: 1, name: "admin", guard_name: "web" })
        .await
        .unwrap();
    db::table("model_has_roles")
        .insert(values! { role_id: 1, model_type: "App\\Models\\User", model_id: 1 })
        .await
        .unwrap();
    assert_confirmed(&confirm(&app, json!({ "code": TOTP })).await, &before).await;
}
