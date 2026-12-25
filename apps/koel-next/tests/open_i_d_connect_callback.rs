use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Once;
use std::time::Duration;

use futago_laravel::image::{ImageFormat, RgbImage};
use futago_laravel::legacy_rate_limiter::sha1_hex;
use futago_laravel::legacy_session;
use futago_laravel::php_page::assert_same;
use laravel::db::{self, values};
use laravel::http::client;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const APP_KEY: &str = "base64:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
const ORGANIZATION: &str = "01jf0000000000000000000000";
const STATE: &str = "a3f1c2d4e5f60718293a4b5c6d7e8f9012345678";
const CALLBACK: &str =
    "/auth/oidc/callback?code=the-code&state=a3f1c2d4e5f60718293a4b5c6d7e8f9012345678";
const AVATARS: &str = "../target/tmp/oidc-callback-avatars";

const DISCOVERY: &str = "https://id.example.com/realm/.well-known/openid-configuration";
const TOKEN: &str = "https://id.example.com/token";
const USERINFO: &str = "https://id.example.com/userinfo";

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them. Tests share
/// this storage.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("oidc-callback");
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

fn create_without_oidc() -> Application {
    create_with_envs(&[])
}

fn create() -> Application {
    create_with_envs(&[
        ("SSO_OIDC_ISSUER", "https://id.example.com/realm"),
        ("SSO_OIDC_CLIENT_ID", "koel"),
        ("SSO_OIDC_CLIENT_SECRET", "secret"),
    ])
}

fn create_with_managers() -> Application {
    create_with_envs(&[
        ("SSO_OIDC_ISSUER", "https://id.example.com/realm/"),
        ("SSO_OIDC_CLIENT_ID", "koel"),
        ("SSO_OIDC_CLIENT_SECRET", "secret"),
        ("SSO_DEFAULT_ROLE", "Manager"),
    ])
}

fn create_with_envs(envs: &[(&'static str, &'static str)]) -> Application {
    use_test_php_storage();
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_KEY", APP_KEY),
            ("APP_DEBUG", "false"),
            ("IMAGE_STORAGE_DIR", AVATARS),
        ])
        .with_envs(envs.iter().copied())
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

async fn seed_koel() {
    db::table("organizations")
        .insert(values! { id: ORGANIZATION, name: "Koel", slug: "koel" })
        .await
        .unwrap();
    for (id, name) in [(1, "admin"), (2, "manager"), (3, "user")] {
        db::table("roles")
            .insert(values! { id: id, name: name, guard_name: "web" })
            .await
            .unwrap();
    }
}

async fn seed_user(id: i64, email: &str) {
    db::table("users")
        .insert(values! {
            id: id,
            name: "Old Name",
            email: email,
            password: "",
            organization_id: ORGANIZATION,
        })
        .await
        .unwrap();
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

fn claims() -> Value {
    json!({
        "sub": "123",
        "name": "Bruce Dickinson",
        "preferred_username": "bruce",
        "email": "bruce@iron.com",
        "email_verified": true,
        "picture": "https://id.example.com/bruce.png",
    })
}

fn fake_provider(claims: Value) -> client::HttpFake {
    client::fake()
        .with(
            DISCOVERY,
            json!({ "token_endpoint": TOKEN, "userinfo_endpoint": USERINFO }),
        )
        .with(TOKEN, json!({ "access_token": "the-token" }))
        .with(USERINFO, claims)
}

async fn callback(app: &Application) -> TestResponse {
    app.get(CALLBACK)
        .header("Host", "127.0.0.1:8001")
        .with_session(json!({ "state": STATE }))
        .await
}

/// The object the page posts to the window that opened it, once the page is the one PHP renders.
fn login_response(response: &TestResponse) -> Value {
    response
        .assert_status(200)
        .assert_header("content-type", "text/html; charset=utf-8");
    let page = response.text();
    let posted = page
        .split_once("postMessage(")
        .and_then(|(_, rest)| rest.split_once(", window.location.origin)"))
        .map(|(posted, _)| posted)
        .expect("the page posts the login response");
    let view = include_str!("../../koel-legacy/resources/views/sso-callback.blade.php");
    assert_same(&page, &view.replace("@json($loginResponse)", posted));
    serde_json::from_str(posted).unwrap()
}

async fn rows(query: &str) -> Vec<String> {
    let sql = match query {
        "users" => db::query!(
            "SELECT concat_ws(' ', id, name, email, coalesce(password, '-'), coalesce(avatar, '-'), \
             coalesce(sso_provider, '-'), coalesce(sso_id, '-'), organization_id) \
             FROM users ORDER BY id"
        ),
        "tokens" => db::query!(
            "SELECT concat_ws(' ', id, name, abilities, tokenable_type, tokenable_id, token) \
             FROM personal_access_tokens WHERE name = 'Koel' ORDER BY id"
        ),
        "roles" => {
            db::query!("SELECT concat_ws(' ', role_id, model_type, model_id) FROM model_has_roles")
        }
        "audits" => db::query!(
            "SELECT concat_ws(' ', event, auditable_type, auditable_id, \
             coalesce(user_id::text, '-'), url) FROM audits ORDER BY id"
        ),
        _ => panic!("unknown rows: {query}"),
    };
    sql.select_as::<String>().await.unwrap()
}

async fn sole_user_id() -> i64 {
    let ids = db::query!("SELECT id::bigint FROM users")
        .select_as::<i64>()
        .await
        .unwrap();
    assert_eq!(ids.len(), 1);
    ids[0]
}

/// How the database keeps the plain text token.
fn stored(token: &Value, abilities: &str, user_id: i64) -> String {
    let (id, plain_text) = token.as_str().unwrap().split_once('|').unwrap();
    let hash = hex::encode(Sha256::digest(plain_text.as_bytes()));
    format!("{id} Koel [\"{abilities}\"] App\\Models\\User {user_id} {hash}")
}

async fn audit_values() -> (Value, Value) {
    let values = db::query!("SELECT unnest(ARRAY[old_values, new_values]) FROM audits")
        .select_as::<String>()
        .await
        .unwrap();
    assert_eq!(values.len(), 2);
    (
        serde_json::from_str(&values[0]).unwrap(),
        serde_json::from_str(&values[1]).unwrap(),
    )
}

#[laravel::test(app = create_without_oidc)]
async fn the_community_license_answers_phps_404(app: Application) {
    seed_koel().await;
    seed_user(1, "admin@koel.test").await;
    app::testing::seed_sanctum_token(1).await.unwrap();

    for authorization in ["Bearer 1|futago-1", "Bearer 1|futago-2", ""] {
        let response = app
            .get("/auth/oidc/callback")
            .header("Host", "127.0.0.1:8001")
            .header("Authorization", authorization)
            .await;

        response
            .assert_status(404)
            .assert_header("content-type", "application/json");
        assert_eq!(
            response.text(),
            include_str!("php/get-auth-oidc-callback/req-d1239c52a01d8224.json.body"),
        );
    }

    let head = app
        .request(
            "HEAD".parse().expect("HEAD is a method"),
            "/auth/oidc/callback",
        )
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", "Bearer 1|futago-1")
        .await;
    head.assert_status(404)
        .assert_header("content-type", "application/json");
    assert_eq!(
        head.text(),
        include_str!("php/get-auth-oidc-callback/req-799be2e7ebed0e18.json.body"),
    );
}

#[laravel::test(app = create)]
async fn a_new_user_is_created_and_signed_in(app: Application) {
    seed_koel().await;
    seed_plus().await;
    let http = fake_provider(claims());

    let response = callback(&app).await;

    let tokens = login_response(&response);
    let id = sole_user_id().await;
    assert!(response.session("state").is_none());
    assert_eq!(
        rows("users").await,
        [format!(
            "{id} Bruce Dickinson bruce@iron.com - https://id.example.com/bruce.png \
             OpenID Connect 123 {ORGANIZATION}"
        )]
    );
    assert_eq!(rows("roles").await, [format!("3 App\\Models\\User {id}")]);
    assert_eq!(
        rows("tokens").await,
        [
            stored(&tokens["token"], "*", id),
            stored(&tokens["audio-token"], "audio", id)
        ]
    );
    let owner = db::query!("SELECT owner_id::bigint FROM organizations")
        .select_one_as::<i64>()
        .await
        .unwrap();
    assert_eq!(owner, Some(id));

    assert_eq!(
        rows("audits").await,
        [format!(
            "created App\\Models\\User {id} - http://127.0.0.1:8001{CALLBACK}"
        )]
    );
    let (_, created) = audit_values().await;
    assert_eq!(created["sso_provider"], "OpenID Connect");
    assert_eq!(created["avatar"], "https://id.example.com/bruce.png");
    assert!(created.get("password").is_none());

    http.assert_sent_count(3);
    http.assert_sent(|request| {
        request.url() == TOKEN
            && request.has_header("accept", "application/json")
            && request.body()
                == b"grant_type=authorization_code&client_id=koel&client_secret=secret&code=the-code\
                     &redirect_uri=http%3A%2F%2F127.0.0.1%3A8001%2Fauth%2Foidc%2Fcallback"
    });
    http.assert_sent(|request| {
        request.url() == USERINFO && request.has_header("authorization", "Bearer the-token")
    });

    let api_token = tokens["token"].as_str().unwrap();
    app.get("/api/me")
        .header("Authorization", format!("Bearer {api_token}"))
        .await
        .assert_status(200);
}

#[laravel::test(app = create_with_managers)]
async fn the_default_role_and_the_fallback_name_apply(app: Application) {
    seed_koel().await;
    seed_plus().await;
    let mut claims = claims();
    claims["name"] = json!(" ");
    claims["sub"] = json!(456);
    claims["picture"] = Value::Null;
    let _http = fake_provider(claims);

    login_response(&callback(&app).await);

    let id = sole_user_id().await;
    assert_eq!(
        rows("users").await,
        [format!(
            "{id} bruce bruce@iron.com - - OpenID Connect 456 {ORGANIZATION}"
        )]
    );
    assert_eq!(rows("roles").await, [format!("2 App\\Models\\User {id}")]);
}

#[laravel::test(app = create)]
async fn the_sso_id_wins_over_the_email_and_a_custom_avatar_stays(app: Application) {
    seed_koel().await;
    seed_plus().await;
    seed_user(1, "bruce@iron.com").await;
    seed_user(2, "other@iron.com").await;
    db::query!(
        "UPDATE users SET sso_provider = 'OpenID Connect', sso_id = '123', avatar = 'own.webp' \
         WHERE id = 2"
    )
    .update()
    .await
    .unwrap();
    let before = rows("users").await;
    let _http = fake_provider(claims());

    let tokens = login_response(&callback(&app).await);

    assert_eq!(rows("users").await, before);
    assert!(rows("audits").await.is_empty());
    assert_eq!(rows("tokens").await[0], stored(&tokens["token"], "*", 2));
}

#[laravel::test(app = create)]
async fn an_existing_email_is_linked_and_keeps_its_name(app: Application) {
    seed_koel().await;
    seed_plus().await;
    seed_user(1, "bruce@iron.com").await;
    let _http = fake_provider(claims());

    login_response(&callback(&app).await);

    assert_eq!(
        rows("users").await,
        [format!(
            "1 Old Name bruce@iron.com  https://id.example.com/bruce.png OpenID Connect 123 \
             {ORGANIZATION}"
        )]
    );
    let (old, new) = audit_values().await;
    assert_eq!(
        old.to_string(),
        r#"{"avatar":null,"sso_provider":null,"sso_id":null}"#
    );
    assert_eq!(
        new.to_string(),
        r#"{"avatar":"https://id.example.com/bruce.png","sso_provider":"OpenID Connect","sso_id":"123"}"#
    );
}

#[laravel::test(app = create)]
async fn a_prospect_accepts_its_invitation(app: Application) {
    seed_koel().await;
    seed_plus().await;
    seed_user(1, "bruce@iron.com").await;
    db::query!("UPDATE users SET name = '', invitation_token = 'invited'")
        .update()
        .await
        .unwrap();
    let _http = fake_provider(claims());

    login_response(&callback(&app).await);

    let accepted = db::query!(
        "SELECT name = 'Bruce Dickinson' AND invitation_token IS NULL \
         AND invitation_accepted_at IS NOT NULL FROM users"
    )
    .select_one_as::<bool>()
    .await
    .unwrap();
    assert_eq!(accepted, Some(true));
    let (_, new) = audit_values().await;
    let columns: Vec<&String> = new.as_object().unwrap().keys().collect();
    assert_eq!(
        columns,
        [
            "name",
            "invitation_accepted_at",
            "avatar",
            "sso_provider",
            "sso_id"
        ]
    );
}

#[laravel::test(app = create)]
async fn a_user_with_two_factor_gets_a_login_token(app: Application) {
    seed_koel().await;
    seed_plus().await;
    seed_user(1, "bruce@iron.com").await;
    db::query!("UPDATE users SET two_factor_confirmed_at = now()")
        .update()
        .await
        .unwrap();
    let _http = fake_provider(claims());

    let posted = login_response(&callback(&app).await);

    let token = posted["login_token"].as_str().unwrap();
    assert_eq!(
        posted.to_string(),
        format!(r#"{{"two_factor":true,"login_token":"{token}"}}"#)
    );
    assert_eq!(token.len(), 32);
    assert!(rows("tokens").await.is_empty());

    let plain_key = format!("koel-hash:two-factor login token.{token}");
    let key = db::query!("SELECT md5({plain_key})")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap();
    let hash = sha1_hex(&key);
    let cache = legacy_session::config().unwrap().cache();
    assert!(cache.join(&hash[..2]).join(&hash[2..4]).join(hash).exists());
}

#[laravel::test(app = create)]
async fn a_user_pending_deletion_is_unauthenticated(app: Application) {
    seed_koel().await;
    seed_plus().await;
    seed_user(1, "bruce@iron.com").await;
    db::query!("UPDATE users SET deletion_requested_at = now()")
        .update()
        .await
        .unwrap();
    let _http = fake_provider(claims());

    let page = callback(&app).await;
    page.assert_status(302);
    assert_eq!(page.header("location"), Some("http://127.0.0.1:8001"));

    let json = app
        .get(CALLBACK)
        .header("Accept", "application/json")
        .with_session(json!({ "state": STATE }))
        .await;
    json.assert_status(401);
    assert_eq!(json.text(), r#"{"error":"Unauthenticated."}"#);
    assert!(rows("tokens").await.is_empty());
}

#[laravel::test(app = create)]
async fn a_wrong_or_missing_state_fails_before_the_provider_is_asked(app: Application) {
    seed_koel().await;
    seed_plus().await;
    let http = fake_provider(claims());

    for (state, target) in [
        (json!({}), "/auth/oidc/callback"),
        (json!({}), CALLBACK),
        (
            json!({ "state": STATE }),
            "/auth/oidc/callback?code=the-code",
        ),
        (
            json!({ "state": STATE }),
            "/auth/oidc/callback?code=the-code&state=other",
        ),
    ] {
        let response = app.get(target).with_session(state).await;
        response.assert_status(500);
        assert!(response.session("state").is_none());
    }

    http.assert_nothing_sent();
    assert!(rows("users").await.is_empty());
}

#[laravel::test(app = create_without_oidc)]
async fn an_unset_oidc_config_fails(app: Application) {
    seed_koel().await;
    seed_plus().await;

    callback(&app).await.assert_status(500);
}

#[laravel::test(app = create)]
async fn an_unverified_email_or_a_refused_code_signs_nobody_in(app: Application) {
    seed_koel().await;
    seed_plus().await;
    seed_user(1, "bruce@iron.com").await;
    let before = rows("users").await;

    for verified in [json!(false), json!("true"), Value::Null] {
        let mut claims = claims();
        claims["email_verified"] = verified;
        let _http = fake_provider(claims);
        callback(&app).await.assert_status(500);
    }

    let _http = client::fake()
        .with(
            DISCOVERY,
            json!({ "token_endpoint": TOKEN, "userinfo_endpoint": USERINFO }),
        )
        .with(TOKEN, client::response().status(400));
    callback(&app).await.assert_status(500);

    assert_eq!(rows("users").await, before);
    assert!(rows("tokens").await.is_empty());
}

async fn base64(bytes: &[u8]) -> String {
    let hex = hex::encode(bytes);
    db::query!("SELECT translate(encode(decode({hex}, 'hex'), 'base64'), E'\\n', '')")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap()
}

async fn stored_avatar_after_signing_in(app: &Application, picture: String) -> Vec<u8> {
    let mut claims = claims();
    claims["picture"] = json!(picture);
    let _http = fake_provider(claims);
    login_response(&callback(app).await);

    let file_name = db::query!("SELECT avatar FROM users")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("public")
        .join(AVATARS)
        .join(file_name);
    std::fs::read(path).unwrap()
}

#[laravel::test(app = create)]
async fn an_inline_avatar_is_scaled_down_and_stored(app: Application) {
    seed_koel().await;
    seed_plus().await;
    let mut png = Cursor::new(Vec::new());
    RgbImage::new(960, 40)
        .write_to(&mut png, ImageFormat::Png)
        .unwrap();
    let encoded = base64(&png.into_inner()).await;

    let avif =
        stored_avatar_after_signing_in(&app, format!("data:image/png;base64,{encoded}")).await;

    assert_eq!(&avif[4..12], b"ftypavif");
    let size = avif.windows(4).position(|name| name == b"ispe").unwrap() + 8;
    assert_eq!(avif[size..size + 8], [0, 0, 1, 224, 0, 0, 0, 20]);
}

#[laravel::test(app = create)]
async fn an_inline_svg_avatar_is_sanitized(app: Application) {
    seed_koel().await;
    seed_plus().await;
    let svg = r##"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" onload="alert(1)"><script>alert(1)</script><defs><linearGradient id="a" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#fff"/></linearGradient></defs><rect width="64" height="64" fill="#fd4b2d"/><a href="javascript:alert(1)"><text x="50%">BD</text></a></svg>"##;
    let encoded = base64(svg.as_bytes()).await;

    let clean =
        stored_avatar_after_signing_in(&app, format!("data:image/svg+xml;base64,{encoded}")).await;

    assert_eq!(
        String::from_utf8(clean).unwrap(),
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><defs><linearGradient id="a" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#fff"></stop></linearGradient></defs><rect width="64" height="64" fill="#fd4b2d"></rect><text x="50%">BD</text></svg>"##
    );
}

#[laravel::test(app = create)]
async fn a_server_path_is_not_an_avatar(app: Application) {
    seed_koel().await;
    seed_plus().await;
    let mut claims = claims();
    claims["picture"] = json!("/etc/passwd");
    let _http = fake_provider(claims);

    callback(&app).await.assert_status(500);
    assert!(rows("users").await.is_empty());
}
