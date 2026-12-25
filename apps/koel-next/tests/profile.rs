use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Once;

use app::http::handlers::profile::{ConfirmEmailChange, EmailChangeRequested};
use futago_laravel::image::{ImageFormat, RgbImage};
use laravel::db::{self, values};
use laravel::mail;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const APP_KEY: &str = "base64:NObpYeJPZGYzFbO6ACVLDgnCiyMjW6xEnE2PpoezaOg=";
/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";
/// The host PHP's `put-api-me` answers were recorded on.
const PUT_HOST: &str = "127.0.0.1:8001";
const EMAIL: &str = "admin@koel.test";
const SERVER_ERROR: &str = "{\n    \"message\": \"Server Error\"\n}";

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("profile");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("storage")).unwrap();
        std::fs::write(root.join(".env"), format!("APP_KEY={APP_KEY}\n")).unwrap();
        // SAFETY: every test creates its app through this `Once` first, and only Rust code, which
        // locks the environment, reads it here.
        unsafe {
            std::env::set_var("FUTAGO_LEGACY_ENV", root.join(".env"));
            std::env::set_var("FUTAGO_LEGACY_STORAGE", root.join("storage"));
        }
    });
}

fn create() -> Application {
    create_with_envs(&[("MAIL_MAILER", "log")])
}

fn create_with_mailer() -> Application {
    create_with_envs(&[
        ("MAIL_MAILER", "resend"),
        ("APP_URL", "https://koel.test/"),
        ("CLEAN_URLS_ENABLED", "false"),
    ])
}

fn create_demo() -> Application {
    create_with_envs(&[("KOEL_DEMO", "true"), ("MAIL_MAILER", "log")])
}

fn create_with_envs(envs: &[(&'static str, &'static str)]) -> Application {
    use_test_php_storage();
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("APP_KEY", APP_KEY)])
        .with_envs(envs.iter().copied())
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

/// The admin the PHP probe signs in as, with Koel's default admin role and permissions.
async fn seed_admin() {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    let lastfm_session_key = laravel::crypt::encrypt_string("18pyrbgDZNgC7gwL").unwrap();
    let preferences = format!(r#"{{"lastfm_session_key":"{lastfm_session_key}"}}"#);
    db::table("users")
        .insert(values! {
            id: 1,
            name: "Flavio Raynor",
            email: "admin@koel.test",
            password: "$2y$12$2s1oJ0j7mEJbYcUtl3ZQnuqXvUnVf1GXXl7b0kF0CTGh2Y8hHd9vK",
            preferences: preferences,
            public_id: "81c923bc-f3c1-4bf3-b0d4-85d5b015a22a",
            organization_id: "01jf0000000000000000000000",
            subsonic_api_key: laravel::crypt::encrypt_string("b308bd03-b473-4c8c-b5ae-c44e25fbc4d4").unwrap(),
        })
        .await
        .unwrap();
    db::table("roles")
        .insert(values! { id: 1, name: "admin", guard_name: "web" })
        .await
        .unwrap();
    db::table("permissions")
        .insert([
            values! { id: 1, name: "manage settings", guard_name: "web" },
            values! { id: 2, name: "manage users", guard_name: "web" },
            values! { id: 3, name: "manage songs", guard_name: "web" },
            values! { id: 4, name: "manage radio stations", guard_name: "web" },
            values! { id: 5, name: "manage podcasts", guard_name: "web" },
        ])
        .await
        .unwrap();
    db::table("role_has_permissions")
        .insert([
            values! { permission_id: 5, role_id: 1 },
            values! { permission_id: 3, role_id: 1 },
            values! { permission_id: 1, role_id: 1 },
            values! { permission_id: 4, role_id: 1 },
            values! { permission_id: 2, role_id: 1 },
        ])
        .await
        .unwrap();
    db::table("model_has_roles")
        .insert(values! { role_id: 1, model_type: "App\\Models\\User", model_id: 1 })
        .await
        .unwrap();
    app::testing::seed_sanctum_token(1).await.unwrap();
}

#[laravel::test(app = create)]
async fn me_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app.get("/api/me").header("Host", "127.0.0.1:8014").await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-me/req-613b5dc8ef1c1c3e.json.body"),
    );
}

#[laravel::test(app = create)]
async fn me_answers_a_forged_token_as_a_guest(app: Application) {
    seed_admin().await;

    app.get("/api/me")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create)]
async fn me_answers_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    app.get("/api/me")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(401);
}

#[laravel::test(app = create)]
async fn me_answers_the_signed_in_user_with_phps_user_resource(app: Application) {
    seed_admin().await;

    let response = app
        .get("/api/me")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_ok()
        .assert_header("content-type", "application/json");
    futago_laravel::php_page::assert_same(
        &response.text(),
        include_str!("php/get-api-me/req-e4a121d3e79a7e58.json.body"),
    );
}

const IMAGES_DIR: &str = "../target/tmp/profile-images";

fn create_with_images_dir() -> Application {
    create_with_envs(&[
        ("MAIL_MAILER", "log"),
        ("IMAGE_STORAGE_DRIVER", "local"),
        ("IMAGE_STORAGE_DIR", IMAGES_DIR),
        ("IMAGE_STORAGE_URL", "https://images.koel.test/"),
    ])
}

/// Cells keyed `rows/<table>/<id>/<column>`, as in PHP's stored answers.
type Cells = BTreeMap<String, Value>;

/// The admin, and user 2 whose email is taken.
async fn seed_users() {
    seed_admin().await;
    db::table("users")
        .insert(values! {
            id: 2,
            name: "Other",
            email: "other@koel.test",
            password: "",
            organization_id: "01jf0000000000000000000000",
        })
        .await
        .unwrap();
}

/// Audits are numbered from 1, since their sequence goes on from one test to the next. The tokens
/// are left out: signing in refreshes `last_used_at`.
async fn cells() -> Cells {
    db::query!(
        "SELECT json_build_array('rows/' || rows.name || '/' || (rows.cells->>'id') || '/' || \
         cell.key, cell.value)::text \
         FROM (SELECT 'users' AS name, to_jsonb(users) AS cells FROM users \
         UNION ALL SELECT 'audits', to_jsonb(audits) \
         || jsonb_build_object('id', row_number() OVER (ORDER BY id)) FROM audits \
         UNION ALL SELECT 'organizations', to_jsonb(organizations) FROM organizations \
         UNION ALL SELECT 'model_has_roles', to_jsonb(model_has_roles) \
         || jsonb_build_object('id', model_id) FROM model_has_roles) AS rows, \
         jsonb_each(rows.cells) AS cell"
    )
    .select_as::<String>()
    .await
    .unwrap()
    .iter()
    .map(|cell| serde_json::from_str::<(String, Value)>(cell).unwrap())
    .collect()
}

async fn changed_since(before: &Cells) -> Cells {
    let after = cells().await;
    assert!(before.keys().all(|key| after.contains_key(key)));
    after
        .into_iter()
        .filter(|(key, value)| before.get(key) != Some(value))
        .collect()
}

async fn put_me(app: &Application, body: Value) -> TestResponse {
    app.put("/api/me")
        .header("Host", PUT_HOST)
        .header("Authorization", TOKEN_USER_1)
        .header("User-Agent", "")
        .json(body)
        .await
}

fn assert_exact(response: &TestResponse, status: u16, body: &str) {
    response
        .assert_status(status)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), body);
}

async fn update_admin(assignment: &str, value: Option<&str>) {
    let query = match assignment {
        "avatar" => db::query!("UPDATE users SET avatar = {value} WHERE id = 1"),
        "sso_provider" => db::query!("UPDATE users SET sso_provider = {value} WHERE id = 1"),
        "invitation_token" => {
            db::query!("UPDATE users SET invitation_token = {value} WHERE id = 1")
        }
        column => panic!("unexpected column {column}"),
    };
    query.update().await.unwrap();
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

#[laravel::test(app = create)]
async fn update_answers_and_writes_what_php_recorded(app: Application) {
    seed_users().await;
    let before = cells().await;

    let response = put_me(
        &app,
        json!({ "name": "futago-1", "email": "futago-1@example.com" }),
    )
    .await;

    response
        .assert_ok()
        .assert_header("content-type", "application/json");
    futago_laravel::php_page::assert_same(
        &response.text(),
        include_str!("php/put-api-me/req-6bdda2f491be7a78.json.body"),
    );

    let recorded: Value =
        serde_json::from_str(include_str!("php/put-api-me/req-6bdda2f491be7a78.json")).unwrap();
    let recorded = recorded["rows"].as_object().unwrap();
    let changed = changed_since(&before).await;
    let mut recorded_keys: Vec<&String> = recorded.keys().collect();
    recorded_keys.sort();
    assert_eq!(changed.keys().collect::<Vec<_>>(), recorded_keys);
    for (key, expected) in recorded {
        // The client's address differs from the recording's.
        if expected != "<changed>" && !key.ends_with("/ip_address") {
            assert_eq!(&changed[key], expected, "{key}");
        }
    }
}

#[laravel::test(app = create)]
async fn update_answers_invalid_input_as_php_and_changes_nothing(app: Application) {
    seed_users().await;
    let before = cells().await;

    for (target, expected) in [
        (
            "/api/me",
            include_str!("php/put-api-me/req-87c32a4118846ff2.json.body"),
        ),
        (
            "/api/me?futago_corpus_variant=1",
            include_str!("php/put-api-me/req-f58dcb2de6761078.json.body"),
        ),
    ] {
        let response = app
            .put(target)
            .header("Host", PUT_HOST)
            .header("Authorization", TOKEN_USER_1)
            .await;
        assert_exact(&response, 422, expected);
    }

    let starts_with = "The avatar field must start with one of the following: data:image\\/.";
    for (body, expected) in [
        (
            json!({ "name": " ", "email": "not-an-email" }),
            include_str!("php/put-api-me/req-c1449c0fac7bff51.json.body").to_owned(),
        ),
        (
            json!({ "name": "A", "email": "other@koel.test" }),
            r#"{"message":"The email has already been taken.","errors":{"email":["The email has already been taken."]}}"#
                .to_owned(),
        ),
        (
            json!({ "name": "A", "email": EMAIL, "avatar": "https://koel.test/a.png" }),
            format!(r#"{{"message":"{starts_with}","errors":{{"avatar":["{starts_with}"]}}}}"#),
        ),
        (
            json!({ "name": "A", "email": EMAIL, "avatar": 1 }),
            format!(
                r#"{{"message":"The avatar must be a string. (and 1 more error)","errors":{{"avatar":["The avatar must be a string.","{starts_with}"]}}}}"#
            ),
        ),
    ] {
        assert_exact(&put_me(&app, body).await, 422, &expected);
    }

    assert_exact(
        &put_me(&app, json!({ "name": ["A"], "email": EMAIL })).await,
        500,
        SERVER_ERROR,
    );
    assert_eq!(cells().await, before);
}

#[laravel::test(app = create_demo)]
async fn update_answers_guests_and_forged_tokens_with_401_even_in_demo_mode(app: Application) {
    seed_users().await;
    let before = cells().await;
    let body = json!({ "name": "futago-1", "email": "futago-1@example.com" });

    let guest = app
        .put("/api/me")
        .header("Host", PUT_HOST)
        .json(body.clone())
        .await;
    let forged = app
        .put("/api/me")
        .header("Host", PUT_HOST)
        .header("Authorization", "Bearer 1|futago-2")
        .json(body)
        .await;

    for expected in [
        include_str!("php/put-api-me/req-1440e0a90076c6a8.json.body"),
        include_str!("php/put-api-me/req-6673299a2726e695.json.body"),
    ] {
        assert_exact(&guest, 401, expected);
        assert_exact(&forged, 401, expected);
    }
    assert_eq!(cells().await, before);
}

#[laravel::test(app = create_demo)]
async fn update_is_disabled_in_demo_mode_but_for_admins(app: Application) {
    seed_users().await;
    app::testing::seed_sanctum_token(2).await.unwrap();
    let before = cells().await;

    let response = app
        .put("/api/me")
        .header("Authorization", "Bearer 2|futago-2")
        .json(json!({}))
        .await;
    response.assert_status(204);
    assert_eq!(response.text(), "");
    assert_eq!(cells().await, before);

    let response = put_me(&app, json!({ "name": "Admin", "email": EMAIL })).await;
    response.assert_ok();
    assert_eq!(response.json()["name"], "Admin");
}

#[laravel::test(app = create)]
async fn update_without_a_change_writes_nothing(app: Application) {
    seed_users().await;
    let before = cells().await;

    put_me(&app, json!({ "name": " Flavio Raynor ", "email": EMAIL }))
        .await
        .assert_ok();

    assert_eq!(cells().await, before);
}

#[laravel::test(app = create_with_mailer)]
async fn update_keeps_the_email_of_a_single_sign_on_user(app: Application) {
    seed_users().await;
    update_admin("sso_provider", Some("Google")).await;
    let mails = mail::fake();

    let response = put_me(&app, json!({ "name": "New", "email": "new@koel.test" })).await;

    response.assert_ok();
    mails.assert_nothing_sent();
    let body = response.json();
    assert_eq!(
        (&body["name"], &body["email"]),
        (&json!("New"), &json!(EMAIL))
    );
    let changed = cells().await;
    assert_eq!(changed["rows/audits/1/new_values"], r#"{"name":"New"}"#);
}

#[laravel::test(app = create)]
async fn update_fails_for_a_prospect(app: Application) {
    seed_users().await;
    update_admin("invitation_token", Some("token")).await;
    let before = cells().await;

    let response = put_me(&app, json!({ "name": "New", "email": EMAIL })).await;

    assert_exact(&response, 500, SERVER_ERROR);
    assert_eq!(cells().await, before);
}

#[laravel::test(app = create_with_mailer)]
async fn update_mails_a_link_that_confirms_the_new_email(app: Application) {
    seed_users().await;
    let mails = mail::fake();

    let response = put_me(
        &app,
        json!({ "name": "Flavio <b>", "email": "new+1@koel.test" }),
    )
    .await;

    response.assert_ok();
    let body = response.json();
    assert_eq!(
        (&body["name"], &body["email"]),
        (&json!("Flavio <b>"), &json!(EMAIL))
    );
    assert_eq!(cells().await["rows/users/1/email"], EMAIL);

    let notices = mails.sent::<EmailChangeRequested>();
    assert_eq!(notices.len(), 1);
    assert!(notices[0].has_to(EMAIL));
    assert_eq!(notices[0].subject(), "Your email address is being changed");

    let links = mails.sent::<ConfirmEmailChange>();
    assert_eq!(links.len(), 1);
    assert!(links[0].has_to("new+1@koel.test"));
    assert_eq!(links[0].subject(), "Confirm your new email address");
    assert!(links[0].html().unwrap().contains("Hey Flavio &lt;b&gt;,"));

    let payload = links[0]
        .mailable()
        .url
        .strip_prefix("https://koel.test/#/email-change/")
        .unwrap()
        .to_owned();
    let signed_path = db::query!("SELECT convert_from(decode({payload}, 'base64'), 'UTF8')")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap();
    assert!(signed_path.contains("&email=new%2B1%40koel.test&expires="));

    app.post(format!("/api/{signed_path}"))
        .await
        .assert_status(204);
    assert_eq!(cells().await["rows/users/1/email"], "new+1@koel.test");
}

/// One test for every stored avatar, since they share a directory.
#[laravel::test(app = create_with_images_dir)]
async fn update_stores_replaces_keeps_and_removes_the_avatar(app: Application) {
    let images_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("public")
        .join(IMAGES_DIR);
    let _ = std::fs::remove_dir_all(&images_dir);
    std::fs::create_dir_all(&images_dir).unwrap();
    std::fs::write(images_dir.join("old.webp"), "old").unwrap();
    let files = || -> Vec<String> {
        std::fs::read_dir(&images_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    };
    let profile =
        |avatar: &str| json!({ "name": "Flavio Raynor", "email": EMAIL, "avatar": avatar });

    seed_users().await;
    update_admin("avatar", Some("old.webp")).await;
    let before = cells().await;

    for unreadable in [
        "data:image/png;base64,bm90IGFuIGltYWdl",
        "data:image/png;base64,not base64!",
        "data:image/svg+xml;base64,bm90IGFuIGltYWdl",
    ] {
        assert_exact(&put_me(&app, profile(unreadable)).await, 500, SERVER_ERROR);
    }
    put_me(&app, json!({ "name": "Flavio Raynor", "email": EMAIL }))
        .await
        .assert_ok();
    assert_eq!(cells().await, before);
    assert_eq!(files(), ["old.webp"]);

    let mut png = Cursor::new(Vec::new());
    RgbImage::new(960, 20)
        .write_to(&mut png, ImageFormat::Png)
        .unwrap();
    let response = put_me(
        &app,
        profile(&data_uri("image/png", &png.into_inner()).await),
    )
    .await;
    response.assert_ok();
    let stored = files();
    assert_eq!(stored.len(), 1);
    assert_eq!(
        response.json()["avatar"],
        format!("https://images.koel.test/{}", stored[0])
    );
    let avif = std::fs::read(images_dir.join(&stored[0])).unwrap();
    let size = avif.windows(4).position(|name| name == b"ispe").unwrap() + 8;
    assert_eq!(avif[size..size + 8], [0, 0, 1, 224, 0, 0, 0, 10]);

    let changed = changed_since(&before).await;
    assert_eq!(changed["rows/users/1/avatar"], json!(stored[0]));
    assert_eq!(
        changed["rows/audits/1/old_values"],
        r#"{"avatar":"old.webp"}"#
    );
    assert_eq!(
        changed["rows/audits/1/new_values"],
        format!(r#"{{"avatar":"{}"}}"#, stored[0])
    );

    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"><script>alert(1)</script><rect width="8" height="8"/></svg>"#;
    let avatar = data_uri("image/svg+xml", svg.as_bytes()).await;
    put_me(&app, profile(&avatar)).await.assert_ok();
    let stored = files();
    assert_eq!(stored.len(), 1);
    assert!(stored[0].ends_with(".svg"));
    assert_eq!(
        std::fs::read_to_string(images_dir.join(&stored[0])).unwrap(),
        r#"<svg xmlns="http://www.w3.org/2000/svg"><rect width="8" height="8"></rect></svg>"#
    );

    let response = put_me(&app, profile("")).await;
    response.assert_ok();
    assert!(
        response.json()["avatar"]
            .as_str()
            .unwrap()
            .starts_with("https://www.gravatar.com/avatar/")
    );
    assert_eq!(cells().await["rows/users/1/avatar"], Value::Null);
    assert!(files().is_empty());

    update_admin("avatar", Some("https://koel.test/a.png")).await;
    app.put(format!("/api/me?name=Flavio+Raynor&email={EMAIL}&avatar="))
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_ok();
    assert_eq!(cells().await["rows/users/1/avatar"], Value::Null);
    std::fs::remove_dir_all(&images_dir).unwrap();
}
