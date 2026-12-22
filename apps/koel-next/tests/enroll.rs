use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";
const HOST: &str = "127.0.0.1:8001";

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

/// Users 1 and 2 without two-factor.
async fn seed_users() {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    for (id, email) in [(1, "flavio+é~/a@koel.test"), (2, "other@koel.test")] {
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
}

async fn set_two_factor(secret: &str, codes: &str, confirmed_at: Option<&str>) {
    db::query!(
        "UPDATE users SET two_factor_secret = {secret}, two_factor_recovery_codes = {codes}, \
         two_factor_confirmed_at = CAST({confirmed_at} AS timestamp) WHERE id = 1"
    )
    .update()
    .await
    .unwrap();
}

async fn enroll(app: &Application) -> TestResponse {
    app.post("/api/me/two-factor")
        .header("Host", HOST)
        .header("User-Agent", "Futago")
        .header("Authorization", TOKEN_USER_1)
        .await
}

#[derive(db::FromRow)]
struct Stored {
    secret: Option<String>,
    codes: Option<String>,
    confirmed_at: Option<String>,
    touched: bool,
}

async fn stored(user_id: i64) -> Stored {
    db::query!(
        "SELECT two_factor_secret AS secret, two_factor_recovery_codes AS codes, \
         two_factor_confirmed_at::text AS confirmed_at, updated_at IS NOT NULL AS touched \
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

async fn audits() -> Vec<Audit> {
    db::query!(
        "SELECT concat_ws(' ', event, auditable_type, auditable_id, user_type, user_id, url, \
         user_agent) AS summary, old_values, new_values FROM audits ORDER BY id"
    )
    .select_as::<Audit>()
    .await
    .unwrap()
}

/// Asserts the whole body and returns the secret in its provisioning URI.
fn assert_enrolled(response: &TestResponse) -> String {
    response
        .assert_ok()
        .assert_header("content-type", "application/json");
    let body = response.text();
    let secret = body
        .strip_prefix(
            r#"{"provisioning_uri":"otpauth:\/\/totp\/flavio%2B%C3%A9~%2Fa%40koel.test?secret="#,
        )
        .and_then(|rest| rest.strip_suffix(r#"&issuer=Koel&period=30&algorithm=SHA1&digits=6"}"#))
        .unwrap_or_else(|| panic!("unexpected body: {body}"));
    assert_eq!(secret.len(), 32);
    assert!(
        secret
            .chars()
            .all(|character| matches!(character, 'A'..='Z' | '2'..='7'))
    );
    secret.to_owned()
}

#[laravel::test(app = create)]
async fn store_saves_an_encrypted_unconfirmed_secret_and_audits_it(app: Application) {
    seed_users().await;

    let secret = assert_enrolled(&enroll(&app).await);

    let user = stored(1).await;
    let encrypted = user.secret.unwrap();
    assert_eq!(laravel::crypt::decrypt_string(&encrypted).unwrap(), secret);
    assert_eq!(user.codes, None);
    assert_eq!(user.confirmed_at, None);
    assert!(user.touched);

    let other = stored(2).await;
    assert_eq!(other.secret, None);
    assert!(!other.touched);

    let audits = audits().await;
    assert_eq!(audits.len(), 1);
    assert_eq!(
        audits[0].summary,
        format!(
            "updated App\\Models\\User 1 App\\Models\\User 1 http://{HOST}/api/me/two-factor Futago"
        ),
    );
    assert_eq!(audits[0].old_values, r#"{"two_factor_secret":null}"#);
    assert_eq!(
        serde_json::from_str::<Value>(&audits[0].new_values).unwrap(),
        json!({ "two_factor_secret": encrypted }),
    );
}

#[laravel::test(app = create)]
async fn store_replaces_an_unconfirmed_secret_and_drops_its_recovery_codes(app: Application) {
    seed_users().await;
    set_two_factor("old-secret", "old-codes", None).await;

    let secret = assert_enrolled(&enroll(&app).await);

    let user = stored(1).await;
    let encrypted = user.secret.unwrap();
    assert_eq!(laravel::crypt::decrypt_string(&encrypted).unwrap(), secret);
    assert_eq!(user.codes, None);

    let audits = audits().await;
    assert_eq!(audits.len(), 1);
    assert_eq!(
        audits[0].old_values,
        r#"{"two_factor_secret":"old-secret","two_factor_recovery_codes":"old-codes"}"#,
    );
    assert_eq!(
        serde_json::from_str::<Value>(&audits[0].new_values).unwrap(),
        json!({ "two_factor_secret": encrypted, "two_factor_recovery_codes": null }),
    );
}

#[laravel::test(app = create)]
async fn store_refuses_a_user_whose_two_factor_is_confirmed(app: Application) {
    seed_users().await;
    set_two_factor("old-secret", "old-codes", Some("2024-05-06 07:08:09")).await;

    let response = enroll(&app).await;

    response
        .assert_status(422)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), "{\n    \"message\": \"\"\n}");
    let user = stored(1).await;
    assert_eq!(user.secret.as_deref(), Some("old-secret"));
    assert_eq!(user.codes.as_deref(), Some("old-codes"));
    assert_eq!(user.confirmed_at.as_deref(), Some("2024-05-06 07:08:09"));
    assert!(!user.touched);
    assert!(audits().await.is_empty());
}

#[laravel::test(app = create_demo)]
async fn store_answers_a_guest_or_a_forged_token_with_401_even_in_demo_mode(app: Application) {
    seed_users().await;

    for request in [
        app.post("/api/me/two-factor"),
        app.post("/api/me/two-factor")
            .header("Authorization", "Bearer 1|futago-2"),
    ] {
        let response = request.header("Host", HOST).await;

        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert_eq!(stored(1).await.secret, None);
}

#[laravel::test(app = create_demo)]
async fn store_is_for_admins_only_in_demo_mode(app: Application) {
    seed_users().await;

    let response = enroll(&app).await;

    response
        .assert_status(403)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        "{\n    \"message\": \"This action is disabled in demo mode.\"\n}",
    );
    assert_eq!(stored(1).await.secret, None);

    db::table("roles")
        .insert(values! { id: 1, name: "admin", guard_name: "web" })
        .await
        .unwrap();
    db::table("model_has_roles")
        .insert(values! { role_id: 1, model_type: "App\\Models\\User", model_id: 1 })
        .await
        .unwrap();
    assert_enrolled(&enroll(&app).await);
}
