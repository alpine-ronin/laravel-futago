use std::path::PathBuf;
use std::sync::Once;

use app::models::{ChirpCreated, User};
use futago_laravel::legacy_auth::{LOGIN_KEY, RECALLER_COOKIE};
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php::{self, Key, Value};
use laravel::db;
use laravel::notification;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::json;

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("php-app-chirp");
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

fn signed_in() -> (Key, Value) {
    (Key::from(LOGIN_KEY), Value::Int(1))
}

fn read_php_session(id: &str) -> Value {
    php::unserialize(&std::fs::read(php_config().sessions().join(id)).unwrap()).unwrap()
}

fn intended(id: &str) -> Option<String> {
    let session = read_php_session(id);
    let url = session.get("url")?.get("intended")?.as_str()?;
    Some(url.to_owned())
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

/// The PHP migrations' `users` and `chirps` tables, with two users: this app has no migrations,
/// so a refreshed database is empty. The test's transaction is rolled back with them.
async fn create_tables() {
    let connection = db::default_connection().unwrap();
    connection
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
    connection
        .schema()
        .create("chirps", |table| {
            table.id();
            table.foreign_id("creator_id");
            table.string("message");
            table.timestamps();
        })
        .await
        .unwrap();
    db::query!(
        "INSERT INTO users (id, name, email, email_verified_at, password, remember_token) VALUES
            (1, 'Signed In', 'one@example.com', now(), 'x', 'remember-token'),
            (2, 'Other <b>', 'two@example.com', now(), 'x', NULL)"
    )
    .insert()
    .await
    .unwrap();
}

/// Chirp 1 is user 1's, chirp 2 is user 2's, later and edited.
async fn create_chirps() {
    db::query!(
        "INSERT INTO chirps (id, creator_id, message, created_at, updated_at) VALUES
            (1, 1, 'My <i>chirp</i>', '2025-03-02 00:05:00', '2025-03-02 00:05:00'),
            (2, 2, 'Their chirp', '2025-03-12 15:30:00', '2025-03-12 15:30:01')"
    )
    .insert()
    .await
    .unwrap();
}

#[laravel::test(app = create)]
async fn chirps_are_listed_latest_first(app: Application) {
    create_tables().await;
    create_chirps().await;

    let response = app
        .get("/chirps")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await;

    response
        .assert_ok()
        .assert_see("<title>Chirper TDD</title>")
        .assert_see("<div>Signed In</div>")
        .assert_see("one@example.com")
        .assert_see_in_order(&[
            r#"<span class="text-gray-800">Other &lt;b&gt;</span>"#,
            "12 Mar 2025, 3:30 pm</small>",
            "&middot; edited",
            "Their chirp</p>",
            r#"<span class="text-gray-800">Signed In</span>"#,
            "2 Mar 2025, 12:05 am</small>",
            "My &lt;i&gt;chirp",
        ]);
    let html = response.text();
    assert_eq!(html.matches("&middot; edited").count(), 1);
    assert_eq!(php_session_id(&response), None);
}

#[laravel::test(app = create)]
async fn the_layout_shows_the_navigation(app: Application) {
    create_tables().await;

    let response = app
        .get("/chirps")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await;

    response
        .assert_ok()
        .assert_see(r#"<a href="http://localhost/dashboard">"#)
        .assert_see(r#"href="http://localhost/profile""#)
        .assert_see(r#"<form method="POST" action="http://localhost/logout">"#)
        .assert_see(
            r#"class="absolute z-50 mt-2 w-48 rounded-md shadow-lg ltr:origin-top-right rtl:origin-top-left end-0""#,
        )
        .assert_see(r#"<div class="rounded-md ring-1 ring-black ring-opacity-5 py-1 bg-white">"#);
    let html = response.text();
    assert!(html.starts_with("<!DOCTYPE html>"));
    let active: Vec<_> = html
        .split("<a ")
        .filter(|link| link.contains("border-indigo-400"))
        .collect();
    assert_eq!(active.len(), 2);
    for link in active {
        assert!(link.contains(r#"href="http://localhost/chirps""#), "{link}");
    }
}

#[laravel::test(app = create)]
async fn the_creation_form_is_shown(app: Application) {
    create_tables().await;

    app.get("/chirps")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await
        .assert_ok()
        .assert_see(r#"<form method="POST" action="http://localhost/chirps">"#)
        .assert_see(r#"<input type="hidden" name="_token""#)
        .assert_see(r#"placeholder="What&#039;s on your mind?""#)
        .assert_see("></textarea>")
        .assert_dont_see("text-red-600");
}

#[laravel::test(app = create)]
async fn only_the_creator_can_manage_a_chirp(app: Application) {
    create_tables().await;
    create_chirps().await;

    app.get("/chirps")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await
        .assert_ok()
        .assert_see(r#"href="http://localhost/chirps/1/edit""#)
        .assert_see(r#"<form method="POST" action="http://localhost/chirps/1">"#)
        .assert_see(r#"<input type="hidden" name="_method" value="delete">"#)
        .assert_dont_see("http://localhost/chirps/2");
}

#[laravel::test(app = create)]
async fn chirps_are_paginated_by_fifteen(app: Application) {
    create_tables().await;
    db::query!(
        "INSERT INTO chirps (creator_id, message, created_at, updated_at)
            SELECT 2, 'Chirp no. ' || n || '.', at, at
            FROM (SELECT n, timestamp '2025-01-01' + n * interval '1 day' AS at
                FROM generate_series(1, 16) AS n) AS days"
    )
    .insert()
    .await
    .unwrap();

    for (path, count, shown, hidden) in [
        ("/chirps", 15, "Chirp no. 16.", "Chirp no. 1."),
        ("/chirps?page=2", 1, "Chirp no. 1.", "Chirp no. 16."),
        ("/chirps?page=3", 0, "</textarea>", "Chirp no."),
        ("/chirps?page=x", 15, "Chirp no. 16.", "Chirp no. 1."),
    ] {
        let response = app
            .get(path)
            .header("X-Futago-Identity", SIGNED_USER_1)
            .await;

        response
            .assert_ok()
            .assert_see(shown)
            .assert_dont_see(hidden);
        assert_eq!(response.text().matches("Chirp no.").count(), count);
    }
}

#[laravel::test(app = create)]
async fn the_forms_hold_the_csrf_token_of_the_php_session(app: Application) {
    create_tables().await;
    create_chirps().await;
    let (id, cookie) = php_session(vec![signed_in()]);

    let response = app.get("/chirps").header("cookie", &cookie).await;

    response
        .assert_ok()
        .assert_see(&format!(r#"<meta name="csrf-token" content="{CSRF}">"#));
    // Both logout forms, the creation form and the deletion of chirp 1.
    let field = format!(r#"name="_token" value="{CSRF}""#);
    assert_eq!(response.text().matches(&field).count(), 4);
    assert_eq!(php_session_id(&response), Some(id));
}

#[laravel::test(app = create)]
async fn errors_and_old_input_flashed_by_php_are_shown_once(app: Application) {
    const ERROR: &str = "The message field must not be greater than 255 characters.";
    create_tables().await;
    let messages = Value::Array(vec![(
        Key::from("message"),
        Value::Array(vec![(Key::Int(0), Value::from(ERROR))]),
    )]);
    let bag = Value::Object(
        b"Illuminate\\Support\\MessageBag".to_vec(),
        vec![
            (Key::from("\0*\0messages"), messages),
            (Key::from("\0*\0format"), Value::from(":message")),
        ],
    );
    let errors = Value::Object(
        b"Illuminate\\Support\\ViewErrorBag".to_vec(),
        vec![(
            Key::from("\0*\0bags"),
            Value::Array(vec![(Key::from("default"), bag)]),
        )],
    );
    let old_input = Value::Array(vec![(Key::from("message"), Value::from("Too <long>"))]);
    let flashed = Value::Array(vec![
        (Key::Int(0), Value::from("_old_input")),
        (Key::Int(1), Value::from("errors")),
    ]);
    let flash = Value::Array(vec![
        (Key::from("old"), flashed),
        (Key::from("new"), Value::Array(Vec::new())),
    ]);
    let (_, cookie) = php_session(vec![
        signed_in(),
        (Key::from("_old_input"), old_input),
        (Key::from("errors"), errors),
        (Key::from("_flash"), flash),
    ]);

    app.get("/chirps")
        .header("cookie", &cookie)
        .await
        .assert_ok()
        .assert_see(">Too &lt;long&gt;</textarea>")
        .assert_see(r#"<ul class="text-sm text-red-600 space-y-1 mt-2">"#)
        .assert_see(&format!("<li>{ERROR}</li>"));
    app.get("/chirps")
        .header("cookie", &cookie)
        .await
        .assert_ok()
        .assert_see("></textarea>")
        .assert_dont_see(ERROR);
}

#[laravel::test(app = create)]
async fn a_remembered_user_is_signed_into_a_php_session(app: Application) {
    create_tables().await;
    let recaller = php_config().encrypt_cookie(RECALLER_COOKIE, "1|remember-token|x");

    let response = app
        .get("/chirps")
        .header("cookie", format!("{RECALLER_COOKIE}={recaller}"))
        .await;

    response.assert_ok();
    let session = read_php_session(&php_session_id(&response).unwrap());
    assert_eq!(session.get(LOGIN_KEY), Some(&Value::Int(1)));
    let token = session.get("_token").and_then(Value::as_str).unwrap();
    response.assert_see(&format!(r#"name="_token" value="{token}""#));
}

#[laravel::test(app = create)]
async fn a_guest_is_sent_to_the_login_screen_and_back(app: Application) {
    let (id, cookie) = php_session(Vec::new());

    let response = app.get("/chirps?page=2").header("cookie", &cookie).await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    assert_eq!(
        intended(&id).as_deref(),
        Some("http://localhost/chirps?page=2")
    );

    let response = app.get("/chirps").await;
    response
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    assert_eq!(php_session_id(&response), None);
}

#[laravel::test(app = create)]
async fn an_unsigned_or_forged_identity_is_treated_as_a_guest(app: Application) {
    create_tables().await;
    for identity in ["1".to_owned(), SIGNED_USER_1.replacen(".23c6", ".23c7", 1)] {
        app.get("/chirps")
            .header("X-Futago-Identity", identity)
            .await
            .assert_status(302)
            .assert_header("location", "http://localhost/login");
    }
}

#[laravel::test(app = create)]
async fn an_unverified_user_is_sent_to_the_verification_notice(app: Application) {
    create_tables().await;
    db::query!("UPDATE users SET email_verified_at = NULL WHERE id = 1")
        .update()
        .await
        .unwrap();
    let (id, cookie) = php_session(vec![signed_in()]);

    app.get("/chirps")
        .header("cookie", &cookie)
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/verify-email");
    assert_eq!(intended(&id).as_deref(), Some("http://localhost/chirps"));

    app.get("/chirps")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .header("accept", "application/json")
        .await
        .assert_status(403)
        .assert_exact_json(json!({ "message": "Your email address is not verified." }));
}

#[laravel::test(app = create)]
async fn a_json_guest_gets_a_401(app: Application) {
    app.get("/chirps")
        .header("accept", "application/json")
        .await
        .assert_status(401)
        .assert_exact_json(json!({ "message": "Unauthenticated." }));
}

#[laravel::test(app = create)]
async fn the_creator_gets_the_edit_form(app: Application) {
    create_tables().await;
    create_chirps().await;

    let response = app
        .get("/chirps/1/edit")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await;

    response
        .assert_ok()
        .assert_see("<div>Signed In</div>")
        .assert_see_in_order(&[
            r#"<form method="POST" action="http://localhost/chirps/1">"#,
            r#"<input type="hidden" name="_token""#,
            r#"<input type="hidden" name="_method" value="patch">"#,
            r#"name="message""#,
            ">My &lt;i&gt;chirp",
            "</textarea>",
            "Save",
            r#"<a href="http://localhost/chirps">Cancel</a>"#,
        ])
        .assert_dont_see("text-red-600")
        // No navigation link is the current page's.
        .assert_dont_see("border-indigo-400 text");
    assert_eq!(php_session_id(&response), None);
}

#[laravel::test(app = create)]
async fn the_edit_form_shows_the_php_sessions_token_and_old_input(app: Application) {
    create_tables().await;
    create_chirps().await;
    let flashed = |message: Value| {
        let old_input = Value::Array(vec![(Key::from("message"), message)]);
        let keys = Value::Array(vec![(Key::Int(0), Value::from("_old_input"))]);
        let flash = Value::Array(vec![
            (Key::from("old"), keys),
            (Key::from("new"), Value::Array(Vec::new())),
        ]);
        vec![
            signed_in(),
            (Key::from("_old_input"), old_input),
            (Key::from("_flash"), flash),
        ]
    };

    for (message, shown) in [
        (Value::from("Too <long>"), ">Too &lt;long&gt;</textarea>"),
        (Value::Null, "></textarea>"),
    ] {
        let (id, cookie) = php_session(flashed(message));

        let response = app.get("/chirps/1/edit").header("cookie", &cookie).await;
        response.assert_ok().assert_see(shown);
        // Both logout forms and the edit form.
        let field = format!(r#"name="_token" value="{CSRF}""#);
        assert_eq!(response.text().matches(&field).count(), 3);
        assert_eq!(php_session_id(&response), Some(id));

        app.get("/chirps/1/edit")
            .header("cookie", &cookie)
            .await
            .assert_ok()
            .assert_see(">My &lt;i&gt;chirp");
    }
}

#[laravel::test(app = create)]
async fn only_the_creator_gets_the_edit_form(app: Application) {
    create_tables().await;
    create_chirps().await;

    app.get("/chirps/2/edit")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await
        .assert_status(403)
        .assert_see("<title>Forbidden</title>")
        .assert_see("This action is unauthorized.")
        .assert_dont_see("Their chirp");
    app.get("/chirps/2/edit")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .header("accept", "application/json")
        .await
        .assert_status(403)
        .assert_exact_json(json!({ "message": "This action is unauthorized." }));
}

#[laravel::test(app = create)]
async fn editing_a_missing_chirp_is_a_404(app: Application) {
    create_tables().await;

    // PHP answers `abc` with PostgreSQL's error, a 500.
    for path in ["/chirps/99/edit", "/chirps/abc/edit"] {
        app.get(path)
            .header("X-Futago-Identity", SIGNED_USER_1)
            .await
            .assert_status(404)
            .assert_see("<title>Not Found</title>");
    }
}

#[laravel::test(app = create)]
async fn a_guest_is_sent_to_the_login_screen_before_the_chirp_is_looked_up(app: Application) {
    create_tables().await;
    let (id, cookie) = php_session(Vec::new());

    app.get("/chirps/99/edit")
        .header("cookie", &cookie)
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    assert_eq!(
        intended(&id).as_deref(),
        Some("http://localhost/chirps/99/edit")
    );

    app.get("/chirps/99/edit")
        .header(
            "X-Futago-Identity",
            SIGNED_USER_1.replacen(".23c6", ".23c7", 1),
        )
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    app.get("/chirps/99/edit")
        .header("accept", "application/json")
        .await
        .assert_status(401)
        .assert_exact_json(json!({ "message": "Unauthenticated." }));
}

#[laravel::test(app = create)]
async fn an_unverified_user_cannot_edit_a_chirp(app: Application) {
    create_tables().await;
    create_chirps().await;
    db::query!("UPDATE users SET email_verified_at = NULL WHERE id = 1")
        .update()
        .await
        .unwrap();

    // `verified` answers before the policy, and after the chirp's lookup.
    for (path, status) in [
        ("/chirps/1/edit", 302),
        ("/chirps/2/edit", 302),
        ("/chirps/99/edit", 404),
    ] {
        let response = app
            .get(path)
            .header("X-Futago-Identity", SIGNED_USER_1)
            .await;
        response.assert_status(status);
        if status == 302 {
            response.assert_header("location", "http://localhost/verify-email");
        }
    }
}

/// The creator and message of every chirp, and whether its dates are set and equal.
async fn stored_chirps() -> Vec<(i64, String, bool)> {
    db::query!(
        "SELECT creator_id, message, COALESCE(created_at = updated_at, false) AS dated
            FROM chirps ORDER BY id"
    )
    .select()
    .await
    .unwrap()
    .iter()
    .map(|row| {
        (
            row.try_get("creator_id").unwrap(),
            row.try_get("message").unwrap(),
            row.try_get("dated").unwrap(),
        )
    })
    .collect()
}

/// `$errors->get('message')` in the PHP session.
fn message_errors(session: &Value) -> Vec<String> {
    let property = |object: &Value, name: &str| match object {
        Value::Object(_, properties) => php::lookup(properties, name).cloned(),
        _ => None,
    };
    let Some(errors) = session.get("errors") else {
        return Vec::new();
    };
    let bags = property(errors, "\0*\0bags").unwrap();
    let messages = property(bags.get("default").unwrap(), "\0*\0messages").unwrap();
    messages
        .get("message")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|(_, message)| message.as_str().unwrap().to_owned())
        .collect()
}

#[laravel::test(app = create)]
async fn a_chirp_is_stored_and_the_other_users_are_notified(app: Application) {
    create_tables().await;
    let (id, cookie) = php_session(vec![signed_in()]);
    let notifications = notification::fake();
    let message = format!("Hello <b>\n{}", "x".repeat(60));

    let response = app
        .post("/chirps")
        .header("cookie", &cookie)
        .form([
            ("_token", CSRF),
            ("message", &format!("  {message} ")),
            ("creator_id", "2"),
        ])
        .await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost/chirps");
    assert_eq!(php_session_id(&response), Some(id));
    assert_eq!(stored_chirps().await, [(1, message, true)]);

    let creator = User::find_or_fail(1).await.unwrap();
    let other = User::find_or_fail(2).await.unwrap();
    notifications.assert_not_sent_to::<ChirpCreated>(&creator);
    notifications.assert_sent_to_where::<ChirpCreated>(&other, |sent| {
        // The first 50 characters, on one line.
        let excerpt = "x".repeat(40);
        let mail = sent.mail().unwrap();
        let html = mail.html().unwrap();
        let text = mail.text().unwrap();
        !sent.queued()
            && mail.subject() == "New Chirp from Signed In"
            && html.contains("<h1>New Chirp from Signed In</h1>")
            && html.contains(&format!("<p>Hello &lt;b&gt; {excerpt}...</p>"))
            && html.contains(">Go to Chirper</a>")
            && text.contains(&format!("Hello <b> {excerpt}...\n"))
            && text.contains("Go to Chirper: http://localhost\n")
            && text.ends_with("Regards,\nChirper TDD\n")
    });
}

#[laravel::test(app = create)]
async fn the_signed_identity_stores_a_chirp_without_a_php_session(app: Application) {
    create_tables().await;
    let _notifications = notification::fake();

    let response = app
        .post("/chirps")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .form([("message", "From the proxy")])
        .await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost/chirps");
    assert_eq!(php_session_id(&response), None);
    assert_eq!(
        stored_chirps().await,
        [(1, "From the proxy".to_owned(), true)]
    );
}

#[laravel::test(app = create)]
async fn an_invalid_message_is_flashed_to_the_php_session(app: Application) {
    create_tables().await;
    let notifications = notification::fake();
    let long = "é".repeat(256);
    for (message, error) in [
        (None, "The message field is required."),
        (Some("  "), "The message field is required."),
        (
            Some(long.as_str()),
            "The message field must not be greater than 255 characters.",
        ),
    ] {
        let (id, cookie) = php_session(vec![signed_in()]);
        let mut form = vec![("_token", CSRF)];
        form.extend(message.map(|message| ("message", message)));

        app.post("/chirps")
            .header("cookie", &cookie)
            .header("referer", "http://localhost/chirps?page=2")
            .form(form)
            .await
            .assert_status(302)
            .assert_header("location", "http://localhost/chirps?page=2");

        let session = read_php_session(&id);
        assert_eq!(message_errors(&session), [error]);
        let old = session.get("_old_input").and_then(|old| old.get("message"));
        assert_eq!(
            old.and_then(Value::as_str),
            message.filter(|message| !message.trim().is_empty())
        );
    }
    assert_eq!(stored_chirps().await, []);
    notifications.assert_nothing_sent();
}

#[laravel::test(app = create)]
async fn a_message_of_255_characters_is_stored(app: Application) {
    create_tables().await;
    let _notifications = notification::fake();
    let (_, cookie) = php_session(vec![signed_in()]);
    let message = "é".repeat(255);

    app.post("/chirps")
        .header("cookie", &cookie)
        .form([("_token", CSRF), ("message", &message)])
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/chirps");

    assert_eq!(stored_chirps().await, [(1, message, true)]);
}

#[laravel::test(app = create)]
async fn a_json_client_gets_the_message_errors_as_a_422(app: Application) {
    create_tables().await;
    let (_, cookie) = php_session(vec![signed_in()]);

    app.post("/chirps")
        .header("cookie", &cookie)
        .header("x-csrf-token", CSRF)
        .json(json!({ "message": 5 }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The message field must be a string.",
            "errors": { "message": ["The message field must be a string."] },
        }));
}

#[laravel::test(app = create)]
async fn a_chirp_with_a_wrong_csrf_token_is_rejected(app: Application) {
    create_tables().await;
    let (_, cookie) = php_session(vec![signed_in()]);

    app.post("/chirps")
        .header("cookie", &cookie)
        .form([("_token", "wrong"), ("message", "Hello")])
        .await
        .assert_status(419);
    app.post("/chirps")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .header("sec-fetch-site", "cross-site")
        .form([("message", "Hello")])
        .await
        .assert_status(419);

    assert_eq!(stored_chirps().await, []);
}

#[laravel::test(app = create)]
async fn a_guest_cannot_store_a_chirp(app: Application) {
    create_tables().await;
    let (id, cookie) = php_session(Vec::new());

    app.post("/chirps")
        .header("cookie", &cookie)
        .header("referer", "http://localhost/chirps?page=2")
        .form([("_token", CSRF), ("message", "Hello")])
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    assert_eq!(
        intended(&id).as_deref(),
        Some("http://localhost/chirps?page=2")
    );

    let forged = app
        .post("/chirps")
        .header(
            "X-Futago-Identity",
            SIGNED_USER_1.replacen(".23c6", ".23c7", 1),
        )
        .form([("message", "Hello")])
        .await;
    forged
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    assert_eq!(php_session_id(&forged), None);

    app.post("/chirps")
        .json(json!({ "message": "Hello" }))
        .await
        .assert_status(401)
        .assert_exact_json(json!({ "message": "Unauthenticated." }));
    assert_eq!(stored_chirps().await, []);
}

#[laravel::test(app = create)]
async fn an_unverified_user_cannot_store_a_chirp(app: Application) {
    create_tables().await;
    db::query!("UPDATE users SET email_verified_at = NULL WHERE id = 1")
        .update()
        .await
        .unwrap();
    let (id, cookie) = php_session(vec![signed_in()]);

    app.post("/chirps")
        .header("cookie", &cookie)
        .header("referer", "http://localhost/chirps")
        .form([("_token", CSRF), ("message", "Hello")])
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/verify-email");
    assert_eq!(intended(&id).as_deref(), Some("http://localhost/chirps"));

    app.post("/chirps")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .json(json!({ "message": "Hello" }))
        .await
        .assert_status(403)
        .assert_exact_json(json!({ "message": "Your email address is not verified." }));
    assert_eq!(stored_chirps().await, []);
}

/// Asserts that the chirps are still those of `create_chirps`.
async fn assert_chirps_unchanged() {
    assert_eq!(
        stored_chirps().await,
        [
            (1, "My <i>chirp</i>".to_owned(), true),
            (2, "Their chirp".to_owned(), false),
        ]
    );
}

#[laravel::test(app = create)]
async fn the_edit_form_updates_the_chirp(app: Application) {
    create_tables().await;
    create_chirps().await;
    let notifications = notification::fake();
    let (id, cookie) = php_session(vec![signed_in()]);

    let response = app
        .post("/chirps/1")
        .header("cookie", &cookie)
        .form([
            ("_token", CSRF),
            ("_method", "patch"),
            ("message", "  New <b>message</b> "),
            ("creator_id", "2"),
        ])
        .await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost/chirps");
    assert_eq!(php_session_id(&response), Some(id));
    // Its `updated_at` moved, so the list shows it as edited.
    assert_eq!(
        stored_chirps().await,
        [
            (1, "New <b>message</b>".to_owned(), false),
            (2, "Their chirp".to_owned(), false),
        ]
    );
    notifications.assert_nothing_sent();
}

#[laravel::test(app = create)]
async fn the_signed_identity_updates_a_chirp_by_put_or_patch(app: Application) {
    create_tables().await;
    create_chirps().await;

    for (request, message) in [
        (app.put("/chirps/1"), "By put"),
        (app.patch("/chirps/1"), "By patch"),
    ] {
        let response = request
            .header("X-Futago-Identity", SIGNED_USER_1)
            .form([("message", message)])
            .await;

        response
            .assert_status(302)
            .assert_header("location", "http://localhost/chirps");
        assert_eq!(php_session_id(&response), None);
        assert_eq!(stored_chirps().await[0], (1, message.to_owned(), false));
    }
}

#[laravel::test(app = create)]
async fn an_unchanged_message_does_not_mark_the_chirp_as_edited(app: Application) {
    create_tables().await;
    create_chirps().await;

    app.put("/chirps/1")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .form([("message", "My <i>chirp</i>")])
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/chirps");

    assert_chirps_unchanged().await;
}

#[laravel::test(app = create)]
async fn an_invalid_update_goes_back_to_the_edit_form(app: Application) {
    create_tables().await;
    create_chirps().await;
    let long = "é".repeat(256);
    for (message, error) in [
        ("  ", "The message field is required."),
        (
            long.as_str(),
            "The message field must not be greater than 255 characters.",
        ),
    ] {
        let (id, cookie) = php_session(vec![signed_in()]);

        app.post("/chirps/1")
            .header("cookie", &cookie)
            .header("referer", "http://localhost/chirps/1/edit")
            .form([("_token", CSRF), ("_method", "patch"), ("message", message)])
            .await
            .assert_status(302)
            .assert_header("location", "http://localhost/chirps/1/edit");

        let session = read_php_session(&id);
        assert_eq!(message_errors(&session), [error]);
        let old = session.get("_old_input").unwrap();
        assert_eq!(old.get("_method").and_then(Value::as_str), Some("patch"));

        app.get("/chirps/1/edit")
            .header("cookie", &cookie)
            .await
            .assert_ok()
            .assert_see(&format!("<li>{error}</li>"));
    }

    app.put("/chirps/1")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .json(json!({ "message": 5 }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The message field must be a string.",
            "errors": { "message": ["The message field must be a string."] },
        }));
    assert_chirps_unchanged().await;
}

#[laravel::test(app = create)]
async fn only_the_creator_updates_a_chirp(app: Application) {
    create_tables().await;
    create_chirps().await;

    // The policy answers before the validation, and after the chirp's lookup.
    for (path, message, status) in [
        ("/chirps/2", "Mine now", 403),
        ("/chirps/2", "", 403),
        ("/chirps/99", "Nobody's", 404),
    ] {
        app.put(path)
            .header("X-Futago-Identity", SIGNED_USER_1)
            .form([("message", message)])
            .await
            .assert_status(status);
    }
    app.patch("/chirps/2")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .json(json!({ "message": "Mine now" }))
        .await
        .assert_status(403)
        .assert_exact_json(json!({ "message": "This action is unauthorized." }));
    assert_chirps_unchanged().await;
}

#[laravel::test(app = create)]
async fn an_update_with_a_wrong_csrf_token_is_rejected(app: Application) {
    create_tables().await;
    create_chirps().await;
    let (_, cookie) = php_session(vec![signed_in()]);

    app.put("/chirps/1")
        .header("cookie", &cookie)
        .form([("_token", "wrong"), ("message", "Hello")])
        .await
        .assert_status(419);
    app.put("/chirps/1")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .header("sec-fetch-site", "cross-site")
        .form([("message", "Hello")])
        .await
        .assert_status(419);
    assert_chirps_unchanged().await;
}

#[laravel::test(app = create)]
async fn a_guest_cannot_update_a_chirp(app: Application) {
    create_tables().await;
    create_chirps().await;
    let (id, cookie) = php_session(Vec::new());

    // `auth` answers before the chirp's lookup.
    for path in ["/chirps/1", "/chirps/99"] {
        app.put(path)
            .header("cookie", &cookie)
            .header("referer", "http://localhost/chirps/1/edit")
            .form([("_token", CSRF), ("message", "Hello")])
            .await
            .assert_status(302)
            .assert_header("location", "http://localhost/login");
    }
    assert_eq!(
        intended(&id).as_deref(),
        Some("http://localhost/chirps/1/edit")
    );

    let forged = app
        .put("/chirps/1")
        .header(
            "X-Futago-Identity",
            SIGNED_USER_1.replacen(".23c6", ".23c7", 1),
        )
        .form([("message", "Hello")])
        .await;
    forged
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    assert_eq!(php_session_id(&forged), None);

    app.put("/chirps/1")
        .json(json!({ "message": "Hello" }))
        .await
        .assert_status(401)
        .assert_exact_json(json!({ "message": "Unauthenticated." }));
    assert_chirps_unchanged().await;
}

#[laravel::test(app = create)]
async fn an_unverified_user_cannot_update_a_chirp(app: Application) {
    create_tables().await;
    create_chirps().await;
    db::query!("UPDATE users SET email_verified_at = NULL WHERE id = 1")
        .update()
        .await
        .unwrap();
    let (id, cookie) = php_session(vec![signed_in()]);

    // `verified` answers before the policy, and after the chirp's lookup.
    for (path, status) in [("/chirps/1", 302), ("/chirps/2", 302), ("/chirps/99", 404)] {
        let response = app
            .put(path)
            .header("cookie", &cookie)
            .header("referer", "http://localhost/chirps/1/edit")
            .form([("_token", CSRF), ("message", "Hello")])
            .await;
        response.assert_status(status);
        if status == 302 {
            response.assert_header("location", "http://localhost/verify-email");
        }
    }
    assert_eq!(
        intended(&id).as_deref(),
        Some("http://localhost/chirps/1/edit")
    );

    app.put("/chirps/1")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .json(json!({ "message": "Hello" }))
        .await
        .assert_status(403)
        .assert_exact_json(json!({ "message": "Your email address is not verified." }));
    assert_chirps_unchanged().await;
}

#[laravel::test(app = create)]
async fn the_lists_delete_form_deletes_the_chirp(app: Application) {
    create_tables().await;
    create_chirps().await;
    let (id, cookie) = php_session(vec![signed_in()]);

    let response = app
        .post("/chirps/1")
        .header("cookie", &cookie)
        .header("referer", "http://localhost/chirps?page=2")
        .form([("_token", CSRF), ("_method", "delete")])
        .await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost/chirps");
    assert_eq!(php_session_id(&response), Some(id));
    assert_eq!(
        stored_chirps().await,
        [(2, "Their chirp".to_owned(), false)]
    );
}

#[laravel::test(app = create)]
async fn the_signed_identity_deletes_a_chirp_without_a_php_session(app: Application) {
    create_tables().await;
    create_chirps().await;

    let response = app
        .delete("/chirps/1")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost/chirps");
    assert_eq!(php_session_id(&response), None);
    assert_eq!(
        stored_chirps().await,
        [(2, "Their chirp".to_owned(), false)]
    );

    app.delete("/chirps/1")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await
        .assert_status(404);
}

#[laravel::test(app = create)]
async fn only_the_creator_deletes_a_chirp(app: Application) {
    create_tables().await;
    create_chirps().await;

    for (path, status) in [("/chirps/2", 403), ("/chirps/99", 404)] {
        app.delete(path)
            .header("X-Futago-Identity", SIGNED_USER_1)
            .await
            .assert_status(status);
    }
    app.delete("/chirps/2")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .header("accept", "application/json")
        .await
        .assert_status(403)
        .assert_exact_json(json!({ "message": "This action is unauthorized." }));
    assert_chirps_unchanged().await;
}

#[laravel::test(app = create)]
async fn a_deletion_with_a_wrong_csrf_token_is_rejected(app: Application) {
    create_tables().await;
    create_chirps().await;
    let (_, cookie) = php_session(vec![signed_in()]);

    app.delete("/chirps/1")
        .header("cookie", &cookie)
        .form([("_token", "wrong")])
        .await
        .assert_status(419);
    app.delete("/chirps/1")
        .header("cookie", &cookie)
        .await
        .assert_status(419);
    app.delete("/chirps/1")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .header("sec-fetch-site", "cross-site")
        .await
        .assert_status(419);
    assert_chirps_unchanged().await;
}

#[laravel::test(app = create)]
async fn a_guest_cannot_delete_a_chirp(app: Application) {
    create_tables().await;
    create_chirps().await;
    let (id, cookie) = php_session(Vec::new());

    // `auth` answers before the chirp's lookup.
    for path in ["/chirps/1", "/chirps/99"] {
        app.delete(path)
            .header("cookie", &cookie)
            .header("referer", "http://localhost/chirps?page=2")
            .form([("_token", CSRF)])
            .await
            .assert_status(302)
            .assert_header("location", "http://localhost/login");
    }
    assert_eq!(
        intended(&id).as_deref(),
        Some("http://localhost/chirps?page=2")
    );

    let forged = app
        .delete("/chirps/1")
        .header(
            "X-Futago-Identity",
            SIGNED_USER_1.replacen(".23c6", ".23c7", 1),
        )
        .await;
    forged
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    assert_eq!(php_session_id(&forged), None);

    app.delete("/chirps/1")
        .header("accept", "application/json")
        .await
        .assert_status(401)
        .assert_exact_json(json!({ "message": "Unauthenticated." }));
    assert_chirps_unchanged().await;
}

#[laravel::test(app = create)]
async fn an_unverified_user_cannot_delete_a_chirp(app: Application) {
    create_tables().await;
    create_chirps().await;
    db::query!("UPDATE users SET email_verified_at = NULL WHERE id = 1")
        .update()
        .await
        .unwrap();
    let (id, cookie) = php_session(vec![signed_in()]);

    // `verified` answers before the policy, and after the chirp's lookup.
    for (path, status) in [("/chirps/1", 302), ("/chirps/2", 302), ("/chirps/99", 404)] {
        let response = app
            .delete(path)
            .header("cookie", &cookie)
            .header("referer", "http://localhost/chirps")
            .form([("_token", CSRF)])
            .await;
        response.assert_status(status);
        if status == 302 {
            response.assert_header("location", "http://localhost/verify-email");
        }
    }
    assert_eq!(intended(&id).as_deref(), Some("http://localhost/chirps"));

    app.delete("/chirps/1")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .header("accept", "application/json")
        .await
        .assert_status(403)
        .assert_exact_json(json!({ "message": "Your email address is not verified." }));
    assert_chirps_unchanged().await;
}
