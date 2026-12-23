use std::time::Duration;

use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};

const APP_KEY: &str = "base64:NObpYeJPZGYzFbO6ACVLDgnCiyMjW6xEnE2PpoezaOg=";
/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN: &str = "Bearer 1|futago-1";
const PUBLIC_ID: &str = "0a1b2c3d-0000-4000-8000-000000000001";

const UNAUTHORIZED_ACTION: &str = "{\n    \"message\": \"This action is unauthorized.\"\n}";
const NOT_IMPLEMENTED: &str =
    "{\n    \"message\": \"This storage does not support presigned uploads.\"\n}";
const SERVER_ERROR: &str = "{\n    \"message\": \"Server Error\"\n}";

fn create_with(driver: &str, demo: &str, bucket: &str) -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_KEY", APP_KEY),
            ("KOEL_DEMO", demo),
            ("STORAGE_DRIVER", driver),
            ("AWS_ACCESS_KEY_ID", "test-key"),
            ("AWS_SECRET_ACCESS_KEY", "test-secret"),
            ("AWS_REGION", "us-east-1"),
            ("AWS_BUCKET", bucket),
            ("AWS_ENDPOINT", "https://storage.example.com"),
            ("AWS_USE_PATH_STYLE_ENDPOINT", "true"),
            ("PRESIGNED_UPLOAD_MAX_SIZE", ""),
        ])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

fn create() -> Application {
    create_with("s3", "false", "koel")
}

fn create_local() -> Application {
    create_with("local", "false", "koel")
}

fn create_demo() -> Application {
    create_with("local", "true", "koel")
}

fn create_without_bucket() -> Application {
    create_with("s3", "false", "")
}

/// User 1 with a role; only `admin` may manage songs.
async fn seed_user(role: &str) {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    db::table("users")
        .insert(values! {
            id: 1,
            name: "Koel",
            email: "user@koel.test",
            password: "",
            public_id: PUBLIC_ID,
            organization_id: "01jf0000000000000000000000",
        })
        .await
        .unwrap();
    app::testing::seed_sanctum_token(1).await.unwrap();

    db::table("roles")
        .insert(values! { id: 1, name: role, guard_name: "web" })
        .await
        .unwrap();
    db::table("model_has_roles")
        .insert(values! { role_id: 1, model_type: "App\\Models\\User", model_id: 1 })
        .await
        .unwrap();
    db::table("permissions")
        .insert(values! { id: 1, name: "manage songs", guard_name: "web" })
        .await
        .unwrap();
    if role == "admin" {
        db::table("role_has_permissions")
            .insert(values! { permission_id: 1, role_id: 1 })
            .await
            .unwrap();
    }
}

async fn seed_plus() {
    db::table("licenses")
        .insert(values! { id: 100, key: "unread", hash: "hash", instance: "{}", meta: "{}" })
        .await
        .unwrap();
    app::models::license::cache_status(100, true, Duration::from_secs(60))
        .await
        .unwrap();
}

async fn presign(app: &Application, body: Value) -> TestResponse {
    app.post("/api/upload/presign")
        .header("Authorization", TOKEN)
        .json(body)
        .await
}

fn song() -> Value {
    json!({ "file_name": "song.mp3", "file_size": 1234 })
}

fn assert_exception(response: &TestResponse, status: u16, body: &str) {
    response
        .assert_status(status)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), body);
}

#[laravel::test(app = create)]
async fn a_plus_user_gets_a_url_signed_for_the_declared_file(app: Application) {
    seed_user("user").await;
    seed_plus().await;
    app.travel_to("2025-01-02T23:30:00Z".parse::<Timestamp>().unwrap());

    let response = presign(
        &app,
        json!({ "file_name": "..\\music/My é+song.MP3", "file_size": "1234" }),
    )
    .await;

    response
        .assert_ok()
        .assert_header("content-type", "application/json");
    let body = response.json();
    let key = body["key"].as_str().unwrap();
    let ulid = key
        .strip_prefix(&format!("pending/{PUBLIC_ID}__"))
        .and_then(|rest| rest.strip_suffix("__My é+song.MP3"))
        .unwrap_or_else(|| panic!("unexpected key: {key}"));
    assert_eq!(ulid.len(), 26);
    assert!(
        ulid.bytes()
            .all(|byte| byte.is_ascii_digit() || byte.is_ascii_lowercase())
    );

    let url = body["url"].as_str().unwrap();
    let signature = url
        .strip_prefix(&format!(
            "https://storage.example.com/koel/pending/{PUBLIC_ID}__{ulid}__My%20%C3%A9%2Bsong.MP3\
             ?X-Amz-Content-Sha256=UNSIGNED-PAYLOAD&X-Amz-Algorithm=AWS4-HMAC-SHA256\
             &X-Amz-Credential=test-key%2F20250102%2Fus-east-1%2Fs3%2Faws4_request\
             &X-Amz-Date=20250102T233000Z\
             &X-Amz-SignedHeaders=content-length%3Bhost%3Bif-none-match\
             &X-Amz-Expires=3600&X-Amz-Signature="
        ))
        .unwrap_or_else(|| panic!("unexpected URL: {url}"));
    assert_eq!(signature.len(), 64);

    assert_eq!(
        response.text(),
        format!(
            r#"{{"key":"{}","url":"{}","headers":{{"If-None-Match":"*"}},"expires_at":"2025-01-03T00:30:00+00:00"}}"#,
            key.replace('/', "\\/").replace('é', "\\u00e9"),
            url.replace('/', "\\/"),
        )
    );
}

#[laravel::test(app = create)]
async fn a_guest_role_cannot_upload_on_plus(app: Application) {
    seed_user("guest").await;
    seed_plus().await;

    assert_exception(&presign(&app, song()).await, 403, UNAUTHORIZED_ACTION);
}

#[laravel::test(app = create)]
async fn the_community_license_does_not_support_s3(app: Application) {
    seed_user("admin").await;

    assert_exception(&presign(&app, song()).await, 500, SERVER_ERROR);
}

#[laravel::test(app = create_without_bucket)]
async fn an_unconfigured_disk_is_a_server_error(app: Application) {
    seed_user("user").await;
    seed_plus().await;

    assert_exception(&presign(&app, song()).await, 500, SERVER_ERROR);
}

#[laravel::test(app = create_local)]
async fn the_local_storage_does_not_presign(app: Application) {
    seed_user("admin").await;

    assert_exception(&presign(&app, song()).await, 501, NOT_IMPLEMENTED);
}

#[laravel::test(app = create_local)]
async fn the_community_license_needs_the_permission_once_the_input_is_valid(app: Application) {
    seed_user("user").await;

    assert_exception(&presign(&app, song()).await, 403, UNAUTHORIZED_ACTION);
    presign(&app, json!({})).await.assert_status(422);
}

#[laravel::test(app = create_local)]
async fn invalid_input_is_refused(app: Application) {
    seed_user("admin").await;

    for (body, expected) in [
        (
            json!({}),
            r#"{"message":"The file name field is required. (and 1 more error)","errors":{"file_name":["The file name field is required."],"file_size":["The file size field is required."]}}"#,
        ),
        (
            json!({ "file_name": "  ", "file_size": 1 }),
            r#"{"message":"The file name field is required.","errors":{"file_name":["The file name field is required."]}}"#,
        ),
        (
            json!({ "file_name": "document.pdf", "file_size": 1 }),
            r#"{"message":"Unsupported audio file","errors":{"file_name":["Unsupported audio file"]}}"#,
        ),
        (
            json!({ "file_name": 12, "file_size": 0 }),
            r#"{"message":"The file name must be a string. (and 2 more errors)","errors":{"file_name":["The file name must be a string.","Unsupported audio file"],"file_size":["The file size must be at least 1."]}}"#,
        ),
        (
            json!({ "file_name": format!("{}.mp3", "a".repeat(252)), "file_size": 1 }),
            r#"{"message":"The file name may not be greater than 255 characters.","errors":{"file_name":["The file name may not be greater than 255 characters."]}}"#,
        ),
        (
            json!({ "file_name": "song.mp3", "file_size": 2_147_483_649_i64 }),
            r#"{"message":"The file size may not be greater than 2147483648.","errors":{"file_size":["The file size may not be greater than 2147483648."]}}"#,
        ),
        (
            json!({ "file_name": "song.mp3", "file_size": [5] }),
            r#"{"message":"The file size must be a number. (and 1 more error)","errors":{"file_size":["The file size must be a number.","The file size must be an integer."]}}"#,
        ),
    ] {
        assert_exception(&presign(&app, body).await, 422, expected);
    }

    let array_name = json!({ "file_name": ["song.mp3"], "file_size": 1 });
    assert_exception(&presign(&app, array_name).await, 500, SERVER_ERROR);
}

#[laravel::test(app = create_demo)]
async fn demo_mode_refuses_everyone_but_admins_before_validating(app: Application) {
    seed_user("user").await;

    assert_exception(
        &presign(&app, json!({})).await,
        403,
        "{\n    \"message\": \"This action is disabled in demo mode.\"\n}",
    );

    db::query!("UPDATE roles SET name = 'admin'")
        .update()
        .await
        .unwrap();
    presign(&app, json!({})).await.assert_status(422);
}

#[laravel::test(app = create_demo)]
async fn guests_and_forged_tokens_are_unauthenticated(app: Application) {
    seed_user("admin").await;

    for authorization in ["", "Bearer 1|futago-2"] {
        let response = app
            .post("/api/upload/presign")
            .header("Authorization", authorization)
            .json(song())
            .await;

        assert_exception(&response, 401, r#"{"error":"Unauthenticated."}"#);
    }
}
