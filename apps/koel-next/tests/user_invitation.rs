use laravel::db::{self, values};
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};

const TOKEN: &str = "6c2b4a10-8a63-4c1e-9a3e-0e8f3b8c1d2e";

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

fn days_ago(days: i64) -> Timestamp {
    laravel::now().checked_sub(days.days()).unwrap().timestamp()
}

async fn seed_prospect(invited_at: Timestamp) {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    db::table("users")
        .insert(values! {
            id: 2,
            name: "",
            email: "invitee@koel.test",
            password: "",
            avatar: "https://cdn.koel.test/avatars/invitee.png",
            public_id: "0b6c7e43-2f1a-4b8e-9d55-1a2b3c4d5e6f",
            organization_id: "01jf0000000000000000000000",
            invitation_token: TOKEN,
            invited_at: invited_at,
        })
        .await
        .unwrap();
}

#[laravel::test(app = create)]
async fn get_without_a_token_answers_phps_validation_error(app: Application) {
    let response = app
        .get("/api/invitations")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", "Bearer 1|futago-1")
        .await;

    response
        .assert_status(422)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-invitations/req-17d028d9d010b850.json.body"),
    );
}

#[laravel::test(app = create)]
async fn head_without_a_token_answers_422_with_an_empty_body(app: Application) {
    let response = app
        .request(
            "HEAD".parse().expect("HEAD is a method"),
            "/api/invitations",
        )
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", "Bearer 1|futago-1")
        .await;

    response.assert_status(422);
    assert_eq!(
        response.text(),
        include_str!("php/get-api-invitations/req-04c8080961cbd552.json.body"),
    );
}

#[laravel::test(app = create)]
async fn an_array_token_is_not_a_string(app: Application) {
    let response = app
        .get("/api/invitations?token[]=abc")
        .header("Host", "127.0.0.1:8001")
        .await;

    response.assert_status(422);
    assert_eq!(
        response.text(),
        r#"{"message":"The token must be a string.","errors":{"token":["The token must be a string."]}}"#,
    );
}

#[laravel::test(app = create)]
async fn a_valid_token_answers_the_user_prospect_resource(app: Application) {
    seed_prospect(days_ago(6)).await;

    let response = app
        .get(&format!("/api/invitations?token={TOKEN}"))
        .header("Host", "127.0.0.1:8001")
        .await;

    response
        .assert_status(200)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        r#"{"type":"users","id":"0b6c7e43-2f1a-4b8e-9d55-1a2b3c4d5e6f","name":"","email":"invitee@koel.test","avatar":"https:\/\/cdn.koel.test\/avatars\/invitee.png","role":"user","is_prospect":true}"#,
    );
}

#[laravel::test(app = create)]
async fn an_expired_invitation_answers_404(app: Application) {
    seed_prospect(days_ago(8)).await;

    let response = app
        .get(&format!("/api/invitations?token={TOKEN}"))
        .header("Host", "127.0.0.1:8001")
        .await;

    response.assert_status(404);
    assert_eq!(
        response.text(),
        r#"{"message":"The invitation token is invalid."}"#,
    );
}

#[laravel::test(app = create)]
async fn an_unknown_token_answers_404(app: Application) {
    seed_prospect(days_ago(1)).await;

    app.get("/api/invitations?token=unknown")
        .header("Host", "127.0.0.1:8001")
        .await
        .assert_status(404);
}
