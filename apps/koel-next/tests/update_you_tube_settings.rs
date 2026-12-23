use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const ORGANIZATION: &str = "01jf0000000000000000000000";
const OTHER_ORGANIZATION: &str = "01jf0000000000000000000001";
const STORED: &str = r#"{"has_api_key":true,"enabled":true}"#;
const REMOVED: &str = r#"{"has_api_key":false,"enabled":false}"#;
const NOT_A_STRING: &str = r#"{"message":"The api key must be a string.","errors":{"api_key":["The api key must be a string."]}}"#;

fn create_with(install_wide_key: &str) -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            (
                "APP_KEY",
                "base64:NObpYeJPZGYzFbO6ACVLDgnCiyMjW6xEnE2PpoezaOg=",
            ),
            ("YOUTUBE_API_KEY", install_wide_key),
        ])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

fn create() -> Application {
    create_with("")
}

fn create_with_install_wide_key() -> Application {
    create_with("install-wide-key")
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

async fn seed_setting(organization_id: &str, value: &str) {
    db::table("settings")
        .insert(values! {
            organization_id: organization_id,
            key: "youtube_api_key",
            value: value,
        })
        .await
        .unwrap();
}

async fn put(app: &Application, body: Value) -> TestResponse {
    app.put("/api/settings/youtube")
        .header("Authorization", "Bearer 1|futago-1")
        .header("User-Agent", "Koel tests")
        .json(body)
        .await
}

#[derive(db::FromRow)]
struct Setting {
    id: i64,
    organization_id: String,
    key: String,
    value: String,
}

impl Setting {
    fn decrypted(&self) -> String {
        let encrypted: String = serde_json::from_str(&self.value).unwrap();
        laravel::crypt::decrypt_string(&encrypted).unwrap()
    }
}

async fn settings() -> Vec<Setting> {
    db::query!("SELECT id, organization_id, key, value FROM settings ORDER BY id")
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
async fn an_admin_saves_the_api_key_encrypted(app: Application) {
    seed_users().await;

    let response = put(&app, json!({ "api_key": " stored-key " })).await;

    response
        .assert_status(200)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), STORED);

    let settings = settings().await;
    assert_eq!(settings.len(), 1);
    let setting = &settings[0];
    assert_eq!(setting.organization_id, ORGANIZATION);
    assert_eq!(setting.key, "youtube_api_key");
    assert_eq!(setting.decrypted(), "stored-key");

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
    assert_eq!(
        new_values,
        json!({
            "key": "youtube_api_key",
            "organization_id": ORGANIZATION,
            "value": setting.value,
            "id": setting.id,
        })
    );
    assert!(audits[0].new_values.starts_with(r#"{"key":"#));
}

#[laravel::test(app = create)]
async fn a_new_key_replaces_only_the_organizations_own(app: Application) {
    seed_users().await;
    seed_setting(OTHER_ORGANIZATION, r#""other""#).await;
    seed_setting(ORGANIZATION, r#""unreadable""#).await;

    let response = put(&app, json!({ "api_key": "new-key" })).await;

    response.assert_status(200);
    assert_eq!(response.text(), STORED);
    let settings = settings().await;
    assert_eq!(settings.len(), 2);
    assert_eq!(settings[0].value, r#""other""#);
    assert_eq!(settings[1].decrypted(), "new-key");

    let audits = audits().await;
    assert_eq!(audits.len(), 1);
    assert!(audits[0].summary.starts_with("updated "));
    assert_eq!(audits[0].old_values, r#"{"value":"\"unreadable\""}"#);
    let new_values: Value = serde_json::from_str(&audits[0].new_values).unwrap();
    assert_eq!(new_values, json!({ "value": settings[1].value }));
}

#[laravel::test(app = create)]
async fn a_falsy_or_missing_key_removes_the_stored_one(app: Application) {
    seed_users().await;

    for body in [
        json!({ "api_key": null }),
        json!({ "api_key": "  " }),
        json!({ "api_key": "0" }),
        json!({}),
    ] {
        put(&app, json!({ "api_key": "stored-key" }))
            .await
            .assert_status(200);

        let response = put(&app, body.clone()).await;

        response.assert_status(200);
        assert_eq!(response.text(), REMOVED, "{body}");
        let settings = settings().await;
        assert_eq!(settings.len(), 1);
        assert_eq!(settings[0].value, r#""""#);
    }
}

#[laravel::test(app = create)]
async fn removing_an_already_removed_key_records_no_audit(app: Application) {
    seed_users().await;
    seed_setting(ORGANIZATION, r#""""#).await;

    put(&app, json!({ "api_key": null }))
        .await
        .assert_status(200);

    assert!(audits().await.is_empty());
}

#[laravel::test(app = create_with_install_wide_key)]
async fn the_install_wide_key_keeps_youtube_enabled(app: Application) {
    seed_users().await;

    let response = put(&app, json!({ "api_key": null })).await;

    response.assert_status(200);
    assert_eq!(response.text(), r#"{"has_api_key":false,"enabled":true}"#);
}

#[laravel::test(app = create)]
async fn an_invalid_key_answers_phps_validation_error_before_the_permission(app: Application) {
    seed_users().await;
    let too_long = r#"{"message":"The api key may not be greater than 500 characters.","errors":{"api_key":["The api key may not be greater than 500 characters."]}}"#;
    let too_many = r#"{"message":"The api key must be a string. (and 1 more error)","errors":{"api_key":["The api key must be a string.","The api key may not have more than 500 items."]}}"#;

    for (api_key, expected) in [
        (json!("é".repeat(501)), too_long),
        (json!(12), NOT_A_STRING),
        (json!(false), NOT_A_STRING),
        (json!([]), NOT_A_STRING),
        (json!(["stored-key"]), NOT_A_STRING),
        (json!(vec!["a"; 501]), too_many),
    ] {
        let response = app
            .put("/api/settings/youtube")
            .header("Authorization", "Bearer 2|futago-2")
            .json(json!({ "api_key": api_key }))
            .await;

        response
            .assert_status(422)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), expected);
    }

    let response = app
        .put("/api/settings/youtube")
        .header("Authorization", "Bearer 1|futago-1")
        .form([("api_key[]", "stored-key")])
        .await;
    response.assert_status(422);
    assert_eq!(response.text(), NOT_A_STRING);
    assert!(settings().await.is_empty());
}

#[laravel::test(app = create)]
async fn a_key_of_500_characters_is_accepted(app: Application) {
    seed_users().await;
    let api_key = "é".repeat(500);

    put(&app, json!({ "api_key": api_key }))
        .await
        .assert_status(200);

    assert_eq!(settings().await[0].decrypted(), api_key);
}

#[laravel::test(app = create)]
async fn a_user_who_cannot_manage_settings_is_refused(app: Application) {
    seed_users().await;

    let response = app
        .put("/api/settings/youtube")
        .header("Authorization", "Bearer 2|futago-2")
        .json(json!({ "api_key": "stored-key" }))
        .await;

    response
        .assert_status(403)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), "{\n    \"message\": \"\"\n}");
    assert!(settings().await.is_empty());
}

#[laravel::test(app = create)]
async fn guests_and_forged_tokens_are_unauthenticated(app: Application) {
    seed_users().await;

    for authorization in ["", "Bearer 1|futago-2"] {
        let response = app
            .put("/api/settings/youtube")
            .header("Authorization", authorization)
            .json(json!({ "api_key": 12 }))
            .await;

        response.assert_status(401);
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert!(settings().await.is_empty());
}
