use std::path::PathBuf;
use std::sync::Once;

use futago_laravel::legacy_auth::{LOGIN_KEY, RECALLER_COOKIE};
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php::{self, Key, Value};
use futago_laravel::verify_email::VerifyEmail;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::{db, mail};
use serde_json::json;

/// `printf 'v1.1.1700000000' | openssl dgst -sha256 -hmac secret`, accepted with a long max age.
const SIGNED_USER_1: &str =
    "v1.1.1700000000.23c666bffe3fc56aa87e33775011c98f64a7c8d838292c02ad9d3c8c39852bd9";

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("php-app-registered-user");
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

fn configure() -> ApplicationBuilder {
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
}

fn create() -> Application {
    configure().create()
}

/// Gives each test its own database, whose changes are rolled back.
fn create_with_database() -> Application {
    configure().refresh_database().create()
}

#[laravel::test(app = create)]
async fn registration_screen_can_be_rendered(app: Application) {
    app.get("/register")
        .await
        .assert_ok()
        .assert_see("<title>Chirper TDD</title>")
        .assert_see(r#"<form method="POST" action="http://localhost/register">"#)
        .assert_see(r#"<input type="hidden" name="_token""#)
        .assert_see(r#"name="name""#)
        .assert_see(r#"autocomplete="name""#)
        .assert_see(r#"name="email""#)
        .assert_see(r#"autocomplete="username""#)
        .assert_see(r#"name="password""#)
        .assert_see(r#"name="password_confirmation""#)
        .assert_see(r#"autocomplete="new-password""#)
        .assert_see("Confirm Password")
        .assert_see(r#"href="http://localhost/login""#)
        .assert_see("Already registered?")
        .assert_see("Register")
        .assert_dont_see(r#"value="""#)
        .assert_dont_see("text-red-600");
}

#[laravel::test(app = create)]
async fn registration_screen_shows_the_flashed_errors_and_old_input(app: Application) {
    app.get("/register")
        .with_session(json!({
            "_old_input": { "name": "Taylor <Otwell>", "email": "taylor@example.com" },
            "errors": { "default": {
                "name": ["The name field is required."],
                "email": ["The email has already been taken."],
                "password": [
                    "The password field must be at least 8 characters.",
                    "The password field confirmation does not match.",
                ],
                "password_confirmation": ["The password confirmation field is required."],
            } },
        }))
        .await
        .assert_ok()
        .assert_see(r#"value="Taylor &lt;Otwell&gt;""#)
        .assert_see(r#"value="taylor@example.com""#)
        .assert_see(r#"<ul class="text-sm text-red-600 space-y-1 mt-2">"#)
        .assert_see("<li>The name field is required.</li>")
        .assert_see("<li>The email has already been taken.</li>")
        .assert_see("<li>The password field must be at least 8 characters.</li>")
        .assert_see("<li>The password field confirmation does not match.</li>")
        .assert_see("<li>The password confirmation field is required.</li>");
}

#[laravel::test(app = create)]
async fn a_signed_in_user_is_redirected_to_the_dashboard(app: Application) {
    app.get("/register")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/dashboard");
}

#[laravel::test(app = create)]
async fn an_unsigned_or_forged_identity_is_treated_as_a_guest(app: Application) {
    for identity in ["1".to_owned(), SIGNED_USER_1.replacen("v1.1.", "v1.2.", 1)] {
        app.get("/register")
            .header("X-Futago-Identity", identity)
            .await
            .assert_ok()
            .assert_see("Already registered?");
    }
}

const CSRF: &str = "csrf-token-of-the-php-session";
const EMAIL: &str = "test@example.com";
const PASSWORD: &str = "password";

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

/// A cookie of the response, decrypted with the PHP app's key.
fn php_cookie(response: &TestResponse, name: &str) -> Option<String> {
    response
        .headers()
        .get_all("set-cookie")
        .iter()
        .find_map(|line| {
            let (cookie, _) = line.to_str().ok()?.split_once(';')?;
            let payload = cookie.strip_prefix(name)?.strip_prefix('=')?;
            let payload = payload
                .replace("%2B", "+")
                .replace("%2F", "/")
                .replace("%3D", "=");
            php_config().decrypt_cookie(name, &payload)
        })
}

/// The id of the PHP session the response leaves the browser on.
fn php_session_id(response: &TestResponse) -> String {
    php_cookie(response, &php_config().session_cookie).expect("a PHP session cookie")
}

/// Every message of the `ViewErrorBag` flashed in a PHP session, as `(field, messages)`.
fn flashed_errors(session: &Value) -> Vec<(String, Vec<String>)> {
    let Some(Value::Object(_, view_bag)) = session.get("errors") else {
        return Vec::new();
    };
    let Some(Value::Object(_, bag)) = view_bag[0].1.get("default") else {
        return Vec::new();
    };
    bag[0]
        .1
        .as_array()
        .unwrap()
        .iter()
        .map(|(field, messages)| {
            let Key::Str(field) = field else {
                panic!("a field name");
            };
            let messages = messages.as_array().unwrap().iter();
            (
                String::from_utf8(field.clone()).unwrap(),
                messages
                    .map(|(_, message)| message.as_str().unwrap().to_owned())
                    .collect(),
            )
        })
        .collect()
}

/// The PHP migration's `users` table: this app has no migrations, so a refreshed database is empty.
/// The test's transaction is rolled back with it.
async fn create_users_table() {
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
}

async fn create_user(id: i64, email: &str, remember_token: &str) {
    db::query!(
        "INSERT INTO users (id, name, email, password, remember_token) VALUES ({id}, 'Existing', {email}, 'x', {remember_token})"
    )
    .insert()
    .await
    .unwrap();
}

async fn count_users() -> i64 {
    db::query!("SELECT COUNT(*) AS total FROM users")
        .select_one()
        .await
        .unwrap()
        .unwrap()
        .try_get("total")
        .unwrap()
}

/// The valid form, with `changes` replacing its fields.
fn form<'a>(changes: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    let mut fields = vec![
        ("_token", CSRF),
        ("name", "Test User"),
        ("email", EMAIL),
        ("password", PASSWORD),
        ("password_confirmation", PASSWORD),
    ];
    for (name, value) in changes {
        match fields.iter_mut().find(|(field, _)| field == name) {
            Some(field) => field.1 = value,
            None => fields.push((name, value)),
        }
    }
    fields
}

#[laravel::test(app = create_with_database)]
async fn new_users_can_register(app: Application) {
    create_users_table().await;
    let (old_id, cookie) = php_session(vec![(Key::from("kept"), Value::from("value"))]);
    let mails = mail::fake();

    let response = app
        .post("/register")
        .header("cookie", &cookie)
        .form(form(&[("name", "  Test User ")]))
        .await;

    response
        .assert_status(302)
        .assert_header("location", "http://localhost/dashboard");
    let user = db::query!(
        "SELECT id, name, password, remember_token, email_verified_at IS NULL AS unverified, created_at IS NOT NULL AS dated FROM users WHERE email = {EMAIL}"
    )
    .select_one()
    .await
    .unwrap()
    .unwrap();
    assert_eq!(user.try_get::<String>("name").unwrap(), "Test User");
    let hash: String = user.try_get("password").unwrap();
    assert!(hash.starts_with("$2y$"));
    assert!(laravel::hash::check(PASSWORD, &hash).await);
    assert_eq!(
        user.try_get::<Option<String>>("remember_token").unwrap(),
        None
    );
    assert!(user.try_get::<bool>("unverified").unwrap());
    assert!(user.try_get::<bool>("dated").unwrap());

    // `Auth::login` moves the session to a new id and keeps its data and CSRF token.
    let id = php_session_id(&response);
    assert_ne!(id, old_id);
    assert!(!php_config().sessions().join(&old_id).exists());
    let session = read_php_session(&id);
    let user_id: i64 = user.try_get("id").unwrap();
    assert_eq!(session.get(LOGIN_KEY), Some(&Value::Int(user_id)));
    assert_eq!(session.get("kept").and_then(Value::as_str), Some("value"));
    assert_eq!(session.get("_token").and_then(Value::as_str), Some(CSRF));
    assert_eq!(php_cookie(&response, RECALLER_COOKIE), None);

    // `Registered` sends `VerifyEmail` with a link signed for the PHP app's `verification.verify`.
    // `sha1('test@example.com')`.
    let link = format!(
        "http://localhost/verify-email/{user_id}/567159d622ffbb50b11b0efd307be358624a26ee?expires="
    );
    mails.assert_sent_where::<VerifyEmail>(|sent| {
        sent.has_to(EMAIL)
            && sent.subject() == "Verify Email Address"
            && sent.mailable().url.starts_with(&link)
            && sent.mailable().url.contains("&signature=")
            && sent.html().is_some_and(|html| {
                html.contains("Please click the button below to verify your email address.")
            })
    });
}

#[laravel::test(app = create_with_database)]
async fn invalid_input_is_flashed_to_the_php_session(app: Application) {
    create_users_table().await;
    create_user(1, "taken@example.com", "").await;
    let long_name = "a".repeat(256);
    let long_email = format!("{}@example.com", "a".repeat(250));
    type Case<'a> = (&'a [(&'a str, &'a str)], &'a str, &'a [&'a str]);
    let cases: [Case; 11] = [
        (&[("name", " ")], "name", &["The name field is required."]),
        (
            &[("name", &long_name)],
            "name",
            &["The name field must not be greater than 255 characters."],
        ),
        (&[("email", "")], "email", &["The email field is required."]),
        (
            &[("email", "Test@Example.com")],
            "email",
            &["The email field must be lowercase."],
        ),
        (
            &[("email", "Not-an-email")],
            "email",
            &[
                "The email field must be lowercase.",
                "The email field must be a valid email address.",
            ],
        ),
        (
            &[("email", "taken@example.com")],
            "email",
            &["The email has already been taken."],
        ),
        (
            &[("password", ""), ("password_confirmation", "")],
            "password",
            &["The password field is required."],
        ),
        (
            &[("password_confirmation", "other-password")],
            "password",
            &["The password field confirmation does not match."],
        ),
        (
            &[("password_confirmation", "")],
            "password",
            &["The password field confirmation does not match."],
        ),
        (
            &[("password", "short"), ("password_confirmation", "short")],
            "password",
            &["The password field must be at least 8 characters."],
        ),
        (
            &[("password", "short")],
            "password",
            &[
                "The password field confirmation does not match.",
                "The password field must be at least 8 characters.",
            ],
        ),
    ];
    for (changes, field, messages) in cases {
        let (id, cookie) = php_session(Vec::new());
        let response = app
            .post("/register")
            .header("cookie", &cookie)
            .header("referer", "http://localhost/register")
            .form(form(changes))
            .await;

        response
            .assert_status(302)
            .assert_header("location", "http://localhost/register");
        assert_eq!(php_session_id(&response), id);
        let session = read_php_session(&id);
        let messages = messages.iter().map(ToString::to_string).collect();
        assert_eq!(flashed_errors(&session), [(field.to_owned(), messages)]);
        assert_eq!(session.get(LOGIN_KEY), None);
    }

    let (id, cookie) = php_session(Vec::new());
    app.post("/register")
        .header("cookie", &cookie)
        .form(form(&[("email", &long_email)]))
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost");
    let errors = flashed_errors(&read_php_session(&id));
    assert!(
        errors[0]
            .1
            .contains(&"The email field must not be greater than 255 characters.".to_owned())
    );
    assert_eq!(count_users().await, 1);
}

#[laravel::test(app = create)]
async fn every_missing_field_is_reported_and_the_passwords_are_not_flashed(app: Application) {
    let (id, cookie) = php_session(Vec::new());
    app.post("/register")
        .header("cookie", &cookie)
        .form([("_token", CSRF)])
        .await
        .assert_status(302);
    let fields: Vec<_> = flashed_errors(&read_php_session(&id))
        .into_iter()
        .map(|(field, _)| field)
        .collect();
    assert_eq!(fields, ["name", "email", "password"]);

    let (id, cookie) = php_session(Vec::new());
    app.post("/register")
        .header("cookie", &cookie)
        .form(form(&[("email", "not-an-email")]))
        .await
        .assert_status(302);
    let session = read_php_session(&id);
    let old_input = session.get("_old_input").unwrap();
    let old = |field: &str| old_input.get(field).and_then(Value::as_str);
    assert_eq!(old("name"), Some("Test User"));
    assert_eq!(old("email"), Some("not-an-email"));
    assert_eq!(old_input.get("password"), None);
    assert_eq!(old_input.get("password_confirmation"), None);
}

#[laravel::test(app = create_with_database)]
async fn a_json_client_gets_the_errors_as_a_422(app: Application) {
    create_users_table().await;
    let (_, cookie) = php_session(Vec::new());
    app.post("/register")
        .header("cookie", &cookie)
        .header("x-csrf-token", CSRF)
        .json(json!({
            "email": EMAIL,
            "password": PASSWORD,
            "password_confirmation": PASSWORD,
            "name": 5,
        }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The name field must be a string.",
            "errors": { "name": ["The name field must be a string."] },
        }));
}

#[laravel::test(app = create_with_database)]
async fn a_wrong_csrf_token_is_rejected(app: Application) {
    create_users_table().await;
    let (_, cookie) = php_session(Vec::new());
    app.post("/register")
        .header("cookie", &cookie)
        .form(form(&[("_token", "wrong")]))
        .await
        .assert_status(419);
    app.post("/register")
        .header("sec-fetch-site", "cross-site")
        .form(form(&[]))
        .await
        .assert_status(419);
    assert_eq!(count_users().await, 0);
}

#[laravel::test(app = create_with_database)]
async fn a_guest_without_a_php_session_gets_one_by_registering(app: Application) {
    create_users_table().await;

    let failed = app
        .post("/register")
        .header("referer", "http://localhost/register")
        .form(form(&[("email", "not-an-email")]))
        .await;
    let response = app.post("/register").form(form(&[])).await;

    failed
        .assert_status(302)
        .assert_header("location", "http://localhost/register")
        .assert_session_has(
            "errors.default.email",
            ["The email field must be a valid email address."],
        )
        .assert_session_has_input("name", "Test User")
        .assert_session_missing_input("password")
        .assert_session_missing_input("password_confirmation");
    response
        .assert_status(302)
        .assert_header("location", "http://localhost/dashboard");
    let session = read_php_session(&php_session_id(&response));
    assert!(matches!(session.get(LOGIN_KEY), Some(Value::Int(_))));
}

#[laravel::test(app = create_with_database)]
async fn a_signed_in_user_posting_the_form_is_redirected_without_registering(app: Application) {
    create_users_table().await;
    create_user(1, "one@example.com", "remember-token").await;
    let recaller = php_config().encrypt_cookie(RECALLER_COOKIE, "1|remember-token|x");
    let (_, guest) = php_session(Vec::new());
    let (_, signed_in) = php_session(vec![(Key::from(LOGIN_KEY), Value::Int(1))]);

    for (cookie, identity) in [
        (guest.clone(), Some(SIGNED_USER_1)),
        (signed_in, None),
        (format!("{guest}; {RECALLER_COOKIE}={recaller}"), None),
    ] {
        let mut request = app.post("/register").header("cookie", &cookie);
        if let Some(identity) = identity {
            request = request.header("X-Futago-Identity", identity);
        }
        request
            .form(form(&[]))
            .await
            .assert_status(302)
            .assert_header("location", "http://localhost/dashboard");
        assert_eq!(count_users().await, 1);
    }
}

#[laravel::test(app = create_with_database)]
async fn a_forged_identity_registers_as_a_guest(app: Application) {
    create_users_table().await;
    create_user(2, "two@example.com", "").await;
    let (_, cookie) = php_session(Vec::new());

    app.post("/register")
        .header("cookie", &cookie)
        .header(
            "X-Futago-Identity",
            SIGNED_USER_1.replacen("v1.1.", "v1.2.", 1),
        )
        .form(form(&[]))
        .await
        .assert_status(302)
        .assert_header("location", "http://localhost/dashboard");

    assert_eq!(count_users().await, 2);
}
