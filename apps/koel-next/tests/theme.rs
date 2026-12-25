use std::io::Cursor;
use std::path::PathBuf;
use std::time::Duration;

use futago_laravel::image::{ImageFormat, RgbImage};
use futago_laravel::php_page::assert_same;
use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

async fn seed_user() {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    db::table("users")
        .insert(values! {
            id: 1,
            name: "Flavio Raynor",
            email: "admin@koel.test",
            password: "$2y$12$2s1oJ0j7mEJbYcUtl3ZQnuqXvUnVf1GXXl7b0kF0CTGh2Y8hHd9vK",
            public_id: "81c923bc-f3c1-4bf3-b0d4-85d5b015a22a",
            organization_id: "01jf0000000000000000000000",
        })
        .await
        .unwrap();
    app::testing::seed_sanctum_token(1).await.unwrap();
}

#[laravel::test(app = create)]
async fn index_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .get("/api/themes")
        .header("Host", "127.0.0.1:8001")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-themes/req-3614dde233252b92.json.body"),
    );
}

#[laravel::test(app = create)]
async fn index_answers_a_forged_token_as_a_guest(app: Application) {
    seed_user().await;

    app.get("/api/themes")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create)]
async fn index_answers_a_signed_in_user_with_the_community_license_404(app: Application) {
    seed_user().await;

    let response = app
        .get("/api/themes")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_status(404)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-themes/req-106d3d4ccfe2e634.json.body"),
    );
}

const THEME_ID: &str = "01jf0000000000000000000001";

async fn seed_theme() {
    db::table("themes")
        .insert(values! { id: THEME_ID, user_id: 1, name: "Midnight", properties: "{}" })
        .await
        .unwrap();
}

async fn assert_theme_is_kept() {
    let themes = db::query!("SELECT id FROM themes")
        .select_as::<String>()
        .await
        .unwrap();
    assert_eq!(themes, [THEME_ID]);
}

#[laravel::test(app = create)]
async fn destroy_answers_a_guest_or_a_forged_token_with_koels_unauthenticated_body(
    app: Application,
) {
    seed_user().await;
    seed_theme().await;

    let uri = format!("/api/themes/{THEME_ID}");
    for request in [
        app.delete(&uri),
        app.delete(&uri)
            .header("Authorization", "Bearer 1|futago-2"),
        app.delete("/api/themes/99999999"),
    ] {
        let response = request.header("Host", "127.0.0.1:8001").await;

        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert_theme_is_kept().await;
}

#[laravel::test(app = create)]
async fn destroy_answers_an_existing_theme_with_the_community_license_404(app: Application) {
    seed_user().await;
    seed_theme().await;

    let response = app
        .delete(format!("/api/themes/{THEME_ID}"))
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_status(404)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), "{\n    \"message\": \"\"\n}");
    assert_theme_is_kept().await;
}

#[laravel::test(app = create)]
async fn destroy_answers_a_missing_theme_with_the_model_not_found_404(app: Application) {
    seed_user().await;
    seed_theme().await;

    for (segment, id) in [
        ("99999999", "99999999"),
        ("01jf0000000000000000000002", "01jf0000000000000000000002"),
        ("a%00b", "a\\u0000b"),
    ] {
        let response = app
            .delete(format!("/api/themes/{segment}"))
            .header("Host", "127.0.0.1:8001")
            .header("Authorization", TOKEN_USER_1)
            .await;

        response
            .assert_status(404)
            .assert_header("content-type", "application/json");
        assert_eq!(
            response.text(),
            format!(
                "{{\n    \"message\": \"No query results for model [App\\\\Models\\\\Theme] {id}\"\n}}"
            ),
        );
    }
    assert_theme_is_kept().await;
}

const IMAGES_DIR: &str = "../target/tmp/theme-images";
const IMAGES_URL: &str = "https://images.koel.test/";

fn create_with_images() -> Application {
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

async fn seed_license(is_valid: bool) {
    db::table("licenses")
        .insert(values! { id: 100, key: "unread", hash: "hash", instance: "{}", meta: "{}" })
        .await
        .unwrap();
    app::models::license::cache_status(100, is_valid, Duration::from_secs(60))
        .await
        .unwrap();
}

async fn post(app: &Application, authorization: &str, body: Value) -> TestResponse {
    app.post("/api/themes")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", authorization)
        .json(body)
        .await
}

#[derive(db::FromRow)]
struct StoredTheme {
    id: String,
    user_id: i64,
    name: String,
    thumbnail: Option<String>,
    properties: String,
    has_timestamps: bool,
}

/// The themes other than the one `seed_theme` stores.
async fn new_themes() -> Vec<StoredTheme> {
    db::query!(
        "SELECT id, CAST(user_id AS bigint) AS user_id, name, thumbnail, properties, \
         created_at = updated_at AND created_at > now() AT TIME ZONE 'UTC' - interval '1 minute' \
         AS has_timestamps FROM themes WHERE id <> {THEME_ID}"
    )
    .select_as::<StoredTheme>()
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

/// Reads, then removes, a file of the images disk.
fn take_file(file_name: &str) -> Vec<u8> {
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
async fn store_answers_the_recorded_community_404s_and_changes_nothing(app: Application) {
    seed_user().await;
    seed_theme().await;

    for (target, expected) in [
        (
            "/api/themes",
            include_str!("php/post-api-themes/req-16c631171b49a312.json.body"),
        ),
        (
            "/api/themes",
            include_str!("php/post-api-themes/req-5b6c264db9236897.json.body"),
        ),
        (
            "/api/themes",
            include_str!("php/post-api-themes/req-882059ef9e8069cd.json.body"),
        ),
        (
            "/api/themes?futago_corpus_variant=1",
            include_str!("php/post-api-themes/req-eeae1d3172292658.json.body"),
        ),
    ] {
        let response = app
            .post(target)
            .header("Host", "127.0.0.1:8001")
            .header("Authorization", TOKEN_USER_1)
            .await;

        response
            .assert_status(404)
            .assert_header("content-type", "application/json");
        assert_same(&response.text(), expected);
    }
    assert_theme_is_kept().await;
}

#[laravel::test(app = create)]
async fn store_answers_a_guest_or_a_forged_token_with_the_recorded_401(app: Application) {
    seed_user().await;
    seed_theme().await;

    for expected in [
        include_str!("php/post-api-themes/req-796a903f91c98448.json.body"),
        include_str!("php/post-api-themes/req-9935d29ce0bef1b5.json.body"),
    ] {
        let guest = app
            .post("/api/themes")
            .header("Host", "127.0.0.1:8001")
            .await;
        let forged = post(&app, "Bearer 1|futago-2", json!({ "name": "Dawn" })).await;

        for response in [guest, forged] {
            response
                .assert_status(401)
                .assert_header("content-type", "application/json");
            assert_same(&response.text(), expected);
        }
    }
    assert_theme_is_kept().await;
}

#[laravel::test(app = create)]
async fn store_answers_404_before_validation_with_an_invalid_license(app: Application) {
    seed_user().await;
    seed_license(false).await;

    post(&app, TOKEN_USER_1, json!({})).await.assert_status(404);
}

#[laravel::test(app = create_with_images)]
async fn store_creates_a_plus_users_theme_with_its_images(app: Application) {
    seed_user().await;
    seed_license(true).await;
    seed_theme().await;
    let mut png = Cursor::new(Vec::new());
    RgbImage::new(2600, 26)
        .write_to(&mut png, ImageFormat::Png)
        .unwrap();

    let response = post(
        &app,
        TOKEN_USER_1,
        json!({
            "name": " Test/Thème ",
            "fg_color": "#ffffff",
            "bg_color": "#000000",
            "highlight_color": "#ff0000<script>alert(1)</script>",
            "bg_image": data_uri("image/png", &png.into_inner()).await,
            "font_family": "\"Fira Sans\", A & B",
            "font_size": "16.5",
        }),
    )
    .await;

    response
        .assert_status(201)
        .assert_header("content-type", "application/json");
    let themes = new_themes().await;
    assert_eq!(themes.len(), 1);
    let theme = &themes[0];
    assert_eq!((theme.user_id, theme.name.as_str()), (1, "Test/Thème"));
    assert!(theme.has_timestamps);
    assert_eq!(theme.id, theme.id.to_lowercase());

    let stored: Value = serde_json::from_str(&theme.properties).unwrap();
    let image = stored["--bg-image"].as_str().unwrap();
    let thumbnail = theme.thumbnail.as_deref().unwrap();
    assert_eq!(
        theme.properties,
        format!(
            r##"{{"--color-fg":"#ffffff","--color-bg":"#000000","--bg-image":"{image}","--color-highlight":"#ff0000","--font-family":"\"Fira Sans\", A &amp; B","--font-size":16.5}}"##
        )
    );
    assert_eq!(
        response.text(),
        format!(
            r##"{{"type":"themes","id":"{}","name":"Test\/Th\u00e8me","thumbnail_color":"#000000","thumbnail_image":"https:\/\/images.koel.test\/{thumbnail}","properties":{{"--color-fg":"#ffffff","--color-bg":"#000000","--bg-image":"url(\"https:\/\/images.koel.test\/{image}\")","--color-highlight":"#ff0000","--font-family":"\"Fira Sans\", A &amp; B","--font-size":"16.5px"}},"is_custom":true}}"##,
            theme.id
        )
    );
    assert_eq!(avif_size(&take_file(image)), (2560, 26));
    assert_eq!(avif_size(&take_file(thumbnail)), (640, 6));
}

#[laravel::test(app = create)]
async fn store_defaults_everything_but_the_name(app: Application) {
    seed_user().await;
    seed_license(true).await;

    let response = post(
        &app,
        TOKEN_USER_1,
        json!({ "name": "Plain", "fg_color": null, "bg_image": "" }),
    )
    .await;

    response.assert_status(201);
    let themes = new_themes().await;
    assert_eq!(themes.len(), 1);
    assert_eq!(themes[0].thumbnail, None);
    assert_eq!(
        themes[0].properties,
        r#"{"--color-fg":"","--color-bg":"","--bg-image":"","--color-highlight":"","--font-family":"","--font-size":0}"#
    );
    assert_eq!(
        response.text(),
        format!(
            r#"{{"type":"themes","id":"{}","name":"Plain","thumbnail_color":"","thumbnail_image":"","properties":{{"--color-fg":"","--color-bg":"","--bg-image":"","--color-highlight":"","--font-family":"","--font-size":"13.0px"}},"is_custom":true}}"#,
            themes[0].id
        )
    );
}

#[laravel::test(app = create)]
async fn store_formats_font_sizes_like_php(app: Application) {
    seed_user().await;
    seed_license(true).await;

    for (index, (font_size, stored, shown)) in [
        (json!(16), r#""--font-size":16}"#, "16px"),
        (json!("1.60e1"), r#""--font-size":16}"#, "16px"),
        (json!(".5"), r#""--font-size":0.5}"#, "0.5px"),
        // `json_encode()` fails on `INF`: PHP stores an empty string.
        (json!("1e999"), "", "INFpx"),
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("Theme {index}");
        let response = post(
            &app,
            TOKEN_USER_1,
            json!({ "name": name, "font_size": font_size }),
        )
        .await;

        response.assert_status(201);
        let body: Value = serde_json::from_str(&response.text()).unwrap();
        assert_eq!(body["properties"]["--font-size"], shown);
        let themes = new_themes().await;
        let theme = themes.iter().find(|theme| theme.name == name).unwrap();
        assert!(theme.properties.ends_with(stored), "{}", theme.properties);
        assert_eq!(theme.properties.is_empty(), stored.is_empty());
    }
}

#[laravel::test(app = create_with_images)]
async fn store_sanitizes_an_svg_background(app: Application) {
    seed_user().await;
    seed_license(true).await;
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"><script>alert(1)</script><rect width="8" height="8"/></svg>"##;

    post(
        &app,
        TOKEN_USER_1,
        json!({ "name": "Svg", "bg_image": data_uri("image/svg+xml", svg.as_bytes()).await }),
    )
    .await
    .assert_status(201);

    let theme = new_themes().await.remove(0);
    let stored: Value = serde_json::from_str(&theme.properties).unwrap();
    let image = stored["--bg-image"].as_str().unwrap();
    let thumbnail = theme.thumbnail.as_deref().unwrap();
    assert_ne!(image, thumbnail);
    for file_name in [image, thumbnail] {
        assert!(file_name.ends_with(".svg"));
        assert_eq!(
            String::from_utf8(take_file(file_name)).unwrap(),
            r#"<svg xmlns="http://www.w3.org/2000/svg"><rect width="8" height="8"></rect></svg>"#
        );
    }
}

#[laravel::test(app = create_with_images)]
async fn store_fails_like_phps_encoder_on_base64_that_is_no_image(app: Application) {
    seed_user().await;
    seed_license(true).await;

    for bg_image in [
        "data:image/png;base64,bm90IGFuIGltYWdl",
        "data:image/svg+xml;base64,bm90IGFuIGltYWdl",
        "bm90IGFuIGltYWdl",
    ] {
        let response = post(
            &app,
            TOKEN_USER_1,
            json!({ "name": "Broken", "bg_image": bg_image }),
        )
        .await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
    }
    assert!(new_themes().await.is_empty());
}

#[laravel::test(app = create)]
async fn store_answers_phps_validation_errors(app: Application) {
    seed_user().await;
    seed_license(true).await;

    let required = "The name field is required.";
    let too_long = "The name may not be greater than 191 characters.";
    for (body, message, errors) in [
        (json!({}), required, json!({ "name": [required] })),
        (
            json!({ "name": "é".repeat(192) }),
            too_long,
            json!({ "name": [too_long] }),
        ),
        (
            json!({
                "name": 12,
                "fg_color": 1,
                "bg_color": ["#000"],
                "font_family": false,
                "font_size": "16px",
                "bg_image": "https://koel.test/c.png",
                "highlight_color": {},
            }),
            "The name must be a string. (and 6 more errors)",
            json!({
                "name": ["The name must be a string."],
                "fg_color": ["The fg color must be a string."],
                "bg_color": ["The bg color must be a string."],
                "font_family": ["The font family must be a string."],
                "font_size": ["The font size must be a number."],
                "bg_image": ["Invalid image for bg_image"],
                "highlight_color": ["The highlight color must be a string."],
            }),
        ),
        (
            json!({ "name": "Koel", "font_size": "inf", "bg_image": ["a"] }),
            "The font size must be a number. (and 2 more errors)",
            json!({
                "font_size": ["The font size must be a number."],
                "bg_image": ["The bg image must be a string.", "Invalid image for bg_image"],
            }),
        ),
    ] {
        let response = post(&app, TOKEN_USER_1, body).await;

        response
            .assert_status(422)
            .assert_header("content-type", "application/json");
        assert_eq!(
            response.text(),
            json!({ "message": message, "errors": errors }).to_string()
        );
    }
    assert!(new_themes().await.is_empty());

    post(&app, TOKEN_USER_1, json!({ "name": "é".repeat(191) }))
        .await
        .assert_status(201);
}
