use std::path::PathBuf;
use std::sync::Once;

use futago_laravel::legacy_auth::{LOGIN_KEY, RECALLER_COOKIE};
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php::{self, Key, Value};
use laravel::db;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("php-app-home");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("storage/framework/sessions")).unwrap();
        std::fs::write(
            root.join(".env"),
            "APP_NAME=\"Chirper TDD\"\nAPP_KEY=base64:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=\n",
        )
        .unwrap();
        // SAFETY: every test creates its app through this `Once` first, and only Rust code, which
        // locks the environment, reads it here.
        unsafe {
            std::env::set_var("FUTAGO_LEGACY_ENV", root.join(".env"));
            std::env::set_var("FUTAGO_LEGACY_STORAGE", root.join("storage"));
        }
    });
}

/// `printf 'v1.1.1700000000' | openssl dgst -sha256 -hmac secret`, accepted with a long max age.
const SIGNED_USER_1: &str =
    "v1.1.1700000000.23c666bffe3fc56aa87e33775011c98f64a7c8d838292c02ad9d3c8c39852bd9";
const CSRF: &str = "csrf-token-of-the-php-session";
const DASHBOARD_LINK: &str = r#"href="http://localhost/dashboard""#;
const LOGIN_LINK: &str = r#"href="http://localhost/login""#;
const REGISTER_LINK: &str = r#"href="http://localhost/register""#;

/// Gives each test its own database, whose changes are rolled back.
fn create() -> Application {
    use_test_php_storage();
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_NAME", "Chirper TDD"),
            ("CACHE_STORE", "memory"),
            ("SESSION_DRIVER", "memory"),
            ("FUTAGO_IDENTITY_SECRET", "secret"),
            ("FUTAGO_IDENTITY_MAX_AGE", "4000000000"),
        ])
        .refresh_database()
        .create()
}

fn php_config() -> &'static LegacyConfig {
    legacy_session::config().expect("the test PHP app's .env")
}

/// A PHP session with these extra values: its id and the `Cookie` header naming it.
fn php_session(values: Vec<(Key, Value)>) -> (String, String) {
    let config = php_config();
    let id = laravel::str::random(40);
    let mut data = vec![(Key::from("_token"), Value::from(CSRF))];
    data.extend(values);
    std::fs::write(
        config.sessions().join(&id),
        php::serialize(&Value::Array(data)),
    )
    .unwrap();
    let cookie = format!(
        "{}={}",
        config.session_cookie,
        config.encrypt_cookie(&config.session_cookie, &id)
    );
    (id, cookie)
}

fn read_php_session(id: &str) -> Value {
    php::unserialize(&std::fs::read(php_config().sessions().join(id)).unwrap()).unwrap()
}

/// The id of the PHP session the response leaves the browser on.
fn php_session_id(response: &TestResponse) -> Option<String> {
    let name = &php_config().session_cookie;
    response
        .headers()
        .get_all("set-cookie")
        .iter()
        .find_map(|line| {
            let (cookie, _) = line.to_str().ok()?.split_once(';')?;
            let payload = cookie.strip_prefix(name.as_str())?.strip_prefix('=')?;
            let payload = payload
                .replace("%2B", "+")
                .replace("%2F", "/")
                .replace("%3D", "=");
            php_config().decrypt_cookie(name, &payload)
        })
}

/// The PHP migration's `users` table with user 1: this app has no migrations, so a refreshed
/// database is empty. The test's transaction is rolled back with it.
async fn create_users() {
    db::default_connection()
        .unwrap()
        .schema()
        .create("users", |table| {
            table.id();
            table.string("name");
            table.string("email").unique();
            table.timestamp("email_verified_at").nullable();
            table.string("password");
            table.string("remember_token").nullable();
            table.timestamp("created_at").use_current();
        })
        .await
        .unwrap();
    db::query!(
        "INSERT INTO users (id, name, email, email_verified_at, password, remember_token) VALUES
            (1, 'Unverified', 'one@example.com', NULL, 'x', 'remember-token')"
    )
    .insert()
    .await
    .unwrap();
}

fn assert_guest_links(response: &TestResponse) {
    response
        .assert_ok()
        .assert_see_in_order(&[
            "<nav",
            LOGIN_LINK,
            "Log in",
            REGISTER_LINK,
            "Register",
            "</nav>",
        ])
        .assert_dont_see(DASHBOARD_LINK);
}

fn assert_signed_in_links(response: &TestResponse) {
    response
        .assert_ok()
        .assert_see_in_order(&["<nav", DASHBOARD_LINK, "Dashboard", "</nav>"])
        .assert_dont_see(LOGIN_LINK)
        .assert_dont_see(REGISTER_LINK);
}

#[laravel::test(app = create)]
async fn a_guest_sees_the_welcome_page_with_the_login_and_register_links(app: Application) {
    let response = app.get("/").await;

    assert_guest_links(&response);
    response
        .assert_see("<title>Laravel</title>")
        .assert_see_in_order(&[
            "Let's get started",
            r#"href="https://laravel.com/docs""#,
            "Documentation",
            r#"href="https://laracasts.com""#,
            "Laracasts",
            r#"href="https://cloud.laravel.com""#,
            "Deploy now",
        ]);
    // The logo, then the light and dark artwork, with their shapes.
    let html = response.text();
    assert_eq!(html.matches(r#"viewBox="0 0 440 376""#).count(), 2);
    assert_eq!(html.matches(r##"stroke="#1B1B18""##).count(), 43);
    assert_eq!(html.matches(r##"stroke="#FF750F""##).count(), 43);
    assert_eq!(php_session_id(&response), None);
}

#[laravel::test(app = create)]
async fn the_signed_identity_sees_the_dashboard_link(app: Application) {
    create_users().await;

    let response = app
        .get("/")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await;

    assert_signed_in_links(&response);
    assert_eq!(php_session_id(&response), None);
}

#[laravel::test(app = create)]
async fn an_unsigned_or_forged_identity_is_treated_as_a_guest(app: Application) {
    create_users().await;
    for identity in ["1".to_owned(), SIGNED_USER_1.replacen(".23c6", ".23c7", 1)] {
        let response = app.get("/").header("X-Futago-Identity", identity).await;
        assert_guest_links(&response);
    }
}

#[laravel::test(app = create)]
async fn the_user_of_the_php_session_sees_the_dashboard_link(app: Application) {
    create_users().await;
    let (id, cookie) = php_session(vec![(Key::from(LOGIN_KEY), Value::Int(1))]);

    let response = app.get("/").header("cookie", &cookie).await;

    assert_signed_in_links(&response);
    assert_eq!(php_session_id(&response).as_ref(), Some(&id));
    let session = read_php_session(&id);
    assert_eq!(session.get("_token").and_then(Value::as_str), Some(CSRF));
    assert_eq!(session.get(LOGIN_KEY), Some(&Value::Int(1)));
}

#[laravel::test(app = create)]
async fn a_guest_keeps_their_php_session(app: Application) {
    let (id, cookie) = php_session(Vec::new());

    let response = app.get("/").header("cookie", &cookie).await;

    assert_guest_links(&response);
    assert_eq!(php_session_id(&response).as_ref(), Some(&id));
}

#[laravel::test(app = create)]
async fn a_session_of_a_deleted_user_is_a_guest(app: Application) {
    create_users().await;
    let (_, cookie) = php_session(vec![(Key::from(LOGIN_KEY), Value::Int(99))]);

    assert_guest_links(&app.get("/").header("cookie", &cookie).await);
}

#[laravel::test(app = create)]
async fn a_remembered_user_is_signed_into_a_php_session(app: Application) {
    create_users().await;
    let recaller = php_config().encrypt_cookie(RECALLER_COOKIE, "1|remember-token|x");

    let response = app
        .get("/")
        .header("cookie", format!("{RECALLER_COOKIE}={recaller}"))
        .await;

    assert_signed_in_links(&response);
    let session = read_php_session(&php_session_id(&response).unwrap());
    assert_eq!(session.get(LOGIN_KEY), Some(&Value::Int(1)));
}

/// The whole page against PHP's answer to the same request, stored by `futago port`.
#[laravel::test(app = create)]
async fn the_signed_identity_gets_the_php_page_byte_for_byte(app: Application) {
    create_users().await;

    let response = app
        .get("/")
        .header("host", "127.0.0.1:8012")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await;

    response.assert_status(200);
    futago_laravel::php_page::assert_same(
        &response.text(),
        include_str!("php/get/req-0fc4dba7dbb3629b.html"),
    );
}
