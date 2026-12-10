use app::http::guards::issue_token;
use app::models::User;
use laravel::db;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

// No migrations: DATABASE_URL already holds the PHP app's schema and seed. Tests that write
// create their own uniquely named user and delete it.
fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .create()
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
async fn shows_the_authenticated_user_with_a_fresh_signed_token(app: Application) {
    let user = first_user().await;

    let response = app
        .get("/api/user")
        .header("Accept", "application/json")
        .header(
            "Authorization",
            format!("Token {}", issue_token(user.id).unwrap()),
        )
        .await;
    response.assert_ok();

    let body = response.json();
    let resource = body["user"].as_object().expect("a user resource");
    assert_eq!(body.as_object().unwrap().len(), 1);
    assert_eq!(
        resource.keys().collect::<Vec<_>>(),
        ["username", "bio", "image", "email", "token"]
    );
    assert_eq!(resource["username"], json!(user.username));
    assert_eq!(resource["email"], json!(user.email));
    assert_eq!(resource["bio"], json!(user.bio));
    assert_eq!(resource["image"], json!(user.image));

    // The returned token is signed for the same user: it authenticates the next request.
    let token = resource["token"]
        .as_str()
        .expect("a string token")
        .to_owned();
    app.get("/api/user")
        .header("Authorization", format!("Token {token}"))
        .await
        .assert_ok()
        .assert_see(&user.username);
}

#[laravel::test(app = create)]
async fn a_token_in_the_query_string_also_authenticates(app: Application) {
    let user = first_user().await;
    let token = issue_token(user.id).unwrap().replace('+', "%2B");

    let response = app.get(format!("/api/user?token={token}")).await;
    response.assert_ok();
    assert_eq!(response.json()["user"]["email"], json!(user.email));
}

#[laravel::test(app = create)]
async fn guests_and_invalid_tokens_are_unauthorized(app: Application) {
    let unauthenticated = json!({ "message": "Unauthenticated." });

    app.get("/api/user")
        .header("Accept", "application/json")
        .await
        .assert_status(401)
        .assert_exact_json(unauthenticated.clone());

    for authorization in ["Token not-a-valid-jwt", "Bearer whatever", "Token "] {
        app.get("/api/user")
            .header("Accept", "application/json")
            .header("Authorization", authorization)
            .await
            .assert_status(401)
            .assert_exact_json(unauthenticated.clone());
    }
}

fn unique_suffix() -> String {
    let now = laravel::now().timestamp();
    format!("{}{}", now.as_second(), now.subsec_nanosecond())
}

async fn create_user(prefix: &str) -> User {
    let username = format!("{prefix}-{}", unique_suffix());
    let email = format!("{username}@example.com");
    let password = laravel::hash::make("secret-password").await.unwrap();
    laravel::model::create!(User {
        username,
        email,
        password,
        bio: Some("Old bio".to_owned()),
        image: Some("https://example.com/old.png".to_owned()),
    })
    .await
    .unwrap()
}

async fn delete_user(id: i64) {
    db::query!("delete from users where id = {id}")
        .delete()
        .await
        .unwrap();
}

async fn stored(id: i64) -> User {
    User::query()
        .filter(User::id.eq(id))
        .first()
        .await
        .unwrap()
        .expect("the user is stored")
}

fn bearer(user: &User) -> String {
    format!("Token {}", issue_token(user.id).unwrap())
}

#[laravel::test(app = create)]
async fn updates_only_the_sent_fields_and_answers_a_fresh_token(app: Application) {
    let user = create_user("futago.update").await;

    let response = app
        .put("/api/user")
        .header("Authorization", bearer(&user))
        .json(json!({ "user": {
            "bio": "  New bio ",
            "image": "http://[2001:db8::1]/a.png",
            "username": user.username,
            "email": user.email,
        } }))
        .await;
    response.assert_ok();

    let body = response.json();
    assert_eq!(body.as_object().unwrap().len(), 1);
    let resource = body["user"].as_object().expect("a user resource");
    assert_eq!(
        resource.keys().collect::<Vec<_>>(),
        ["username", "bio", "image", "email", "token"]
    );
    assert_eq!(resource["username"], json!(user.username));
    assert_eq!(resource["email"], json!(user.email));
    assert_eq!(resource["bio"], json!("New bio"));
    assert_eq!(resource["image"], json!("http://[2001:db8::1]/a.png"));
    let row = stored(user.id).await;
    assert_eq!(row.bio.as_deref(), Some("New bio"));
    assert_eq!(row.image.as_deref(), Some("http://[2001:db8::1]/a.png"));

    // The returned token is signed for the same user.
    let token = resource["token"]
        .as_str()
        .expect("a string token")
        .to_owned();
    let new_username = format!("futago.renamed-{}", unique_suffix());
    let response = app
        .put("/api/user")
        .header("Authorization", format!("Token {token}"))
        .json(json!({ "user": { "username": new_username, "bio": null, "image": "" } }))
        .await;
    response.assert_ok();
    assert_eq!(
        response.json()["user"],
        json!({
            "username": new_username,
            "bio": null,
            "image": null,
            "email": user.email,
            "token": response.json()["user"]["token"],
        })
    );
    let row = stored(user.id).await;
    assert_eq!(row.username, new_username);
    assert_eq!(row.email, user.email);
    assert_eq!(row.bio, None);
    assert_eq!(row.image, None);

    delete_user(user.id).await;
}

#[laravel::test(app = create)]
async fn an_input_without_any_field_is_refused(app: Application) {
    let user = first_user().await;
    let expected = json!({
        "message": "The given data was invalid.",
        "errors": { "any": ["At least one field must be present."] },
    });

    for body in [
        json!({}),
        json!({ "user": {} }),
        json!({ "user": { "password": "new-password", "token": "x" } }),
        json!({ "user": "scalar" }),
        json!({ "user": ["a", "b"] }),
    ] {
        app.put("/api/user")
            .header("Authorization", bearer(&user))
            .json(body)
            .await
            .assert_status(422)
            .assert_exact_json(expected.clone());
    }
}

#[laravel::test(app = create)]
async fn sent_fields_are_validated(app: Application) {
    let user = first_user().await;

    app.put("/api/user")
        .header("Authorization", bearer(&user))
        .json(json!({ "user": {
            "username": "user n@me",
            "email": "not an email",
            "bio": 123,
            "image": "not a url",
        } }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The username format is invalid. (and 3 more errors)",
            "errors": {
                "username": ["The username format is invalid."],
                "email": ["The email must be a valid email address."],
                "bio": ["The bio must be a string."],
                "image": ["The image must be a valid URL."],
            },
        }));

    app.put("/api/user")
        .header("Authorization", bearer(&user))
        .json(json!({ "user": {
            "username": null,
            "email": "",
            "image": ["https://example.com"],
        } }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The username must be a string. (and 5 more errors)",
            "errors": {
                "username": ["The username must be a string.", "The username format is invalid."],
                "email": ["The email must be a string.", "The email must be a valid email address."],
                "image": ["The image must be a string.", "The image must be a valid URL."],
            },
        }));

    let long = "a".repeat(256);
    app.put("/api/user")
        .header("Authorization", bearer(&user))
        .json(json!({ "user": { "username": long, "image": "unknown://example.com" } }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The username must not be greater than 255 characters. (and 1 more error)",
            "errors": {
                "username": ["The username must not be greater than 255 characters."],
                "image": ["The image must be a valid URL."],
            },
        }));
}

#[laravel::test(app = create)]
async fn username_and_email_must_be_unique_among_other_users(app: Application) {
    let other = first_user().await;
    let user = create_user("futago.unique").await;
    assert_ne!(user.id, other.id);

    app.put("/api/user")
        .header("Authorization", bearer(&user))
        .json(json!({ "user": { "username": other.username, "email": other.email } }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The username has already been taken. (and 1 more error)",
            "errors": {
                "username": ["The username has already been taken."],
                "email": ["The email has already been taken."],
            },
        }));
    assert_eq!(stored(user.id).await.username, user.username);

    delete_user(user.id).await;
}

#[laravel::test(app = create)]
async fn guests_and_invalid_tokens_cannot_update(app: Application) {
    let unauthenticated = json!({ "message": "Unauthenticated." });

    app.put("/api/user")
        .header("Accept", "application/json")
        .json(json!({ "user": { "bio": "x" } }))
        .await
        .assert_status(401)
        .assert_exact_json(unauthenticated.clone());

    app.put("/api/user")
        .header("Accept", "application/json")
        .header("Authorization", "Token not-a-valid-jwt")
        .json(json!({}))
        .await
        .assert_status(401)
        .assert_exact_json(unauthenticated);
}

#[laravel::test(app = create)]
async fn valid_urls_follow_laravels_pattern(app: Application) {
    let user = create_user("futago.url").await;

    for url in [
        "https://example.com/avatar.png",
        "http://user:pass@sub.example.co.uk:8080/a/b?x=1&y[]=2#top",
        "HTTPS://EXAMPLE.COM",
        "ftp://127.0.0.1/file",
        "https://exämple.com/äbc",
        "http://localhost",
    ] {
        let response = app
            .put("/api/user")
            .header("Authorization", bearer(&user))
            .json(json!({ "user": { "image": url } }))
            .await;
        response.assert_ok();
        assert_eq!(response.json()["user"]["image"], Value::from(url));
    }

    for url in [
        "example.com",
        "//example.com",
        "http://",
        "http://example.com/a b",
    ] {
        app.put("/api/user")
            .header("Authorization", bearer(&user))
            .json(json!({ "user": { "image": url } }))
            .await
            .assert_status(422)
            .assert_invalid(&["image"]);
    }

    delete_user(user.id).await;
}
