use laravel::db::{self, values};
use laravel::testing::prelude::*;

/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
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

async fn seed_passkey(id: i64, user_id: i64, name: &str, credential: &str, used: bool) {
    let credential_id = format!("credential-{id}");
    let created_at: laravel::time::Timestamp = "2024-05-06T07:08:09Z".parse().unwrap();
    let last_used_at = used.then(|| {
        "2024-06-07T08:09:10Z"
            .parse::<laravel::time::Timestamp>()
            .unwrap()
    });
    db::query!(
        "INSERT INTO passkeys (id, user_id, name, credential_id, credential, last_used_at, created_at, updated_at) \
         VALUES ({id}, {user_id}, {name}, {credential_id}, CAST({credential} AS json), {last_used_at}, {created_at}, {created_at})"
    )
    .insert()
    .await
    .unwrap();
}

#[laravel::test(app = create)]
async fn index_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .get("/api/me/passkeys")
        .header("Host", "127.0.0.1:8001")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-me-passkeys/req-6771362f3378bb06.json.body"),
    );
}

#[laravel::test(app = create)]
async fn index_answers_a_forged_token_as_a_guest(app: Application) {
    seed_users().await;

    app.get("/api/me/passkeys")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create)]
async fn index_answers_a_user_without_passkeys_with_phps_empty_collection(app: Application) {
    seed_users().await;

    let response = app
        .get("/api/me/passkeys")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_ok()
        .assert_header("content-type", "application/json");
    futago_laravel::php_page::assert_same(
        &response.text(),
        include_str!("php/get-api-me-passkeys/req-cd5786d14117bf00.json.body"),
    );
}

#[laravel::test(app = create)]
async fn index_lists_only_the_users_passkeys_as_passkey_resources(app: Application) {
    seed_users().await;
    seed_passkey(
        1,
        1,
        "Mac/Book é",
        r#"{"aaguid":"891494da-2c90-4d31-a9cd-4eab0aed1309"}"#,
        true,
    )
    .await;
    seed_passkey(
        2,
        2,
        "Other's",
        r#"{"aaguid":"bada5566-a7aa-401f-bd96-45619a55120d"}"#,
        false,
    )
    .await;
    seed_passkey(
        3,
        1,
        "Unknown",
        r#"{"aaguid":"00000000-0000-0000-0000-000000000000"}"#,
        false,
    )
    .await;
    seed_passkey(4, 1, "Not a string", r#"{"aaguid":42}"#, false).await;

    let response = app
        .get("/api/me/passkeys")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response.assert_ok();
    assert_eq!(
        response.text(),
        concat!(
            r#"[{"type":"passkeys","id":1,"name":"Mac\/Book \u00e9","authenticator":"S\u00e9same","#,
            r#""last_used_at":"2024-06-07T08:09:10.000000Z","created_at":"2024-05-06T07:08:09.000000Z"},"#,
            r#"{"type":"passkeys","id":3,"name":"Unknown","authenticator":null,"#,
            r#""last_used_at":null,"created_at":"2024-05-06T07:08:09.000000Z"},"#,
            r#"{"type":"passkeys","id":4,"name":"Not a string","authenticator":null,"#,
            r#""last_used_at":null,"created_at":"2024-05-06T07:08:09.000000Z"}]"#,
        ),
    );
}

/// Passkeys 1 and 3 belong to user 1, passkey 2 to user 2.
async fn seed_passkeys() {
    for (id, user_id) in [(1, 1), (2, 2), (3, 1)] {
        seed_passkey(id, user_id, "MacBook", "{}", false).await;
    }
}

async fn passkey_ids() -> Vec<i64> {
    db::query!("SELECT id FROM passkeys ORDER BY id")
        .select_as::<i64>()
        .await
        .unwrap()
}

#[laravel::test(app = create)]
async fn destroy_answers_a_guest_or_a_forged_token_with_koels_unauthenticated_body(
    app: Application,
) {
    seed_users().await;
    seed_passkeys().await;

    for request in [
        app.delete("/api/me/passkeys/1"),
        app.delete("/api/me/passkeys/1")
            .header("Authorization", "Bearer 1|futago-2"),
        app.delete("/api/me/passkeys/99999999"),
        app.delete("/api/me/passkeys/abc"),
    ] {
        let response = request.header("Host", "127.0.0.1:8001").await;

        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert_eq!(passkey_ids().await, [1, 2, 3]);
}

#[laravel::test(app = create)]
async fn destroy_deletes_only_the_users_own_passkey(app: Application) {
    seed_users().await;
    seed_passkeys().await;

    let response = app
        .delete("/api/me/passkeys/1")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response.assert_status(204);
    assert_eq!(response.text(), "");
    assert_eq!(passkey_ids().await, [2, 3]);
}

#[laravel::test(app = create)]
async fn destroy_refuses_another_users_passkey(app: Application) {
    seed_users().await;
    seed_passkeys().await;

    let response = app
        .delete("/api/me/passkeys/2")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_status(403)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        "{\n    \"message\": \"This action is unauthorized.\"\n}",
    );
    assert_eq!(passkey_ids().await, [1, 2, 3]);
}

#[laravel::test(app = create)]
async fn destroy_answers_a_missing_passkey_with_the_model_not_found_404(app: Application) {
    seed_users().await;
    seed_passkeys().await;

    let response = app
        .delete("/api/me/passkeys/99999999")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_status(404)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        "{\n    \"message\": \"No query results for model [App\\\\Models\\\\Passkey] 99999999\"\n}",
    );
    assert_eq!(passkey_ids().await, [1, 2, 3]);
}

#[laravel::test(app = create)]
async fn destroy_answers_an_id_postgresql_refuses_with_a_server_error(app: Application) {
    seed_users().await;

    let response = app
        .delete("/api/me/passkeys/abc")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_status(500)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
}
