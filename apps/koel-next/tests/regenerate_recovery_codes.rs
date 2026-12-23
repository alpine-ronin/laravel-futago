use laravel::crypt::{decrypt_string, encrypt_string};
use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};

/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";
const HOST: &str = "127.0.0.1:8001";
const PATH: &str = "/api/me/two-factor/recovery-codes";

/// RFC 6238's test secret, whose password at `NOW` is `TOTP`.
const SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
const NOW: i64 = 1_234_567_890;
const TOTP: &str = "005924";

const RECOVERY_CODES: &str = r#"["AAAA BBBB","CCCC DDDD","EEEE FFFF"]"#;

fn create() -> Application {
    create_with_demo("false")
}

fn create_demo() -> Application {
    create_with_demo("true")
}

fn create_with_demo(demo: &str) -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            (
                "APP_KEY",
                "base64:NObpYeJPZGYzFbO6ACVLDgnCiyMjW6xEnE2PpoezaOg=",
            ),
            ("KOEL_DEMO", demo),
        ])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

/// Users 1 and 2 without two-factor, at `NOW`.
async fn seed_users(app: &Application) {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    for (id, email) in [(1, "flavio@koel.test"), (2, "other@koel.test")] {
        db::table("users")
            .insert(values! {
                id: id,
                name: "Flavio Raynor",
                email: email,
                organization_id: "01jf0000000000000000000000",
            })
            .await
            .unwrap();
    }
    app::testing::seed_sanctum_token(1).await.unwrap();
    app.travel_to(Timestamp::from_second(NOW).unwrap());
}

/// Stores raw column values for user 1.
async fn set_two_factor(secret: Option<&str>, codes: Option<&str>) {
    db::query!(
        "UPDATE users SET two_factor_secret = {secret}, two_factor_recovery_codes = {codes} \
         WHERE id = 1"
    )
    .update()
    .await
    .unwrap();
}

/// Gives user 1 `SECRET` and `RECOVERY_CODES`, and returns the codes as stored.
async fn enable_two_factor() -> String {
    let codes = encrypt_string(RECOVERY_CODES).unwrap();
    set_two_factor(Some(&encrypt_string(SECRET).unwrap()), Some(&codes)).await;
    codes
}

async fn regenerate(app: &Application, body: Value) -> TestResponse {
    app.post(PATH)
        .header("Host", HOST)
        .header("User-Agent", "Futago")
        .header("Authorization", TOKEN_USER_1)
        .json(&body)
        .await
}

#[derive(db::FromRow)]
struct Stored {
    codes: Option<String>,
    updated_at: Option<String>,
}

async fn stored(user_id: i64) -> Stored {
    db::query!(
        "SELECT two_factor_recovery_codes AS codes, updated_at::text AS updated_at \
         FROM users WHERE id = {user_id}"
    )
    .select_one_as::<Stored>()
    .await
    .unwrap()
    .unwrap()
}

#[derive(db::FromRow)]
struct Audit {
    summary: String,
    old_values: String,
    new_values: String,
}

impl Audit {
    fn old_codes(&self) -> Value {
        codes_of(&self.old_values)
    }

    fn new_codes(&self) -> Value {
        codes_of(&self.new_values)
    }
}

/// The raw recovery codes an audit records, asserting that it records nothing else.
fn codes_of(audited: &str) -> Value {
    let mut values: Value = serde_json::from_str(audited).unwrap();
    assert_eq!(values.as_object().unwrap().len(), 1);
    values["two_factor_recovery_codes"].take()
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

/// Asserts the whole body and that user 1 now has its codes, which it returns as stored.
async fn assert_regenerated(response: &TestResponse) -> String {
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
    assert_eq!(user.updated_at.as_deref(), Some("2009-02-13 23:31:30"));
    let encrypted = user.codes.unwrap();
    assert_eq!(
        decrypt_string(&encrypted).unwrap(),
        serde_json::to_string(&codes).unwrap(),
    );
    encrypted
}

async fn assert_unchanged(codes: Option<&str>) {
    let user = stored(1).await;
    assert_eq!(user.codes.as_deref(), codes);
    assert_eq!(user.updated_at, None);
    assert!(audits().await.is_empty());
}

fn assert_server_error(response: &TestResponse) {
    response
        .assert_status(500)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
}

#[laravel::test(app = create)]
async fn store_replaces_the_recovery_codes_for_a_one_time_password_and_audits_it(app: Application) {
    seed_users(&app).await;
    let old = enable_two_factor().await;

    let new =
        assert_regenerated(&regenerate(&app, json!({ "code": format!(" {TOTP} ") })).await).await;

    assert_eq!(stored(2).await.codes, None);
    let audits = audits().await;
    assert_eq!(audits.len(), 1);
    assert_eq!(
        audits[0].summary,
        format!("updated App\\Models\\User 1 App\\Models\\User 1 http://{HOST}{PATH} Futago"),
    );
    assert_eq!(audits[0].old_codes(), json!(old));
    assert_eq!(audits[0].new_codes(), json!(new));
}

#[laravel::test(app = create)]
async fn store_consumes_a_recovery_code_before_replacing_them_all(app: Application) {
    seed_users(&app).await;
    let old = enable_two_factor().await;

    let new = assert_regenerated(&regenerate(&app, json!({ "code": "CC CCDD\tDD" })).await).await;

    let audits = audits().await;
    assert_eq!(audits.len(), 2);
    assert_eq!(audits[0].old_codes(), json!(old));
    let remaining = audits[0].new_codes();
    assert_eq!(
        decrypt_string(remaining.as_str().unwrap()).unwrap(),
        r#"["AAAA BBBB","EEEE FFFF"]"#,
    );
    assert_eq!(audits[1].old_codes(), remaining);
    assert_eq!(audits[1].new_codes(), json!(new));
}

#[laravel::test(app = create)]
async fn store_refuses_an_invalid_code(app: Application) {
    seed_users(&app).await;
    let codes = enable_two_factor().await;

    for code in ["000000", "cccc dddd", "CCCC"] {
        let response = regenerate(&app, json!({ "code": code })).await;

        response
            .assert_status(422)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"message":"Invalid code."}"#);
    }
    assert_unchanged(Some(&codes)).await;
}

#[laravel::test(app = create)]
async fn store_refuses_any_code_of_a_user_without_two_factor(app: Application) {
    seed_users(&app).await;

    let response = regenerate(&app, json!({ "code": TOTP })).await;

    response.assert_status(422);
    assert_eq!(response.text(), r#"{"message":"Invalid code."}"#);
    assert_unchanged(None).await;
}

#[laravel::test(app = create)]
async fn store_validates_the_code(app: Application) {
    const REQUIRED: &str = r#"{"message":"The code field is required.","errors":{"code":["The code field is required."]}}"#;
    const STRING: &str = r#"{"message":"The code must be a string.","errors":{"code":["The code must be a string."]}}"#;
    seed_users(&app).await;
    let codes = enable_two_factor().await;

    for (body, expected) in [
        (json!({}), REQUIRED),
        (json!({ "code": null }), REQUIRED),
        (json!({ "code": "  " }), REQUIRED),
        (json!({ "code": [] }), REQUIRED),
        (json!({ "code": 5924 }), STRING),
        (json!({ "code": [TOTP] }), STRING),
        (json!({ "code": { "0": TOTP } }), STRING),
    ] {
        let response = regenerate(&app, body.clone()).await;

        response
            .assert_status(422)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), expected, "{body}");
    }
    assert_unchanged(Some(&codes)).await;
}

#[laravel::test(app = create)]
async fn store_fails_on_unreadable_two_factor_columns(app: Application) {
    seed_users(&app).await;
    let secret = encrypt_string(SECRET).unwrap();
    let not_base32 = encrypt_string("not base32").unwrap();

    for (secret, codes) in [
        ("unreadable", None),
        (not_base32.as_str(), None),
        // The password is right, but Eloquent compares the codes when it saves them.
        (secret.as_str(), Some("unreadable")),
    ] {
        set_two_factor(Some(secret), codes).await;

        assert_server_error(&regenerate(&app, json!({ "code": TOTP })).await);

        assert_unchanged(codes).await;
    }
}

#[laravel::test(app = create_demo)]
async fn store_answers_a_guest_or_a_forged_token_with_401_even_in_demo_mode(app: Application) {
    seed_users(&app).await;
    let codes = enable_two_factor().await;

    for request in [
        app.post(PATH),
        app.post(PATH).header("Authorization", "Bearer 1|futago-2"),
    ] {
        let response = request
            .header("Host", HOST)
            .json(json!({ "code": TOTP }))
            .await;

        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert_unchanged(Some(&codes)).await;
}

#[laravel::test(app = create_demo)]
async fn store_is_for_admins_only_in_demo_mode(app: Application) {
    seed_users(&app).await;
    let codes = enable_two_factor().await;

    // Refused before the missing code is.
    let response = regenerate(&app, json!({})).await;

    response
        .assert_status(403)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        "{\n    \"message\": \"This action is disabled in demo mode.\"\n}",
    );
    assert_unchanged(Some(&codes)).await;

    db::table("roles")
        .insert(values! { id: 1, name: "admin", guard_name: "web" })
        .await
        .unwrap();
    db::table("model_has_roles")
        .insert(values! { role_id: 1, model_type: "App\\Models\\User", model_id: 1 })
        .await
        .unwrap();
    assert_regenerated(&regenerate(&app, json!({ "code": TOTP })).await).await;
}
