use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Once;
use std::time::Duration;

use app::http::handlers::reset_password::PasswordChanged;
use futago_laravel::legacy_rate_limiter::sha1_hex;
use futago_laravel::legacy_session;
use laravel::db::{self, values};
use laravel::http::client;
use laravel::mail;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const APP_KEY: &str = "base64:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";
const CACHE_KEY: &str = "app.composite-tokens.1|futago-1";
const HOST: &str = "127.0.0.1:8001";
const TARGET: &str = "/api/me/password";
const EMAIL: &str = "user1@koel.test";
const OLD: &str = " old-secret ";
const NEW: &str = "new-secret-1234";

const BOTH_REQUIRED: &str = include_str!("php/put-api-me-password/req-17ea69591bc94284.json.body");
const CURRENT_REQUIRED: &str =
    include_str!("php/put-api-me-password/req-c94d9408af2a9da7.json.body");
const INVALID_CURRENT: &str = r#"{"message":"Invalid current password","errors":{"current_password":["Invalid current password"]}}"#;

/// Cells keyed `rows/<table>/<id>/<column>`, as in PHP's stored answers.
type Cells = BTreeMap<String, Value>;

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them. Tests share
/// this storage, so only one of them may rely on a given key.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("change-password");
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
    create_with_envs(&[("MAIL_MAILER", "resend")])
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

/// Users 1 and 2 with this stored password and the token of their id, then tokens 11 to 13 of user
/// 1, whose plain texts are `session-<id>`.
async fn seed(password: Option<&str>) {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    for id in 1..=2 {
        db::table("users")
            .insert(values! {
                id: id,
                name: "Flavio <b>",
                email: format!("user{id}@koel.test"),
                password: password,
                organization_id: "01jf0000000000000000000000",
            })
            .await
            .unwrap();
        app::testing::seed_sanctum_token(id).await.unwrap();
    }
    for id in 11..=13 {
        db::table("personal_access_tokens")
            .insert(values! {
                id: id,
                tokenable_type: "App\\Models\\User",
                tokenable_id: 1,
                name: "Koel",
                token: hex::encode(Sha256::digest(format!("session-{id}").as_bytes())),
            })
            .await
            .unwrap();
    }
    // The ids given above don't advance the sequence.
    db::query!("SELECT setval(pg_get_serial_sequence('personal_access_tokens', 'id'), 100)")
        .select_one_as::<i64>()
        .await
        .unwrap();
}

async fn seed_with_old_password() {
    let hash = laravel::hash::make(OLD).await.unwrap().into_string();
    seed(Some(&hash)).await;
}

async fn set_sso_provider(provider: &str) {
    db::query!("UPDATE users SET sso_provider = {provider}, sso_id = 'abc' WHERE id = 1")
        .update()
        .await
        .unwrap();
}

async fn change(app: &Application, body: Value) -> TestResponse {
    app.put(TARGET)
        .header("Host", HOST)
        .header("User-Agent", "Futago")
        .header("Authorization", TOKEN_USER_1)
        .json(body)
        .await
}

fn passwords(current: &str, new: &str) -> Value {
    json!({ "current_password": current, "new_password": new })
}

async fn current_password_is(password: &str) -> bool {
    let hash = db::query!("SELECT password FROM users WHERE id = 1")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap();
    hash.starts_with("$2y$") && laravel::hash::check(password, hash).await
}

async fn token_ids() -> Vec<i64> {
    db::query!("SELECT id FROM personal_access_tokens ORDER BY id")
        .select_as::<i64>()
        .await
        .unwrap()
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
         UNION ALL SELECT 'organizations', to_jsonb(organizations) FROM organizations) AS rows, \
         jsonb_each(rows.cells) AS cell"
    )
    .select_as::<String>()
    .await
    .unwrap()
    .iter()
    .map(|cell| serde_json::from_str::<(String, Value)>(cell).unwrap())
    .collect()
}

fn cache_file(key: &str) -> PathBuf {
    let hash = sha1_hex(key);
    let cache = legacy_session::config().unwrap().cache();
    cache.join(&hash[..2]).join(&hash[2..4]).join(hash)
}

fn write_cache_file(key: &str, value: &str) {
    let path = cache_file(key);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let contents = format!("9999999999s:{}:\"{value}\";", value.len());
    std::fs::write(path, contents).unwrap();
}

/// The new API token of an empty 204.
fn new_token(response: &TestResponse) -> String {
    response
        .assert_status(204)
        .assert_header_missing("content-type");
    assert_eq!(response.text(), "");
    response.header("authorization").unwrap().to_owned()
}

fn assert_exact(response: &TestResponse, status: u16, body: &str) {
    response
        .assert_status(status)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), body);
}

/// PHP's probes hold no accepted password, so no stored answer lists these cells.
#[laravel::test(app = create_with_mailer)]
async fn a_valid_current_password_changes_only_the_password_and_the_session(app: Application) {
    seed_with_old_password().await;
    let before = cells().await;
    let mails = mail::fake();

    // `TrimStrings` trims `new_password`, but not `current_password`.
    let response = change(&app, passwords(OLD, &format!(" {NEW} "))).await;

    let token = new_token(&response);
    assert!(current_password_is(NEW).await);

    let after = cells().await;
    assert!(before.keys().all(|key| after.contains_key(key)));
    let changed: Cells = after
        .into_iter()
        .filter(|(key, value)| before.get(key) != Some(value))
        .collect();
    let users: Vec<&String> = changed
        .keys()
        .filter(|key| !key.starts_with("rows/audits/1/"))
        .collect();
    assert_eq!(users, ["rows/users/1/password", "rows/users/1/updated_at"]);
    for (column, expected) in [
        ("auditable_id", json!("1")),
        ("auditable_type", json!("App\\Models\\User")),
        ("event", json!("updated")),
        ("new_values", json!("[]")),
        ("old_values", json!("[]")),
        ("tags", Value::Null),
        ("url", json!("http://127.0.0.1:8001/api/me/password")),
        ("user_agent", json!("Futago")),
        ("user_id", json!(1)),
        ("user_type", json!("App\\Models\\User")),
    ] {
        let actual = &changed[&format!("rows/audits/1/{column}")];
        assert_eq!(
            actual.to_string().trim_matches('"'),
            expected.to_string().trim_matches('"'),
            "{column}"
        );
    }

    let (id, plain_text) = token.split_once('|').unwrap();
    let hash = hex::encode(Sha256::digest(plain_text.as_bytes()));
    let kept = db::query!(
        "SELECT concat_ws(' ', id, name, abilities, tokenable_type, tokenable_id, token, \
         last_used_at, expires_at) FROM personal_access_tokens WHERE id <> 2"
    )
    .select_as::<String>()
    .await
    .unwrap();
    assert_eq!(
        kept,
        [format!("{id} Koel [\"*\"] App\\Models\\User 1 {hash}")]
    );
    assert_eq!(token_ids().await.len(), 2);

    let sent = mails.sent::<PasswordChanged>();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].has_to(EMAIL));
    assert!(sent[0].html().unwrap().contains("Hey Flavio &lt;b&gt;,"));

    app.get("/api/one-time-token")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(401);
    app.get("/api/one-time-token")
        .header("Authorization", format!("Bearer {token}"))
        .await
        .assert_status(200);
}

#[laravel::test(app = create)]
async fn the_session_keeps_its_audio_token_and_the_others_are_revoked(app: Application) {
    seed_with_old_password().await;
    laravel::cache::put(CACHE_KEY, "11|session-11", Duration::from_secs(60))
        .await
        .unwrap();
    let mails = mail::fake();

    let token = new_token(&change(&app, passwords(OLD, NEW)).await);

    mails.assert_nothing_sent();
    let new_id: i64 = token.split_once('|').unwrap().0.parse().unwrap();
    assert_eq!(token_ids().await, [2, 11, new_id]);
    assert_eq!(
        laravel::cache::get::<String>(CACHE_KEY).await.unwrap(),
        None
    );
    let key = format!("app.composite-tokens.{token}");
    assert_eq!(
        laravel::cache::get::<String>(&key).await.unwrap(),
        Some("11|session-11".to_owned())
    );
    assert_eq!(
        std::fs::read_to_string(cache_file(&key)).unwrap(),
        "9999999999s:13:\"11|session-11\";"
    );
}

/// The token's plain text differs from the other tests', which share the PHP storage.
#[laravel::test(app = create)]
async fn a_session_opened_by_the_php_app_keeps_its_audio_token(app: Application) {
    seed_with_old_password().await;
    let key = "app.composite-tokens.12|session-12";
    write_cache_file(key, "11|session-11");

    let response = app
        .put(TARGET)
        .header("Authorization", "Bearer 12|session-12")
        .json(passwords(OLD, NEW))
        .await;

    let token = new_token(&response);
    let new_id: i64 = token.split_once('|').unwrap().0.parse().unwrap();
    assert_eq!(token_ids().await, [2, 11, new_id]);
    assert!(!cache_file(key).exists());
}

#[laravel::test(app = create)]
async fn a_changed_password_cancels_the_pending_email_change(app: Application) {
    seed_with_old_password().await;
    // User 2, since the other tests change user 1's password in the same PHP storage.
    let key = db::query!("SELECT md5('koel-hash:latest email change request.2')")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap();
    write_cache_file(&key, "pending");

    let response = app
        .put(TARGET)
        .header("Authorization", "Bearer 2|futago-2")
        .json(passwords(OLD, NEW))
        .await;

    new_token(&response);
    assert!(!cache_file(&key).exists());
}

#[laravel::test(app = create)]
async fn a_user_without_a_password_sets_one_without_the_current_one(app: Application) {
    seed(None).await;
    set_sso_provider("Google").await;

    new_token(&change(&app, json!({ "new_password": NEW })).await);
    assert!(current_password_is(NEW).await);

    db::query!("UPDATE users SET password = '' WHERE id = 1")
        .update()
        .await
        .unwrap();
    app::testing::seed_sanctum_token(1).await.unwrap();
    // `string` without `nullable` refuses the null an empty string becomes.
    assert_exact(
        &change(&app, passwords("", NEW)).await,
        422,
        r#"{"message":"The current password must be a string.","errors":{"current_password":["The current password must be a string."]}}"#,
    );
    new_token(&change(&app, passwords("anything", NEW)).await);
    assert!(current_password_is(NEW).await);
}

#[laravel::test(app = create)]
async fn a_form_works_and_only_72_bytes_of_the_password_count(app: Application) {
    seed_with_old_password().await;
    let password = "a".repeat(80);

    let response = app
        .put(TARGET)
        .header("Authorization", TOKEN_USER_1)
        .form([("current_password", OLD), ("new_password", &password)])
        .await;

    new_token(&response);
    assert!(current_password_is(&password).await);
}

#[laravel::test(app = create)]
async fn invalid_fields_answer_phps_errors_and_change_nothing(app: Application) {
    seed_with_old_password().await;
    let before = cells().await;

    for (body, expected) in [
        (json!({}), BOTH_REQUIRED),
        (passwords(" ", " "), BOTH_REQUIRED),
        (json!({ "new_password": NEW }), CURRENT_REQUIRED),
        (passwords(OLD.trim(), NEW), INVALID_CURRENT),
        (
            json!({ "current_password": 12, "new_password": [1] }),
            r#"{"message":"The current password must be a string. (and 2 more errors)","errors":{"current_password":["The current password must be a string."],"new_password":["The new password must be a string.","The new password must be at least 6 characters."]}}"#,
        ),
        (
            passwords("wrong", " éàüöï "),
            r#"{"message":"The new password must be at least 6 characters.","errors":{"new_password":["The new password must be at least 6 characters."]}}"#,
        ),
    ] {
        assert_exact(&change(&app, body).await, 422, expected);
    }

    for (target, expected) in [
        (TARGET, BOTH_REQUIRED),
        (
            "/api/me/password?futago_corpus_variant=1",
            include_str!("php/put-api-me-password/req-3e29068f576b55aa.json.body"),
        ),
    ] {
        let response = app
            .put(target)
            .header("Host", HOST)
            .header("Authorization", TOKEN_USER_1)
            .await;
        assert_exact(&response, 422, expected);
    }

    assert_eq!(cells().await, before);
    assert_eq!(token_ids().await, [1, 2, 11, 12, 13]);
}

#[laravel::test(app = create)]
async fn a_reverse_proxy_user_is_forbidden_once_the_fields_are_valid(app: Application) {
    seed(None).await;
    set_sso_provider("Reverse Proxy").await;
    let before = cells().await;

    change(&app, json!({})).await.assert_status(422);
    assert_exact(
        &change(&app, json!({ "new_password": NEW })).await,
        403,
        "{\n    \"message\": \"Password is managed by your SSO provider.\"\n}",
    );

    assert_eq!(cells().await, before);
    assert_eq!(token_ids().await, [1, 2, 11, 12, 13]);
}

#[laravel::test(app = create)]
async fn outside_production_neither_strength_nor_leaks_are_checked(app: Application) {
    seed_with_old_password().await;
    let http = client::fake();

    new_token(&change(&app, passwords(OLD, "simple")).await);

    http.assert_nothing_sent();
}

#[laravel::test(app = create_demo)]
async fn demo_mode_answers_204_without_changing_anything_but_for_admins(app: Application) {
    seed_with_old_password().await;
    let before = cells().await;

    for body in [passwords(OLD, NEW), json!({})] {
        let response = change(&app, body).await;
        response
            .assert_status(204)
            .assert_header_missing("authorization");
        assert_eq!(response.text(), "");
    }
    assert_eq!(cells().await, before);
    assert_eq!(token_ids().await, [1, 2, 11, 12, 13]);

    db::table("roles")
        .insert(values! { id: 1, name: "admin", guard_name: "web" })
        .await
        .unwrap();
    db::table("model_has_roles")
        .insert(values! { role_id: 1, model_type: "App\\Models\\User", model_id: 1 })
        .await
        .unwrap();
    new_token(&change(&app, passwords(OLD, NEW)).await);
    assert!(current_password_is(NEW).await);
}

#[laravel::test(app = create_demo)]
async fn a_guest_or_a_forged_token_gets_401_even_in_demo_mode(app: Application) {
    seed_with_old_password().await;
    let before = cells().await;

    let guest = app
        .put(TARGET)
        .header("Host", HOST)
        .json(passwords(OLD, NEW))
        .await;
    let forged = app
        .put(TARGET)
        .header("Host", HOST)
        .header("Authorization", "Bearer 1|futago-2")
        .json(passwords(OLD, NEW))
        .await;

    for response in [guest, forged] {
        assert_exact(
            &response,
            401,
            include_str!("php/put-api-me-password/req-77e55557223b9bc2.json.body"),
        );
    }
    assert_eq!(cells().await, before);
}
