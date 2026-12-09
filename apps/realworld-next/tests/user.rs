use app::http::guards::issue_token;
use app::models::User;
use laravel::testing::prelude::*;
use serde_json::json;

// No migrations: DATABASE_URL already holds the PHP app's schema and seed, so these tests only read.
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
