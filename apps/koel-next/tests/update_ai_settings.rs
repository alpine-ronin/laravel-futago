use std::time::Duration;

use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const ORGANIZATION: &str = "01jf0000000000000000000000";
const OTHER_ORGANIZATION: &str = "01jf0000000000000000000001";
const ADMIN: &str = "Bearer 1|futago-1";
const USER: &str = "Bearer 2|futago-2";
const ABORTED: &str = "{\n    \"message\": \"\"\n}";
const KEY_REQUIRED: &str = r#"{"message":"The api key field is required.","errors":{"api_key":["The api key field is required."]}}"#;

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([(
            "APP_KEY",
            "base64:NObpYeJPZGYzFbO6ACVLDgnCiyMjW6xEnE2PpoezaOg=",
        )])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

/// User 1 is an admin who can manage settings, user 2 has no role.
async fn seed_users() {
    for id in [ORGANIZATION, OTHER_ORGANIZATION] {
        db::table("organizations")
            .insert(values! { id: id, name: "Koel" })
            .await
            .unwrap();
    }
    for (id, email) in [(1, "admin@koel.test"), (2, "user@koel.test")] {
        db::table("users")
            .insert(values! {
                id: id,
                name: "Koel",
                email: email,
                password: "",
                organization_id: ORGANIZATION,
            })
            .await
            .unwrap();
        app::testing::seed_sanctum_token(id).await.unwrap();
    }
    db::table("roles")
        .insert(values! { id: 1, name: "admin", guard_name: "web" })
        .await
        .unwrap();
    db::table("permissions")
        .insert(values! { id: 1, name: "manage settings", guard_name: "web" })
        .await
        .unwrap();
    db::table("role_has_permissions")
        .insert(values! { permission_id: 1, role_id: 1 })
        .await
        .unwrap();
    db::table("model_has_roles")
        .insert(values! { role_id: 1, model_type: "App\\Models\\User", model_id: 1 })
        .await
        .unwrap();
}

async fn seed_license(is_valid: bool) {
    db::table("licenses")
        .insert(values! { id: 100, key: "unread", hash: "hash", instance: "{}", meta: "{}" })
        .await
        .unwrap();
    app::models::license::cache_status(100, is_valid, Duration::from_secs(60))
        .await
        .unwrap();
}

async fn seed() {
    seed_users().await;
    seed_license(true).await;
}

async fn seed_setting(organization_id: &str, value: Value) {
    db::table("settings")
        .insert(values! { organization_id: organization_id, key: "ai", value: value.to_string() })
        .await
        .unwrap();
}

async fn seed_openai_key() {
    let api_key = laravel::crypt::encrypt_string("sk-test").unwrap();
    seed_setting(
        ORGANIZATION,
        json!({ "enabled": true, "provider": "openai", "api_key": api_key }),
    )
    .await;
}

async fn put(app: &Application, authorization: &str, body: Value) -> TestResponse {
    app.put("/api/settings/ai")
        .header("Authorization", authorization)
        .header("User-Agent", "Koel tests")
        .json(body)
        .await
}

#[derive(db::FromRow)]
struct Setting {
    id: i64,
    value: String,
}

impl Setting {
    fn json(&self) -> Value {
        serde_json::from_str(&self.value).unwrap()
    }

    fn api_key(&self) -> String {
        laravel::crypt::decrypt_string(self.json()["api_key"].as_str().unwrap()).unwrap()
    }
}

async fn settings(organization_id: &str) -> Vec<Setting> {
    db::query!(
        "SELECT id, value FROM settings WHERE key = 'ai' AND organization_id = {organization_id}"
    )
    .select_as::<Setting>()
    .await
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
        "SELECT concat_ws(' ', event, auditable_type, auditable_id, user_type, user_id, \
         user_agent) AS summary, old_values, new_values FROM audits ORDER BY id"
    )
    .select_as::<Audit>()
    .await
    .unwrap()
}

#[laravel::test(app = create)]
async fn an_admin_turns_the_assistant_on_with_an_encrypted_key(app: Application) {
    seed().await;
    seed_setting(OTHER_ORGANIZATION, json!({ "enabled": false })).await;

    let response = put(
        &app,
        ADMIN,
        json!({ "enabled": true, "provider": "anthropic", "api_key": " sk-ant-test " }),
    )
    .await;

    response
        .assert_status(200)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        r#"{"enabled":true,"provider":"anthropic","has_api_key":true}"#
    );

    let settings_of_other = settings(OTHER_ORGANIZATION).await;
    assert_eq!(settings_of_other[0].json(), json!({ "enabled": false }));
    let settings = settings(ORGANIZATION).await;
    assert_eq!(settings.len(), 1);
    let setting = &settings[0];
    assert!(
        setting
            .value
            .starts_with(r#"{"enabled":true,"provider":"anthropic","api_key":""#)
    );
    assert_eq!(setting.api_key(), "sk-ant-test");

    let audits = audits().await;
    assert_eq!(audits.len(), 1);
    assert_eq!(
        audits[0].summary,
        format!(
            "created App\\Models\\Setting {} App\\Models\\User 1 Koel tests",
            setting.id
        )
    );
    assert_eq!(audits[0].old_values, "[]");
    let new_values: Value = serde_json::from_str(&audits[0].new_values).unwrap();
    assert_eq!(new_values["value"], setting.value);
}

#[laravel::test(app = create)]
async fn the_stored_key_is_kept_while_the_provider_stays(app: Application) {
    seed().await;
    seed_openai_key().await;

    for (body, expected) in [
        (
            json!({ "enabled": true, "provider": "openai" }),
            r#"{"enabled":true,"provider":"openai","has_api_key":true}"#,
        ),
        (
            json!({ "enabled": "0", "provider": "openai", "api_key": "0" }),
            r#"{"enabled":false,"provider":"openai","has_api_key":true}"#,
        ),
    ] {
        let response = put(&app, ADMIN, body).await;

        response.assert_status(200);
        assert_eq!(response.text(), expected);
        let settings = settings(ORGANIZATION).await;
        assert_eq!(settings.len(), 1);
        assert_eq!(settings[0].api_key(), "sk-test");
    }

    let audits = audits().await;
    assert_eq!(audits.len(), 2);
    assert!(audits[0].summary.starts_with("updated "));
    assert!(audits[0].old_values.starts_with(r#"{"value":"#));
}

#[laravel::test(app = create)]
async fn another_provider_drops_the_stored_key(app: Application) {
    seed().await;
    seed_openai_key().await;

    let response = put(
        &app,
        ADMIN,
        json!({ "enabled": true, "provider": "anthropic" }),
    )
    .await;
    response.assert_status(422);
    assert_eq!(response.text(), KEY_REQUIRED);

    for _ in 0..2 {
        let response = put(
            &app,
            ADMIN,
            json!({ "enabled": false, "provider": "anthropic" }),
        )
        .await;
        response.assert_status(200);
        assert_eq!(
            response.text(),
            r#"{"enabled":false,"provider":"anthropic","has_api_key":false}"#
        );
    }

    let settings = settings(ORGANIZATION).await;
    assert_eq!(
        settings[0].value,
        r#"{"enabled":false,"provider":"anthropic","api_key":null}"#
    );
    // The second, unchanged update records nothing.
    assert_eq!(audits().await.len(), 1);
}

#[laravel::test(app = create)]
async fn a_key_that_cannot_be_decrypted_is_missing(app: Application) {
    seed().await;
    seed_setting(
        ORGANIZATION,
        json!({ "enabled": true, "provider": "openai", "api_key": "not-encrypted" }),
    )
    .await;

    let response = put(
        &app,
        ADMIN,
        json!({ "enabled": true, "provider": "openai" }),
    )
    .await;

    response.assert_status(422);
    assert_eq!(response.text(), KEY_REQUIRED);
}

#[laravel::test(app = create)]
async fn every_offered_provider_is_accepted(app: Application) {
    seed().await;

    for provider in [
        "openai",
        "anthropic",
        "gemini",
        "deepseek",
        "groq",
        "mistral",
        "openrouter",
        "xai",
    ] {
        let response = put(
            &app,
            ADMIN,
            json!({ "enabled": 1, "provider": provider, "api_key": "é".repeat(500) }),
        )
        .await;

        response.assert_status(200);
        assert_eq!(response.json()["provider"], provider);
    }
}

#[laravel::test(app = create)]
async fn invalid_input_answers_phps_validation_errors_before_the_permission(app: Application) {
    seed().await;

    for (body, message, errors) in [
        (
            json!({}),
            "The enabled field is required. (and 1 more error)",
            json!({
                "enabled": ["The enabled field is required."],
                "provider": ["The provider field is required."],
            }),
        ),
        (
            json!({ "enabled": "yes", "provider": "ollama" }),
            "The enabled field must be true or false. (and 2 more errors)",
            json!({
                "enabled": ["The enabled field must be true or false."],
                "provider": ["The selected provider is invalid."],
                "api_key": ["The api key field is required."],
            }),
        ),
        (
            json!({ "enabled": [true], "provider": ["openai"], "api_key": "k" }),
            "The enabled field must be true or false. (and 1 more error)",
            json!({
                "enabled": ["The enabled field must be true or false."],
                "provider": ["The selected provider is invalid."],
            }),
        ),
        (
            json!({ "enabled": true, "provider": "openai", "api_key": [] }),
            "The api key must be a string. (and 1 more error)",
            json!({ "api_key": ["The api key must be a string.", "The api key field is required."] }),
        ),
        (
            json!({ "enabled": true, "provider": "openai", "api_key": 12 }),
            "The api key must be a string.",
            json!({ "api_key": ["The api key must be a string."] }),
        ),
        (
            json!({ "enabled": false, "provider": "openai", "api_key": "é".repeat(501) }),
            "The api key may not be greater than 500 characters.",
            json!({ "api_key": ["The api key may not be greater than 500 characters."] }),
        ),
        (
            json!({ "enabled": false, "provider": "openai", "api_key": vec!["a"; 501] }),
            "The api key must be a string. (and 1 more error)",
            json!({ "api_key": [
                "The api key must be a string.",
                "The api key may not have more than 500 items.",
            ] }),
        ),
    ] {
        let response = put(&app, USER, body).await;

        response
            .assert_status(422)
            .assert_header("content-type", "application/json");
        assert_eq!(
            response.text(),
            json!({ "message": message, "errors": errors }).to_string()
        );
    }

    let response = app
        .put("/api/settings/ai")
        .header("Authorization", ADMIN)
        .form([
            ("enabled", "1"),
            ("provider", "openai"),
            ("api_key[]", "sk-test"),
        ])
        .await;
    response.assert_status(422);
    assert!(settings(ORGANIZATION).await.is_empty());
}

#[laravel::test(app = create)]
async fn a_user_who_cannot_manage_settings_is_refused(app: Application) {
    seed().await;

    let response = put(
        &app,
        USER,
        json!({ "enabled": true, "provider": "openai", "api_key": "sk-test" }),
    )
    .await;

    response
        .assert_status(403)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), ABORTED);
    assert!(settings(ORGANIZATION).await.is_empty());
}

#[laravel::test(app = create)]
async fn the_community_license_answers_404_before_validation(app: Application) {
    seed_users().await;

    let without_license = put(&app, ADMIN, json!({})).await;
    seed_license(false).await;
    let with_an_invalid_license = put(&app, ADMIN, json!({})).await;

    for response in [without_license, with_an_invalid_license] {
        response
            .assert_status(404)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), ABORTED);
    }
}

#[laravel::test(app = create)]
async fn guests_and_forged_tokens_are_unauthenticated(app: Application) {
    seed_users().await;

    for authorization in ["", "Bearer 1|futago-2"] {
        let response = put(&app, authorization, json!({})).await;

        response.assert_status(401);
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
}
