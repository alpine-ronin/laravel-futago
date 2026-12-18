use laravel::db::{self, values};
use laravel::testing::prelude::*;
use serde_json::Value;

/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";
const PHP_OPTIONS: &str =
    include_str!("php/get-api-me-passkeys-confirmation-options/req-c953674d13125444.json.body");

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("APP_URL", "http://127.0.0.1:8001")
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

async fn seed_users() {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    db::table("users")
        .insert([
            values! {
                id: 1,
                name: "Flavio Raynor",
                email: "admin@koel.test",
                password: "$2y$12$2s1oJ0j7mEJbYcUtl3ZQnuqXvUnVf1GXXl7b0kF0CTGh2Y8hHd9vK",
                public_id: "81c923bc-f3c1-4bf3-b0d4-85d5b015a22a",
                organization_id: "01jf0000000000000000000000",
            },
            values! {
                id: 2,
                name: "Other",
                email: "other@koel.test",
                password: "$2y$12$2s1oJ0j7mEJbYcUtl3ZQnuqXvUnVf1GXXl7b0kF0CTGh2Y8hHd9vK",
                public_id: "f2b0e9a4-5a0c-4b1e-9d4c-1c0f6b8a7e21",
                organization_id: "01jf0000000000000000000000",
            },
        ])
        .await
        .unwrap();
    app::testing::seed_sanctum_token(1).await.unwrap();
}

async fn seed_passkey(id: i64, user_id: i64, credential_id: &str) {
    let created_at: laravel::time::Timestamp = "2024-05-06T07:08:09Z".parse().unwrap();
    let name = format!("Passkey {id}");
    let credential = "{}";
    db::query!(
        "INSERT INTO passkeys (id, user_id, name, credential_id, credential, created_at, updated_at) \
         VALUES ({id}, {user_id}, {name}, {credential_id}, CAST({credential} AS json), {created_at}, {created_at})"
    )
    .insert()
    .await
    .unwrap();
}

/// The challenge is `random_bytes(32)` in PHP too: checks it is 32 bytes in unpadded base64url,
/// then puts PHP's own challenge in its place so the rest of the body compares byte for byte.
fn with_phps_challenge(body: &str) -> String {
    let challenge = |body: &str| -> String {
        let options: Value = serde_json::from_str(body).unwrap();
        options["challenge"].as_str().unwrap().to_owned()
    };
    let ours = challenge(body);
    assert_eq!(ours.len(), 43, "{ours}");
    assert!(
        ours.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'),
        "{ours}"
    );
    body.replacen(&ours, &challenge(PHP_OPTIONS), 1)
}

#[laravel::test(app = create)]
async fn show_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .get("/api/me/passkeys/confirmation-options")
        .header("Host", "127.0.0.1:8001")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-me-passkeys-confirmation-options/req-849bc3a1eb8ddb02.json.body"),
    );
}

#[laravel::test(app = create)]
async fn show_answers_a_forged_token_as_a_guest(app: Application) {
    seed_users().await;

    app.get("/api/me/passkeys/confirmation-options")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create)]
async fn show_answers_a_user_without_passkeys_with_phps_options(app: Application) {
    seed_users().await;

    let response = app
        .get("/api/me/passkeys/confirmation-options")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_ok()
        .assert_header("content-type", "application/json");
    futago_laravel::php_page::assert_same(&with_phps_challenge(&response.text()), PHP_OPTIONS);
}

#[laravel::test(app = create)]
async fn show_gives_a_fresh_challenge_each_time(app: Application) {
    seed_users().await;

    let mut challenges = Vec::new();
    for _ in 0..2 {
        let response = app
            .get("/api/me/passkeys/confirmation-options")
            .header("Host", "127.0.0.1:8001")
            .header("Authorization", TOKEN_USER_1)
            .await;
        let options: Value = serde_json::from_str(&response.text()).unwrap();
        challenges.push(options["challenge"].as_str().unwrap().to_owned());
    }

    assert_ne!(challenges[0], challenges[1]);
}

#[laravel::test(app = create)]
async fn show_allows_only_the_users_passkeys(app: Application) {
    seed_users().await;
    seed_passkey(1, 1, "AQIDBA").await;
    seed_passkey(2, 2, "BQYHCA").await;
    seed_passkey(3, 1, "_-8").await;

    let response = app
        .get("/api/me/passkeys/confirmation-options")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response.assert_ok();
    futago_laravel::php_page::assert_same(
        &with_phps_challenge(&response.text()),
        &PHP_OPTIONS.replace(
            r#""allowCredentials":[]"#,
            r#""allowCredentials":[{"type":"public-key","id":"AQIDBA"},{"type":"public-key","id":"_-8"}]"#,
        ),
    );
}
