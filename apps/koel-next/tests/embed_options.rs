use std::time::Duration;

use futago_laravel::php_page::assert_same;
use laravel::db::{self, values};
use laravel::http::client;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const APP_KEY: &str = "base64:NObpYeJPZGYzFbO6ACVLDgnCiyMjW6xEnE2PpoezaOg=";
const PATH: &str = "/api/embed-options";
const PROBE_HOST: &str = "127.0.0.1:8001";

const NO_OPTIONS: &str = "a:0:{}";
const ALL_OPTIONS: &str =
    r#"a:3:{s:6:"layout";s:7:"compact";s:7:"preview";b:1;s:5:"theme";s:3:"cat";}"#;

fn create_with(embeds: &str) -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("APP_KEY", APP_KEY), ("EMBED_ENABLED", embeds)])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

fn create() -> Application {
    create_with("true")
}

fn create_with_embeds_disabled() -> Application {
    create_with("false")
}

async fn seed_user() {
    let organization = "01jf0000000000000000000000";
    db::table("organizations")
        .insert(values! { id: organization, name: "Koel" })
        .await
        .unwrap();
    db::table("users")
        .insert(values! {
            id: 1,
            name: "Ada",
            email: "ada@koel.test",
            password: "",
            public_id: "public-1",
            organization_id: organization,
        })
        .await
        .unwrap();
    app::testing::seed_sanctum_token(1).await.unwrap();
}

/// A license whose key can't be decrypted: it is Plus only through its cached status.
async fn seed_license() {
    db::table("licenses")
        .insert(values! { id: 100, key: "unread", hash: "hash", instance: "{}", meta: "{}" })
        .await
        .unwrap();
}

async fn seed_plus() {
    seed_license().await;
    app::models::license::cache_status(100, true, Duration::from_secs(60))
        .await
        .unwrap();
}

async fn encrypt(app: &Application, body: Value) -> TestResponse {
    app.post(PATH).json(body).await
}

fn all_options() -> Value {
    json!({ "theme": "cat", "layout": "compact", "preview": true })
}

/// Asserts the whole answer, and what PHP's `decrypt()` would unserialize from it.
fn assert_encrypted(response: &TestResponse, serialized: &str) {
    response
        .assert_status(200)
        .assert_header("content-type", "application/json");
    let body: Value = response.json();
    let encrypted = body["encrypted"].as_str().unwrap();

    assert_eq!(
        response.text(),
        format!(r#"{{"encrypted":"{}"}}"#, encrypted.replace('/', "\\/"))
    );
    assert_eq!(
        laravel::crypt::decrypt_string(encrypted).unwrap(),
        serialized
    );
}

fn assert_invalid(response: &TestResponse, message: &str, errors: Value) {
    response.assert_status(422);
    assert_eq!(
        response.text(),
        json!({ "message": message, "errors": errors }).to_string()
    );
}

#[laravel::test(app = create)]
async fn probes_without_input_answer_like_php(app: Application) {
    seed_user().await;

    for (token, expected) in [
        (
            Some("Bearer 1|futago-1"),
            include_str!("php/post-api-embed-options/req-02599508cca887bb.json.body"),
        ),
        (
            Some("Bearer 1|futago-1"),
            include_str!("php/post-api-embed-options/req-56f25e8d3b7565f2.json.body"),
        ),
        (
            None,
            include_str!("php/post-api-embed-options/req-ce8a305663109f59.json.body"),
        ),
        (
            Some("Bearer 1|futago-2"),
            include_str!("php/post-api-embed-options/req-ce8a305663109f59.json.body"),
        ),
    ] {
        let mut request = app.post(PATH).header("Host", PROBE_HOST);
        if let Some(token) = token {
            request = request.header("Authorization", token);
        }
        let response = request.await;

        response
            .assert_status(422)
            .assert_header("content-type", "application/json");
        assert_same(&response.text(), expected);
    }
}

#[laravel::test(app = create)]
async fn a_plus_license_encrypts_the_options_that_are_not_the_defaults(app: Application) {
    seed_plus().await;

    for (input, serialized) in [
        (all_options(), ALL_OPTIONS),
        (
            json!({ "theme": " café ", "layout": "full", "preview": "0" }),
            r#"a:1:{s:5:"theme";s:5:"café";}"#,
        ),
        (
            json!({ "theme": "classic", "layout": "full", "preview": 1 }),
            r#"a:1:{s:7:"preview";b:1;}"#,
        ),
        (json!({ "theme": "classic", "layout": "full" }), NO_OPTIONS),
    ] {
        assert_encrypted(&encrypt(&app, input).await, serialized);
    }
}

#[laravel::test(app = create)]
async fn the_community_edition_keeps_only_the_layout(app: Application) {
    let compact = r#"a:1:{s:6:"layout";s:7:"compact";}"#;
    assert_encrypted(&encrypt(&app, all_options()).await, compact);

    let http = client::fake();
    seed_license().await;
    assert_encrypted(&encrypt(&app, all_options()).await, compact);
    http.assert_sent_count(0);
}

#[laravel::test(app = create)]
async fn a_form_body_is_read(app: Application) {
    seed_plus().await;

    let response = app
        .post(PATH)
        .form([("theme", "cat"), ("layout", "compact"), ("preview", "1")])
        .await;

    assert_encrypted(&response, ALL_OPTIONS);
}

#[laravel::test(app = create)]
async fn invalid_options_are_refused(app: Application) {
    const THEME_STRING: &str = "The theme must be a string.";
    const THEME_MAX: &str = "The theme may not be greater than 32 characters.";
    const LAYOUT_STRING: &str = "The layout must be a string.";
    const LAYOUT_INVALID: &str = "The selected layout is invalid.";
    const PREVIEW: &str = "The preview field must be true or false.";

    encrypt(&app, json!({ "theme": "é".repeat(32), "layout": "full" }))
        .await
        .assert_ok();
    assert_invalid(
        &encrypt(&app, json!({ "theme": "é".repeat(33), "layout": "full" })).await,
        THEME_MAX,
        json!({ "theme": [THEME_MAX] }),
    );
    assert_invalid(
        &encrypt(
            &app,
            json!({ "theme": 5, "layout": ["full"], "preview": "true" }),
        )
        .await,
        "The theme must be a string. (and 3 more errors)",
        json!({
            "theme": [THEME_STRING],
            "layout": [LAYOUT_STRING, LAYOUT_INVALID],
            "preview": [PREVIEW],
        }),
    );
    for preview in [json!(null), json!(""), json!(2), json!([])] {
        assert_invalid(
            &encrypt(
                &app,
                json!({ "theme": "cat", "layout": "full", "preview": preview }),
            )
            .await,
            PREVIEW,
            json!({ "preview": [PREVIEW] }),
        );
    }
    assert_invalid(
        &encrypt(&app, json!({ "theme": [], "layout": "wide" })).await,
        "The theme field is required. (and 1 more error)",
        json!({ "theme": ["The theme field is required."], "layout": [LAYOUT_INVALID] }),
    );
}

#[laravel::test(app = create_with_embeds_disabled)]
async fn the_route_is_not_found_when_embeds_are_disabled(app: Application) {
    let response = encrypt(&app, all_options()).await;

    response
        .assert_status(404)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), "{\n    \"message\": \"\"\n}");
}

#[laravel::test(app = create)]
async fn the_sixty_first_request_in_a_minute_is_throttled(app: Application) {
    for _ in 0..60 {
        encrypt(&app, json!({})).await.assert_status(422);
    }

    encrypt(&app, json!({})).await.assert_status(429);
}
