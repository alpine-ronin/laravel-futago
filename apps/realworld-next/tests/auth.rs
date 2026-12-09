use app::models::User;
use laravel::db;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

// No migrations: DATABASE_URL already holds the PHP app's schema and seed. Registrations use
// unique names and delete the user they create.
fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .create()
}

fn unique_suffix() -> String {
    let now = laravel::now().timestamp();
    format!("{}{}", now.as_second(), now.subsec_nanosecond())
}

async fn delete_user(username: &str) {
    let username = username.to_owned();
    db::query!("delete from users where username = {username}")
        .delete()
        .await
        .unwrap();
}

async fn first_user() -> User {
    User::all()
        .await
        .unwrap()
        .into_iter()
        .next()
        .expect("the seeded database should hold users")
}

#[laravel::test(app = create)]
async fn registers_a_user_with_a_signed_token(app: Application) {
    let username = format!("futago.register-{}", unique_suffix());
    let email = format!("{username}@example.com");

    let response = app
        .post("/api/users")
        .json(json!({
            "user": { "username": format!("  {username} "), "email": email, "password": "secret-password" },
        }))
        .await;
    response.assert_status(201);

    let body = response.json();
    let user = body["user"].as_object().expect("a user resource");
    assert_eq!(
        user.keys().collect::<Vec<_>>(),
        ["username", "bio", "image", "email", "token"]
    );
    assert_eq!(user["username"], json!(username));
    assert_eq!(user["email"], json!(email));
    assert_eq!(user["bio"], Value::Null);
    assert_eq!(user["image"], Value::Null);

    let stored = User::query()
        .filter(User::username.eq(username.clone()))
        .first()
        .await
        .unwrap()
        .expect("the user was stored");
    assert!(laravel::hash::check("secret-password", stored.password.as_str()).await);

    // The guard every authenticated route uses accepts the token: a viewer sees `following`.
    let token = user["token"].as_str().unwrap().to_owned();
    let profile = app
        .get(format!("/api/profiles/{username}"))
        .header("Authorization", format!("Token {token}"))
        .await;
    profile.assert_ok();
    assert_eq!(profile.json()["profile"]["following"], json!(false));

    delete_user(&username).await;
}

#[laravel::test(app = create)]
async fn every_field_is_required(app: Application) {
    app.post("/api/users")
        .json(json!({}))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The username field is required. (and 2 more errors)",
            "errors": {
                "username": ["The username field is required."],
                "email": ["The email field is required."],
                "password": ["The password field is required."],
            },
        }));
}

#[laravel::test(app = create)]
async fn fields_must_be_strings(app: Application) {
    app.post("/api/users")
        .json(json!({ "user": { "username": 123, "email": [], "password": null } }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The username must be a string. (and 2 more errors)",
            "errors": {
                "username": ["The username must be a string."],
                "email": ["The email field is required."],
                "password": ["The password field is required."],
            },
        }));

    app.post("/api/users")
        .json(json!({ "user": { "username": "", "email": " ", "password": "" } }))
        .await
        .assert_status(422)
        .assert_invalid(&["username", "email", "password"]);
}

#[laravel::test(app = create)]
async fn rejects_a_bad_username_email_and_password(app: Application) {
    app.post("/api/users")
        .json(json!({ "user": { "username": "user n@me", "email": "not an email", "password": 1234567 } }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The username format is invalid. (and 3 more errors)",
            "errors": {
                "username": ["The username format is invalid."],
                "email": ["The email must be a valid email address."],
                "password": [
                    "The password must be a string.",
                    "The password must be at least 8 characters.",
                ],
            },
        }));
}

#[laravel::test(app = create)]
async fn username_and_email_must_be_unique(app: Application) {
    let user = first_user().await;

    app.post("/api/users")
        .json(json!({
            "user": { "username": user.username, "email": user.email, "password": "secret-password" },
        }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The username has already been taken. (and 1 more error)",
            "errors": {
                "username": ["The username has already been taken."],
                "email": ["The email has already been taken."],
            },
        }));
}

async fn create_user_with_password(prefix: &str, password: &str) -> User {
    let username = format!("{prefix}-{}", unique_suffix());
    let email = format!("{username}@example.com");
    let password = laravel::hash::make(password).await.unwrap();
    laravel::model::create!(User {
        username,
        email,
        password,
    })
    .await
    .unwrap()
}

#[laravel::test(app = create)]
async fn logs_a_user_in_with_a_signed_token(app: Application) {
    let user = create_user_with_password("futago.login", "secret-password").await;

    let response = app
        .post("/api/users/login")
        .json(json!({ "user": { "email": format!(" {} ", user.email), "password": "secret-password" } }))
        .await;
    response.assert_ok();

    let body = response.json();
    let resource = body["user"].as_object().expect("a user resource");
    assert_eq!(
        resource.keys().collect::<Vec<_>>(),
        ["username", "bio", "image", "email", "token"]
    );
    assert_eq!(resource["username"], json!(user.username));
    assert_eq!(resource["email"], json!(user.email));
    assert_eq!(resource["bio"], Value::Null);
    assert_eq!(resource["image"], Value::Null);

    let token = resource["token"].as_str().unwrap().to_owned();
    let profile = app
        .get(format!("/api/profiles/{}", user.username))
        .header("Authorization", format!("Token {token}"))
        .await;
    profile.assert_ok();
    assert_eq!(profile.json()["profile"]["following"], json!(false));

    delete_user(&user.username).await;
}

#[laravel::test(app = create)]
async fn wrong_credentials_are_refused(app: Application) {
    let user = create_user_with_password("futago.login-fail", "knownPassword").await;
    let refused = json!({
        "message": "The given data was invalid.",
        "errors": { "user": ["These credentials do not match our records."] },
    });

    app.post("/api/users/login")
        .json(json!({ "user": { "email": user.email, "password": "differentPassword" } }))
        .await
        .assert_status(422)
        .assert_exact_json(refused.clone());

    app.post("/api/users/login")
        .json(json!({ "user": { "email": "nobody-futago@example.com", "password": "knownPassword" } }))
        .await
        .assert_status(422)
        .assert_exact_json(refused);

    delete_user(&user.username).await;
}

#[laravel::test(app = create)]
async fn login_fields_are_validated(app: Application) {
    app.post("/api/users/login")
        .json(json!({}))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The email field is required. (and 1 more error)",
            "errors": {
                "email": ["The email field is required."],
                "password": ["The password field is required."],
            },
        }));

    app.post("/api/users/login")
        .json(json!({ "user": { "email": 12, "password": true } }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The email must be a string. (and 2 more errors)",
            "errors": {
                "email": ["The email must be a string.", "The email must be a valid email address."],
                "password": ["The password must be a string."],
            },
        }));

    app.post("/api/users/login")
        .json(json!({ "user": { "email": [], "password": null } }))
        .await
        .assert_status(422)
        .assert_invalid(&["email", "password"]);

    app.post("/api/users/login")
        .json(json!({ "user": { "email": "", "password": "" } }))
        .await
        .assert_status(422)
        .assert_invalid(&["email", "password"]);

    app.post("/api/users/login")
        .json(json!({ "user": { "email": "not an email", "password": "secret" } }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The email must be a valid email address.",
            "errors": { "email": ["The email must be a valid email address."] },
        }));
}

#[laravel::test(app = create)]
async fn a_token_does_not_change_registration(app: Application) {
    app.post("/api/users")
        .header("Authorization", "Token not-a-valid-jwt")
        .json(json!({ "user": "not-an-object" }))
        .await
        .assert_status(422)
        .assert_invalid(&["username", "email", "password"]);
}
