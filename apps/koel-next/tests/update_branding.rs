use std::io::Cursor;
use std::path::PathBuf;
use std::time::Duration;

use futago_laravel::image::{ImageFormat, RgbImage};
use futago_laravel::php_page::assert_same;
use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const ORGANIZATION: &str = "01jf0000000000000000000000";
const OTHER_ORGANIZATION: &str = "01jf0000000000000000000001";
const ADMIN: &str = "Bearer 1|futago-1";
const USER: &str = "Bearer 2|futago-2";
const HOST: &str = "127.0.0.1:8001";
const TARGET: &str = "/api/settings/branding";
const IMAGES_DIR: &str = "../target/tmp/branding-images";
const IMAGES_URL: &str = "https://images.koel.test/";
const LOGO_URL: &str = "https://images.koel.test/logo.avif";

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("IMAGE_STORAGE_DRIVER", "local"),
            ("IMAGE_STORAGE_DIR", IMAGES_DIR),
            ("IMAGE_STORAGE_URL", IMAGES_URL),
        ])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

fn create_without_images_url() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("IMAGE_STORAGE_DIR", "storage/images"),
            ("IMAGE_STORAGE_URL", ""),
            ("CDN_URL", ""),
        ])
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

async fn seed_branding(organization_id: &str, value: Value) {
    db::table("settings")
        .insert(values! {
            organization_id: organization_id,
            key: "branding",
            value: value.to_string(),
        })
        .await
        .unwrap();
}

async fn put(app: &Application, authorization: &str, body: Value) -> TestResponse {
    app.put(TARGET)
        .header("Host", HOST)
        .header("Authorization", authorization)
        .header("User-Agent", "Koel tests")
        .json(body)
        .await
}

async fn stored(organization_id: &str) -> Vec<String> {
    db::query!(
        "SELECT value FROM settings \
         WHERE key = 'branding' AND organization_id = {organization_id}"
    )
    .select_as::<String>()
    .await
    .unwrap()
}

async fn stored_json() -> Value {
    let stored = stored(ORGANIZATION).await;
    assert_eq!(stored.len(), 1);
    serde_json::from_str(&stored[0]).unwrap()
}

#[derive(db::FromRow)]
struct Audit {
    summary: String,
    old_values: String,
    new_values: String,
}

async fn audits() -> Vec<Audit> {
    db::query!(
        "SELECT concat_ws(' ', event, auditable_type, user_type, user_id, user_agent, url) \
         AS summary, old_values, new_values FROM audits ORDER BY id"
    )
    .select_as::<Audit>()
    .await
    .unwrap()
}

async fn data_uri(mime: &str, bytes: &[u8]) -> String {
    let hex = hex::encode(bytes);
    let encoded =
        db::query!("SELECT translate(encode(decode({hex}, 'hex'), 'base64'), E'\\n', '')")
            .select_one_as::<String>()
            .await
            .unwrap()
            .unwrap();
    format!("data:{mime};base64,{encoded}")
}

async fn png(width: u32, height: u32) -> String {
    let mut png = Cursor::new(Vec::new());
    RgbImage::new(width, height)
        .write_to(&mut png, ImageFormat::Png)
        .unwrap();
    data_uri("image/png", &png.into_inner()).await
}

/// The file a branding URL points to.
fn stored_file(url: &Value) -> Vec<u8> {
    let file_name = url.as_str().unwrap().strip_prefix(IMAGES_URL).unwrap();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("public")
        .join(IMAGES_DIR)
        .join(file_name);
    let contents = std::fs::read(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    contents
}

/// The size in an AVIF's `ispe` box.
fn avif_size(avif: &[u8]) -> (u32, u32) {
    assert_eq!(&avif[4..12], b"ftypavif");
    let start = avif.windows(4).position(|name| name == b"ispe").unwrap() + 8;
    let read = |at: usize| u32::from_be_bytes(avif[at..at + 4].try_into().unwrap());
    (read(start), read(start + 4))
}

#[laravel::test(app = create)]
async fn recorded_community_answers_match_php_and_change_nothing(app: Application) {
    seed_users().await;

    for (target, expected) in [
        (
            TARGET,
            include_str!("php/put-api-settings-branding/req-115bad4cf3439477.json.body"),
        ),
        (
            TARGET,
            include_str!("php/put-api-settings-branding/req-3b0aa723e624cd72.json.body"),
        ),
        (
            TARGET,
            include_str!("php/put-api-settings-branding/req-c81258d95ac07f2d.json.body"),
        ),
        (
            "/api/settings/branding?futago_corpus_variant=1",
            include_str!("php/put-api-settings-branding/req-f1c0a1245ee5c1f8.json.body"),
        ),
    ] {
        let response = app
            .put(target)
            .header("Host", HOST)
            .header("Authorization", ADMIN)
            .await;

        response
            .assert_status(404)
            .assert_header("content-type", "application/json");
        assert_same(&response.text(), expected);
    }

    assert!(stored(ORGANIZATION).await.is_empty());
    assert!(audits().await.is_empty());
}

#[laravel::test(app = create)]
async fn guests_and_forged_tokens_get_phps_recorded_answer(app: Application) {
    seed_users().await;

    for expected in [
        include_str!("php/put-api-settings-branding/req-2829d700f8cd8015.json.body"),
        include_str!("php/put-api-settings-branding/req-c534e157d5da3b28.json.body"),
    ] {
        let guest = app.put(TARGET).header("Host", HOST).await;
        let forged = put(&app, "Bearer 1|futago-2", json!({})).await;

        for response in [guest, forged] {
            response
                .assert_status(401)
                .assert_header("content-type", "application/json");
            assert_same(&response.text(), expected);
        }
    }
}

#[laravel::test(app = create)]
async fn an_invalid_license_answers_404_before_validation(app: Application) {
    seed_users().await;
    seed_license(false).await;

    put(&app, ADMIN, json!({})).await.assert_status(404);
}

#[laravel::test(app = create)]
async fn an_admin_sets_the_name_logo_and_cover(app: Application) {
    seed().await;
    seed_branding(OTHER_ORGANIZATION, json!({ "name": "Other" })).await;

    let response = put(
        &app,
        ADMIN,
        json!({
            "name": " Little/Bird é ",
            "logo": png(20, 10).await,
            "cover": png(1280, 64).await,
        }),
    )
    .await;

    response.assert_status(204);
    assert_eq!(response.text(), "");
    assert_eq!(stored(OTHER_ORGANIZATION).await, [r#"{"name":"Other"}"#]);

    let raw = stored(ORGANIZATION).await.remove(0);
    assert!(
        raw.starts_with(r#"{"name":"Little\/Bird \u00e9","logo":"https:\/\/images.koel.test\/"#)
    );
    let branding = stored_json().await;
    assert_eq!(avif_size(&stored_file(&branding["logo"])), (20, 10));
    assert_eq!(avif_size(&stored_file(&branding["cover"])), (640, 32));

    let audits = audits().await;
    assert_eq!(audits.len(), 1);
    assert_eq!(
        audits[0].summary,
        "created App\\Models\\Setting App\\Models\\User 1 Koel tests \
         http://127.0.0.1:8001/api/settings/branding"
    );
    assert_eq!(audits[0].old_values, "[]");
    let new_values: Value = serde_json::from_str(&audits[0].new_values).unwrap();
    assert_eq!(new_values["key"], "branding");
    assert_eq!(new_values["organization_id"], ORGANIZATION);
    assert_eq!(new_values["value"], raw);
}

#[laravel::test(app = create)]
async fn the_current_images_are_kept_by_url_and_removed_without_input(app: Application) {
    seed().await;
    // A bare file name is compared, and stored again, as its URL.
    seed_branding(
        ORGANIZATION,
        json!({ "name": "Koel", "logo": "logo.avif", "cover": "https://elsewhere.test/c.png" }),
    )
    .await;

    let body = json!({
        "name": "Bird",
        "logo": LOGO_URL,
        "cover": "https://elsewhere.test/c.png",
    });
    put(&app, ADMIN, body.clone()).await.assert_status(204);
    assert_eq!(stored_json().await, body);

    // An unchanged update records nothing.
    put(&app, ADMIN, body).await.assert_status(204);
    assert_eq!(audits().await.len(), 1);

    put(&app, ADMIN, json!({ "name": "Bird", "logo": "" }))
        .await
        .assert_status(204);
    assert_eq!(
        stored(ORGANIZATION).await,
        [r#"{"name":"Bird","logo":null,"cover":null}"#]
    );
    let audits = audits().await;
    assert_eq!(audits.len(), 2);
    assert!(audits[1].summary.starts_with("updated "));
    assert!(audits[1].old_values.starts_with(r#"{"value":"#));
}

#[laravel::test(app = create_without_images_url)]
async fn image_urls_default_to_the_requests_host(app: Application) {
    seed().await;
    seed_branding(ORGANIZATION, json!({ "name": "Koel", "logo": "logo.avif" })).await;

    let logo = "http://127.0.0.1:8001/storage/images/logo.avif";
    put(&app, ADMIN, json!({ "name": "Koel", "logo": logo }))
        .await
        .assert_status(204);

    assert_eq!(
        stored_json().await,
        json!({ "name": "Koel", "logo": logo, "cover": null })
    );
}

#[laravel::test(app = create)]
async fn an_svg_is_sanitized(app: Application) {
    seed().await;
    let svg = r##"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8" onload="alert(1)"><script>alert(1)</script><rect width="8" height="8" fill="#fff"/></svg>"##;
    let logo = data_uri("image/svg+xml", svg.as_bytes()).await;

    put(&app, ADMIN, json!({ "name": "Koel", "logo": logo }))
        .await
        .assert_status(204);

    let logo = &stored_json().await["logo"];
    assert!(logo.as_str().unwrap().ends_with(".svg"));
    assert_eq!(
        String::from_utf8(stored_file(logo)).unwrap(),
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><rect width="8" height="8" fill="#fff"></rect></svg>"##
    );
}

#[laravel::test(app = create)]
async fn base64_that_is_no_image_fails_like_phps_encoder(app: Application) {
    seed().await;

    for logo in [
        "data:image/png;base64,bm90IGFuIGltYWdl",
        "data:image/svg+xml;base64,bm90IGFuIGltYWdl",
        "bm90IGFuIGltYWdl",
    ] {
        let response = put(&app, ADMIN, json!({ "name": "Koel", "logo": logo })).await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
    }
    assert!(stored(ORGANIZATION).await.is_empty());
}

#[laravel::test(app = create)]
async fn invalid_input_answers_phps_validation_errors_before_the_permission(app: Application) {
    seed().await;

    for (body, message, errors) in [
        (
            json!({}),
            "The name field is required.",
            json!({ "name": ["The name field is required."] }),
        ),
        (
            json!({ "name": [], "logo": null, "cover": "https://koel.test/c.png" }),
            "The name field is required. (and 1 more error)",
            json!({
                "name": ["The name field is required."],
                "cover": ["Invalid image for cover"],
            }),
        ),
        (
            json!({ "name": 12, "logo": ["a"], "cover": 1234 }),
            "The name must be a string. (and 3 more errors)",
            json!({
                "name": ["The name must be a string."],
                "logo": ["The logo must be a string.", "Invalid image for logo"],
                "cover": ["The cover must be a string."],
            }),
        ),
        (
            json!({ "name": "Koel", "logo": "data:image/png;base64,", "cover": false }),
            "Invalid image for logo (and 2 more errors)",
            json!({
                "logo": ["Invalid image for logo"],
                "cover": ["The cover must be a string.", "Invalid image for cover"],
            }),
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
}

#[laravel::test(app = create)]
async fn a_user_who_cannot_manage_settings_is_refused(app: Application) {
    seed().await;

    let response = put(&app, USER, json!({ "name": "Little Bird" })).await;

    response
        .assert_status(403)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), "{\n    \"message\": \"\"\n}");
    assert!(stored(ORGANIZATION).await.is_empty());
}
