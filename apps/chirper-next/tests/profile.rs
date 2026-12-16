use std::path::PathBuf;
use std::sync::Once;

use futago_laravel::legacy_auth::{LOGIN_KEY, RECALLER_COOKIE};
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php::{self, Key, Value};
use laravel::db;
use laravel::hash;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::json;

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("php-app-profile");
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
const ERROR_LIST: &str = r#"<ul class="text-sm text-red-600 space-y-1 mt-2">"#;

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

/// The cookie of user 1's PHP session, with these values flashed by the previous request.
fn php_session_flashing(values: Vec<(&str, Value)>) -> String {
    let keys = (0..).zip(&values);
    let keys = keys.map(|(index, (key, _))| (Key::Int(index), Value::from(*key)));
    let flash = Value::Array(vec![
        (Key::from("old"), Value::Array(keys.collect())),
        (Key::from("new"), Value::Array(Vec::new())),
    ]);
    let mut data = vec![signed_in(), (Key::from("_flash"), flash)];
    data.extend(
        values
            .into_iter()
            .map(|(key, value)| (Key::from(key), value)),
    );
    php_session(data).1
}

/// A `ViewErrorBag` with one message for each `(bag, field, message)`, each in its own bag.
fn view_error_bag(errors: &[(&str, &str, &str)]) -> Value {
    let bags = errors.iter().map(|&(name, field, message)| {
        let messages = Value::Array(vec![(Key::Int(0), Value::from(message))]);
        let bag = Value::Object(
            b"Illuminate\\Support\\MessageBag".to_vec(),
            vec![
                (
                    Key::from("\0*\0messages"),
                    Value::Array(vec![(Key::from(field), messages)]),
                ),
                (Key::from("\0*\0format"), Value::from(":message")),
            ],
        );
        (Key::from(name), bag)
    });
    Value::Object(
        b"Illuminate\\Support\\ViewErrorBag".to_vec(),
        vec![(Key::from("\0*\0bags"), Value::Array(bags.collect()))],
    )
}

fn signed_in() -> (Key, Value) {
    (Key::from(LOGIN_KEY), Value::Int(1))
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

/// The PHP migration's `users` table, with two users: this app has no migrations, so a refreshed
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
            (1, 'Signed \"In\" <b>', 'one@example.com', now(), 'x', 'remember-token'),
            (2, 'Other', 'two@example.com', now(), 'x', NULL)"
    )
    .insert()
    .await
    .unwrap();
}

async fn unverify_user_1() {
    db::query!("UPDATE users SET email_verified_at = NULL WHERE id = 1")
        .update()
        .await
        .unwrap();
}

/// The opening tag of the `<input>` with this id.
fn input<'a>(html: &'a str, id: &str) -> &'a str {
    html.split("<input ")
        .skip(1)
        .filter_map(|rest| rest.split('>').next())
        .find(|tag| tag.contains(&format!(r#"id="{id}""#)))
        .unwrap_or_else(|| panic!("no input {id}"))
}

#[laravel::test(app = create)]
async fn profile_page_is_displayed(app: Application) {
    create_users().await;

    let response = app
        .get("/profile")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await;

    response
        .assert_ok()
        .assert_see("<title>Chirper TDD</title>")
        .assert_see_in_order(&[
            "<!-- Page Heading -->",
            r#"<header class="bg-white shadow">"#,
            r#"<h2 class="font-semibold text-xl text-gray-800 leading-tight">"#,
            "Profile",
            "</header>",
            "<main>",
            "Profile Information",
            "Update your account&#039;s profile information and email address.",
            r#"<form id="send-verification" method="post" action="http://localhost/email/verification-notification">"#,
            r#"<input type="hidden" name="_token""#,
            r#"<form method="post" action="http://localhost/profile" class="mt-6 space-y-6">"#,
            r#"<input type="hidden" name="_token""#,
            r#"<input type="hidden" name="_method" value="patch">"#,
            "Update Password",
            "Ensure your account is using a long, random password to stay secure.",
            r#"<form method="post" action="http://localhost/password" class="mt-6 space-y-6">"#,
            r#"<input type="hidden" name="_token""#,
            r#"<input type="hidden" name="_method" value="put">"#,
            "Current Password",
            "New Password",
            "Confirm Password",
            "Delete Account",
            "please download any data or information that you wish to retain.",
            r#"x-on:click.prevent="$dispatch('open-modal', 'confirm-user-deletion')""#,
            r#"<form method="post" action="http://localhost/profile" class="p-6">"#,
            r#"<input type="hidden" name="_token""#,
            r#"<input type="hidden" name="_method" value="delete">"#,
            "Are you sure you want to delete your account?",
            r#"x-on:click="$dispatch('close')""#,
            "Cancel",
            "</main>",
        ])
        .assert_dont_see("text-red-600")
        .assert_dont_see("Your email address is unverified.")
        .assert_dont_see("Saved.");
    assert_eq!(php_session_id(&response), None);

    let html = response.text();
    for (id, expected) in [
        (
            "name",
            &[
                r#"name="name""#,
                r#"type="text""#,
                r#"value="Signed &quot;In&quot; &lt;b&gt;""#,
                r#"required="required""#,
                r#"autofocus="autofocus""#,
                r#"autocomplete="name""#,
            ][..],
        ),
        (
            "email",
            &[
                r#"name="email""#,
                r#"type="email""#,
                r#"value="one@example.com""#,
                r#"required="required""#,
                r#"autocomplete="username""#,
            ],
        ),
        (
            "update_password_current_password",
            &[
                r#"name="current_password""#,
                r#"autocomplete="current-password""#,
            ],
        ),
        (
            "update_password_password",
            &[r#"name="password""#, r#"autocomplete="new-password""#],
        ),
        (
            "update_password_password_confirmation",
            &[
                r#"name="password_confirmation""#,
                r#"autocomplete="new-password""#,
            ],
        ),
        (
            "password",
            &[
                r#"name="password""#,
                r#"type="password""#,
                r#"placeholder="Password""#,
            ],
        ),
    ] {
        let tag = input(&html, id);
        for attribute in expected {
            assert!(tag.contains(attribute), "{attribute} in {tag}");
        }
    }
}

#[laravel::test(app = create)]
async fn the_deletion_modal_is_closed(app: Application) {
    create_users().await;

    app.get("/profile")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await
        .assert_ok()
        .assert_see("show: false,")
        .assert_see("setTimeout(() =&gt; firstFocusable().focus(), 100)")
        .assert_see(
            r#"x-on:open-modal.window="$event.detail == 'confirm-user-deletion' ? show = true : null""#,
        )
        .assert_see(r#"style="display: none;""#)
        .assert_dont_see(r#"style="display: block;""#)
        .assert_see("sm:w-full sm:max-w-2xl sm:mx-auto");
}

#[laravel::test(app = create)]
async fn the_forms_hold_the_csrf_token_of_the_php_session(app: Application) {
    create_users().await;
    let (id, cookie) = php_session(vec![signed_in()]);

    let response = app.get("/profile").header("cookie", &cookie).await;

    response
        .assert_ok()
        .assert_see(&format!(r#"<meta name="csrf-token" content="{CSRF}">"#));
    // Both logout forms and the page's four.
    let field = format!(r#"name="_token" value="{CSRF}""#);
    assert_eq!(response.text().matches(&field).count(), 6);
    assert_eq!(php_session_id(&response), Some(id));
}

#[laravel::test(app = create)]
async fn the_signed_identity_wins_over_the_user_of_the_session(app: Application) {
    create_users().await;
    let (_, cookie) = php_session(vec![(Key::from(LOGIN_KEY), Value::Int(2))]);

    let other = app.get("/profile").header("cookie", &cookie).await;
    assert!(input(&other.text(), "email").contains(r#"value="two@example.com""#));

    let signed = app
        .get("/profile")
        .header("cookie", &cookie)
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await;
    assert!(input(&signed.text(), "email").contains(r#"value="one@example.com""#));
}

#[laravel::test(app = create)]
async fn profile_errors_and_old_input_are_shown_once(app: Application) {
    const ERROR: &str = "The email has already been taken.";
    create_users().await;
    let old_input = Value::Array(vec![
        (Key::from("name"), Value::Null),
        (Key::from("email"), Value::from("two@example.com")),
    ]);
    let cookie = php_session_flashing(vec![
        ("_old_input", old_input),
        ("errors", view_error_bag(&[("default", "email", ERROR)])),
    ]);

    let response = app.get("/profile").header("cookie", &cookie).await;
    response
        .assert_ok()
        .assert_see_in_order(&[ERROR_LIST, &format!("<li>{ERROR}</li>"), "Update Password"])
        .assert_see(r#"style="display: none;""#);
    let html = response.text();
    assert_eq!(html.matches(ERROR_LIST).count(), 1);
    assert!(input(&html, "email").contains(r#"value="two@example.com""#));
    assert!(!input(&html, "name").contains("value="));

    let response = app.get("/profile").header("cookie", &cookie).await;
    response.assert_ok().assert_dont_see(ERROR);
    assert!(input(&response.text(), "email").contains(r#"value="one@example.com""#));
}

#[laravel::test(app = create)]
async fn password_errors_are_shown_in_the_password_form(app: Application) {
    create_users().await;
    for (field, next) in [
        ("current_password", "New Password"),
        ("password", "Confirm Password"),
        ("password_confirmation", "Delete Account"),
    ] {
        let errors = view_error_bag(&[("updatePassword", field, "Wrong.")]);
        let cookie = php_session_flashing(vec![("errors", errors)]);

        let response = app.get("/profile").header("cookie", &cookie).await;

        let name = format!(r#"name="{field}""#);
        response
            .assert_ok()
            .assert_see_in_order(&["Update Password", &name, "<li>Wrong.</li>", next])
            .assert_see(r#"style="display: none;""#);
        assert_eq!(response.text().matches(ERROR_LIST).count(), 1);
    }
}

#[laravel::test(app = create)]
async fn a_deletion_error_opens_the_modal(app: Application) {
    create_users().await;
    let errors = view_error_bag(&[("userDeletion", "password", "The password is incorrect.")]);
    let cookie = php_session_flashing(vec![("errors", errors)]);

    let response = app.get("/profile").header("cookie", &cookie).await;

    response.assert_ok().assert_see_in_order(&[
        "show: true,",
        r#"style="display: block;""#,
        r#"placeholder="Password""#,
        "<li>The password is incorrect.</li>",
    ]);
    assert_eq!(response.text().matches(ERROR_LIST).count(), 1);
}

#[laravel::test(app = create)]
async fn the_flashed_status_is_shown_by_its_form_once(app: Application) {
    create_users().await;
    for (status, before, after) in [
        ("profile-updated", "Profile Information", "Update Password"),
        ("password-updated", "Update Password", "Delete Account"),
    ] {
        let cookie = php_session_flashing(vec![("status", Value::from(status))]);

        let response = app.get("/profile").header("cookie", &cookie).await;
        response
            .assert_ok()
            .assert_see_in_order(&[before, ">Saved.</p>", after]);
        assert_eq!(response.text().matches("Saved.").count(), 1);

        app.get("/profile")
            .header("cookie", &cookie)
            .await
            .assert_ok()
            .assert_dont_see("Saved.");
    }
}

#[laravel::test(app = create)]
async fn an_unverified_user_can_ask_for_the_verification_email(app: Application) {
    const SENT: &str = "A new verification link has been sent to your email address.";
    create_users().await;
    let status = || vec![("status", Value::from("verification-link-sent"))];

    app.get("/profile")
        .header("cookie", php_session_flashing(status()))
        .await
        .assert_ok()
        .assert_dont_see(SENT);

    unverify_user_1().await;
    app.get("/profile")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await
        .assert_ok()
        .assert_see_in_order(&[
            "Your email address is unverified.",
            r#"<button form="send-verification""#,
            "Click here to re-send the verification email.",
        ])
        .assert_dont_see(SENT);
    app.get("/profile")
        .header("cookie", php_session_flashing(status()))
        .await
        .assert_ok()
        .assert_see(SENT);
}

#[laravel::test(app = create)]
async fn a_remembered_user_is_signed_into_a_php_session(app: Application) {
    create_users().await;
    let recaller = php_config().encrypt_cookie(RECALLER_COOKIE, "1|remember-token|x");

    let response = app
        .get("/profile")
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

    app.get("/profile?tab=password")
        .header("cookie", &cookie)
        .header("referer", "http://localhost/chirps")
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    let session = read_php_session(&id);
    let intended = session.get("url").and_then(|url| url.get("intended"));
    assert_eq!(
        intended.and_then(Value::as_str),
        Some("http://localhost/profile?tab=password")
    );

    let response = app.get("/profile").await;
    response
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    assert_eq!(php_session_id(&response), None);
}

#[laravel::test(app = create)]
async fn an_unsigned_or_forged_identity_is_treated_as_a_guest(app: Application) {
    create_users().await;
    for identity in ["1".to_owned(), SIGNED_USER_1.replacen(".23c6", ".23c7", 1)] {
        app.get("/profile")
            .header("X-Futago-Identity", identity)
            .await
            .assert_status(302)
            .assert_header("location", "http://localhost/login");
    }
}

#[laravel::test(app = create)]
async fn a_json_guest_gets_a_401(app: Application) {
    app.get("/profile")
        .header("accept", "application/json")
        .await
        .assert_status(401)
        .assert_exact_json(json!({ "message": "Unauthenticated." }));
}

/// The name and email of every user, and whether the email is verified.
async fn stored_users() -> Vec<(String, String, bool)> {
    db::query!(
        "SELECT name, email, email_verified_at IS NOT NULL AS verified FROM users ORDER BY id"
    )
    .select()
    .await
    .unwrap()
    .iter()
    .map(|row| {
        (
            row.try_get("name").unwrap(),
            row.try_get("email").unwrap(),
            row.try_get("verified").unwrap(),
        )
    })
    .collect()
}

fn stored_user(name: &str, email: &str, verified: bool) -> (String, String, bool) {
    (name.to_owned(), email.to_owned(), verified)
}

/// Asserts that the users are still those of `create_users`.
async fn assert_users_unchanged() {
    assert_eq!(
        stored_users().await,
        [
            stored_user("Signed \"In\" <b>", "one@example.com", true),
            stored_user("Other", "two@example.com", true),
        ]
    );
}

#[laravel::test(app = create)]
async fn the_form_updates_the_profile_and_unverifies_a_new_email(app: Application) {
    create_users().await;
    let (id, cookie) = php_session(vec![signed_in()]);

    let response = app
        .post("/profile")
        .header("cookie", &cookie)
        .form([
            ("_token", CSRF),
            ("_method", "patch"),
            ("name", "  Test User "),
            ("email", "test@example.com"),
            ("password", "ignored"),
        ])
        .await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost/profile");
    assert_eq!(php_session_id(&response), Some(id.clone()));
    assert_eq!(
        stored_users().await,
        [
            stored_user("Test User", "test@example.com", false),
            stored_user("Other", "two@example.com", true),
        ]
    );
    let session = read_php_session(&id);
    let status = session.get("status").and_then(Value::as_str);
    assert_eq!(status, Some("profile-updated"));
    assert_eq!(session.get("errors"), None);

    app.get("/profile")
        .header("cookie", &cookie)
        .await
        .assert_ok()
        .assert_see_in_order(&["Profile Information", ">Saved.</p>", "Update Password"]);
}

#[laravel::test(app = create)]
async fn an_unchanged_email_stays_verified(app: Application) {
    create_users().await;

    let response = app
        .patch("/profile")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .form([("name", "Test User"), ("email", "one@example.com")])
        .await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost/profile")
        .assert_session_has("status", "profile-updated");
    assert_eq!(php_session_id(&response), None);
    assert_eq!(
        stored_users().await[0],
        stored_user("Test User", "one@example.com", true)
    );
}

#[laravel::test(app = create)]
async fn the_signed_identity_updates_its_own_profile(app: Application) {
    create_users().await;
    let (_, cookie) = php_session(vec![(Key::from(LOGIN_KEY), Value::Int(2))]);

    app.patch("/profile")
        .header("cookie", &cookie)
        .header("X-Futago-Identity", SIGNED_USER_1)
        .form([
            ("_token", CSRF),
            ("name", "Test User"),
            ("email", "one@example.com"),
        ])
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/profile");

    assert_eq!(
        stored_users().await,
        [
            stored_user("Test User", "one@example.com", true),
            stored_user("Other", "two@example.com", true),
        ]
    );
}

#[laravel::test(app = create)]
async fn an_unverified_user_can_update_their_profile(app: Application) {
    create_users().await;
    unverify_user_1().await;

    app.patch("/profile")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .form([("name", "Test User"), ("email", "one@example.com")])
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/profile");

    assert_eq!(
        stored_users().await[0],
        stored_user("Test User", "one@example.com", false)
    );
}

#[laravel::test(app = create)]
async fn an_invalid_profile_goes_back_to_the_form(app: Application) {
    create_users().await;
    let long_name = "é".repeat(256);
    let long_email = format!("{}@example.com", "a".repeat(250));
    for (name, email, error) in [
        ("  ", "one@example.com", "The name field is required."),
        (
            &long_name,
            "one@example.com",
            "The name field must not be greater than 255 characters.",
        ),
        ("Test User", "", "The email field is required."),
        (
            "Test User",
            "One@example.com",
            "The email field must be lowercase.",
        ),
        (
            "Test User",
            "not-an-email",
            "The email field must be a valid email address.",
        ),
        (
            "Test User",
            &long_email,
            "The email field must not be greater than 255 characters.",
        ),
        (
            "Test User",
            "two@example.com",
            "The email has already been taken.",
        ),
    ] {
        let (id, cookie) = php_session(vec![signed_in()]);

        app.post("/profile")
            .header("cookie", &cookie)
            .header("referer", "http://localhost/profile?tab=info")
            .form([
                ("_token", CSRF),
                ("_method", "patch"),
                ("name", name),
                ("email", email),
            ])
            .await
            .assert_status(302)
            .assert_header("location", "http://localhost/profile?tab=info");

        let session = read_php_session(&id);
        assert_eq!(session.get("status"), None);
        let old = session.get("_old_input").unwrap();
        assert_eq!(old.get("_method").and_then(Value::as_str), Some("patch"));
        for (field, sent) in [("name", name), ("email", email)] {
            let sent = Some(sent).filter(|sent| !sent.trim().is_empty());
            assert_eq!(old.get(field).and_then(Value::as_str), sent);
        }

        app.get("/profile")
            .header("cookie", &cookie)
            .await
            .assert_ok()
            .assert_see_in_order(&[ERROR_LIST, &format!("<li>{error}</li>"), "Update Password"]);
    }
    assert_users_unchanged().await;
}

#[laravel::test(app = create)]
async fn a_json_client_gets_the_profile_errors_as_a_422(app: Application) {
    create_users().await;

    app.patch("/profile")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .json(json!({ "name": 5, "email": "two@example.com" }))
        .await
        .assert_status(422)
        .assert_json_path("errors.name", json!(["The name field must be a string."]));
    app.patch("/profile")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .json(json!({ "name": "Test User", "email": "two@example.com" }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The email has already been taken.",
            "errors": { "email": ["The email has already been taken."] },
        }));
    assert_users_unchanged().await;
}

#[laravel::test(app = create)]
async fn a_profile_update_with_a_wrong_csrf_token_is_rejected(app: Application) {
    create_users().await;
    let (_, cookie) = php_session(vec![signed_in()]);

    app.patch("/profile")
        .header("cookie", &cookie)
        .form([
            ("_token", "wrong"),
            ("name", "Test User"),
            ("email", "test@example.com"),
        ])
        .await
        .assert_status(419);
    app.patch("/profile")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .header("sec-fetch-site", "cross-site")
        .form([("name", "Test User"), ("email", "test@example.com")])
        .await
        .assert_status(419);
    assert_users_unchanged().await;
}

#[laravel::test(app = create)]
async fn a_guest_cannot_update_a_profile(app: Application) {
    create_users().await;
    let (id, cookie) = php_session(Vec::new());

    // `auth` answers before the validation.
    app.patch("/profile")
        .header("cookie", &cookie)
        .header("referer", "http://localhost/profile")
        .form([("_token", CSRF), ("name", "")])
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    let session = read_php_session(&id);
    assert_eq!(session.get("errors"), None);
    let intended = session.get("url").and_then(|url| url.get("intended"));
    assert_eq!(
        intended.and_then(Value::as_str),
        Some("http://localhost/profile")
    );

    let forged = app
        .patch("/profile")
        .header(
            "X-Futago-Identity",
            SIGNED_USER_1.replacen(".23c6", ".23c7", 1),
        )
        .form([("name", "Test User"), ("email", "test@example.com")])
        .await;
    forged
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    assert_eq!(php_session_id(&forged), None);

    app.patch("/profile")
        .json(json!({ "name": "Test User", "email": "test@example.com" }))
        .await
        .assert_status(401)
        .assert_exact_json(json!({ "message": "Unauthenticated." }));
    assert_users_unchanged().await;
}

/// With spaces around, which must not be trimmed.
const PASSWORD: &str = " my password ";

/// The users of `create_users`, whose password is [`PASSWORD`].
async fn create_users_with_password() {
    create_users().await;
    let hash = hash::make(PASSWORD).await.unwrap();
    let hash = hash.as_str();
    db::query!("UPDATE users SET password = {hash}")
        .update()
        .await
        .unwrap();
}

fn deletion_form(password: &str) -> [(&str, &str); 3] {
    [
        ("_token", CSRF),
        ("_method", "delete"),
        ("password", password),
    ]
}

/// Asserts that only the user with this email is left.
async fn assert_only_user_left(email: &str) {
    let users = stored_users().await;
    let emails: Vec<_> = users.iter().map(|(_, email, _)| email.as_str()).collect();
    assert_eq!(emails, [email]);
}

/// Whether the response deletes the `remember_web_*` cookie.
fn forgets_recaller(response: &TestResponse) -> bool {
    let cookies = response.headers().get_all("set-cookie");
    cookies.iter().any(|line| {
        let line = line.to_str().unwrap();
        line.starts_with(RECALLER_COOKIE) && line.contains("Max-Age=0")
    })
}

#[laravel::test(app = create)]
async fn user_can_delete_their_account(app: Application) {
    create_users_with_password().await;
    let (id, cookie) = php_session(vec![
        signed_in(),
        (Key::from("cart"), Value::from("dropped")),
    ]);

    let response = app
        .post("/profile")
        .header("cookie", &cookie)
        .header("referer", "http://localhost/profile")
        .form(deletion_form(PASSWORD))
        .await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost");
    assert!(!forgets_recaller(&response));
    assert_only_user_left("two@example.com").await;

    let new_id = php_session_id(&response).unwrap();
    assert_ne!(new_id, id);
    assert!(!php_config().sessions().join(&id).exists());
    let session = read_php_session(&new_id);
    for key in [LOGIN_KEY, "cart", "errors", "status"] {
        assert_eq!(session.get(key), None, "{key}");
    }
    let token = session.get("_token").and_then(Value::as_str).unwrap();
    assert_ne!(token, CSRF);
}

#[laravel::test(app = create)]
async fn a_wrong_password_goes_back_to_the_open_modal(app: Application) {
    const REQUIRED: &str = "The password field is required.";
    const INCORRECT: &str = "The password is incorrect.";
    create_users_with_password().await;
    for (password, error) in [
        ("wrong-password", INCORRECT),
        (PASSWORD.trim(), INCORRECT),
        ("", REQUIRED),
        ("   ", REQUIRED),
    ] {
        let (id, cookie) = php_session(vec![signed_in()]);

        let response = app
            .post("/profile")
            .header("cookie", &cookie)
            .header("referer", "http://localhost/profile?tab=delete")
            .form(deletion_form(password))
            .await;

        response
            .assert_status(302)
            .assert_header("location", "http://localhost/profile?tab=delete");
        assert_eq!(php_session_id(&response), Some(id.clone()));
        let session = read_php_session(&id);
        assert_eq!(
            session.get("errors"),
            Some(&view_error_bag(&[("userDeletion", "password", error)]))
        );
        assert_eq!(
            session.get("_old_input"),
            Some(&Value::Array(vec![
                (Key::from("_token"), Value::from(CSRF)),
                (Key::from("_method"), Value::from("delete")),
            ]))
        );
        assert_eq!(session.get(LOGIN_KEY), Some(&Value::Int(1)));

        app.get("/profile")
            .header("cookie", &cookie)
            .await
            .assert_ok()
            .assert_see_in_order(&["show: true,", &format!("<li>{error}</li>")]);
    }
    assert_users_unchanged().await;
}

#[laravel::test(app = create)]
async fn the_signed_identity_deletes_its_own_account(app: Application) {
    create_users_with_password().await;
    let (_, cookie) = php_session(vec![(Key::from(LOGIN_KEY), Value::Int(2))]);

    app.delete("/profile")
        .header("cookie", &cookie)
        .header("X-Futago-Identity", SIGNED_USER_1)
        .form(deletion_form(PASSWORD))
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost");

    assert_only_user_left("two@example.com").await;
}

#[laravel::test(app = create)]
async fn the_signed_identity_deletes_its_account_without_a_php_session(app: Application) {
    create_users_with_password().await;
    let delete = |password: &'static str| {
        app.delete("/profile")
            .header("X-Futago-Identity", SIGNED_USER_1)
            .header("referer", "http://localhost/profile")
            .form([("password", password)])
    };

    let refused = delete("wrong-password").await;
    refused
        .assert_status(302)
        .assert_header("location", "http://localhost/profile");
    assert_eq!(php_session_id(&refused), None);
    assert_users_unchanged().await;

    delete(PASSWORD)
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost");
    assert_only_user_left("two@example.com").await;
}

#[laravel::test(app = create)]
async fn deleting_a_remembered_users_account_forgets_the_cookie(app: Application) {
    create_users_with_password().await;
    let recaller = php_config().encrypt_cookie(RECALLER_COOKIE, "1|remember-token|x");

    let response = app
        .delete("/profile")
        .header("cookie", format!("{RECALLER_COOKIE}={recaller}"))
        .form(deletion_form(PASSWORD))
        .await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost");
    assert!(forgets_recaller(&response));
    let session = read_php_session(&php_session_id(&response).unwrap());
    assert_eq!(session.get(LOGIN_KEY), None);
    assert_only_user_left("two@example.com").await;
}

/// The chirps' foreign key has no cascade: PHP answers 500, after `Auth::logout()`. The failed
/// query aborts the test's transaction, so the users can't be read afterwards.
#[laravel::test(app = create)]
async fn deleting_a_user_with_chirps_fails_and_signs_them_out(app: Application) {
    create_users_with_password().await;
    db::default_connection()
        .unwrap()
        .schema()
        .create("chirps", |table| {
            table.id();
            table.foreign_id("creator_id").references("users");
            table.string("message");
            table.timestamps();
        })
        .await
        .unwrap();
    db::query!("INSERT INTO chirps (creator_id, message) VALUES (1, 'Mine')")
        .insert()
        .await
        .unwrap();
    let (id, cookie) = php_session(vec![signed_in()]);

    let response = app
        .delete("/profile")
        .header("cookie", &cookie)
        .form(deletion_form(PASSWORD))
        .await;

    response.assert_status(500);
    assert_eq!(php_session_id(&response), Some(id.clone()));
    let session = read_php_session(&id);
    assert_eq!(session.get(LOGIN_KEY), None);
    assert_eq!(session.get("_token").and_then(Value::as_str), Some(CSRF));
}

#[laravel::test(app = create)]
async fn a_json_client_gets_the_deletion_errors_as_a_422(app: Application) {
    create_users_with_password().await;
    let (id, cookie) = php_session(vec![signed_in()]);

    app.delete("/profile")
        .header("cookie", &cookie)
        .header("x-csrf-token", CSRF)
        .json(json!({ "password": "wrong-password" }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The password is incorrect.",
            "errors": { "password": ["The password is incorrect."] },
        }));
    assert_eq!(read_php_session(&id).get("errors"), None);
    assert_users_unchanged().await;
}

#[laravel::test(app = create)]
async fn an_account_deletion_with_a_wrong_csrf_token_is_rejected(app: Application) {
    create_users_with_password().await;
    let (_, cookie) = php_session(vec![signed_in()]);

    app.delete("/profile")
        .header("cookie", &cookie)
        .form([("_token", "wrong"), ("password", PASSWORD)])
        .await
        .assert_status(419);
    app.delete("/profile")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .header("sec-fetch-site", "cross-site")
        .form([("password", PASSWORD)])
        .await
        .assert_status(419);
    assert_users_unchanged().await;
}

#[laravel::test(app = create)]
async fn a_guest_cannot_delete_an_account(app: Application) {
    create_users_with_password().await;
    let forged = SIGNED_USER_1.replacen(".23c6", ".23c7", 1);
    let (id, cookie) = php_session(Vec::new());

    // `auth` answers before the validation.
    app.delete("/profile")
        .header("cookie", &cookie)
        .header("X-Futago-Identity", &forged)
        .header("referer", "http://localhost/profile")
        .form(deletion_form(""))
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    let session = read_php_session(&id);
    assert_eq!(session.get("errors"), None);
    let intended = session.get("url").and_then(|url| url.get("intended"));
    assert_eq!(
        intended.and_then(Value::as_str),
        Some("http://localhost/profile")
    );

    let without_session = app
        .delete("/profile")
        .header("X-Futago-Identity", &forged)
        .form(deletion_form(PASSWORD))
        .await;
    without_session
        .assert_status(302)
        .assert_header("location", "http://localhost/login");
    assert_eq!(php_session_id(&without_session), None);

    app.delete("/profile")
        .json(json!({ "password": PASSWORD }))
        .await
        .assert_status(401)
        .assert_exact_json(json!({ "message": "Unauthenticated." }));
    assert_users_unchanged().await;
}
