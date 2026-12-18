use laravel::db::{self, values};
use laravel::testing::prelude::*;

/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";

/// User 2's Sanctum token, as `app::testing::seed_sanctum_token(2)` stores it.
const TOKEN_USER_2: &str = "Bearer 2|futago-2";

const ORGANIZATION_ID: &str = "01jf0000000000000000000000";

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([(
            "APP_KEY",
            "base64:NObpYeJPZGYzFbO6ACVLDgnCiyMjW6xEnE2PpoezaOg=",
        )])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

/// The admin the PHP probe signs in as, with Koel's default admin role and permissions.
async fn seed_admin() {
    db::table("organizations")
        .insert(values! { id: ORGANIZATION_ID, name: "Koel" })
        .await
        .unwrap();
    let lastfm_session_key = laravel::crypt::encrypt_string("18pyrbgDZNgC7gwL").unwrap();
    let preferences = format!(r#"{{"lastfm_session_key":"{lastfm_session_key}"}}"#);
    db::table("users")
        .insert(values! {
            id: 1,
            name: "Flavio Raynor",
            email: "admin@koel.test",
            password: "$2y$12$2s1oJ0j7mEJbYcUtl3ZQnuqXvUnVf1GXXl7b0kF0CTGh2Y8hHd9vK",
            preferences: preferences,
            public_id: "81c923bc-f3c1-4bf3-b0d4-85d5b015a22a",
            organization_id: ORGANIZATION_ID,
            subsonic_api_key: laravel::crypt::encrypt_string("b308bd03-b473-4c8c-b5ae-c44e25fbc4d4").unwrap(),
        })
        .await
        .unwrap();
    db::table("roles")
        .insert(values! { id: 1, name: "admin", guard_name: "web" })
        .await
        .unwrap();
    db::table("permissions")
        .insert([
            values! { id: 1, name: "manage settings", guard_name: "web" },
            values! { id: 2, name: "manage users", guard_name: "web" },
            values! { id: 3, name: "manage songs", guard_name: "web" },
            values! { id: 4, name: "manage radio stations", guard_name: "web" },
            values! { id: 5, name: "manage podcasts", guard_name: "web" },
        ])
        .await
        .unwrap();
    db::table("role_has_permissions")
        .insert([
            values! { permission_id: 5, role_id: 1 },
            values! { permission_id: 3, role_id: 1 },
            values! { permission_id: 1, role_id: 1 },
            values! { permission_id: 4, role_id: 1 },
            values! { permission_id: 2, role_id: 1 },
        ])
        .await
        .unwrap();
    db::table("model_has_roles")
        .insert(values! { role_id: 1, model_type: "App\\Models\\User", model_id: 1 })
        .await
        .unwrap();
    app::testing::seed_sanctum_token(1).await.unwrap();
}

/// The other users of the probe's organization, without a role.
async fn seed_other_users() {
    for (id, public_id, name, email) in [
        (
            2,
            "7db09abf-3e1b-435d-a0a1-0d29ac464290",
            "Dr. Glen Torp",
            "lacy.schneider@example.com",
        ),
        (
            3,
            "bc1bf534-2492-48cc-9bd5-c327a9d6505c",
            "Martine Zulauf",
            "gsatterfield@example.net",
        ),
        (
            4,
            "0ef894de-164d-4419-8f1f-722315396611",
            "Reed Daniel",
            "torp.delphine@example.net",
        ),
        (
            5,
            "a1aaa6a3-b4d0-4d52-a7ec-c7107c58ca87",
            "Prof. Johnpaul Greenfelder Sr.",
            "ava.collins@example.com",
        ),
        (
            6,
            "f0f12a98-4330-45b4-bfa8-1e9ec461e670",
            "Koel",
            "23c130f7@demo.koel.dev",
        ),
    ] {
        db::table("users")
            .insert(values! {
                id: id,
                name: name,
                email: email,
                password: "$2y$12$2s1oJ0j7mEJbYcUtl3ZQnuqXvUnVf1GXXl7b0kF0CTGh2Y8hHd9vK",
                public_id: public_id,
                organization_id: ORGANIZATION_ID,
            })
            .await
            .unwrap();
    }
}

#[laravel::test(app = create)]
async fn users_answer_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app.get("/api/user").header("Host", "127.0.0.1:8001").await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-user/req-e4a2c878e974b0a2.json.body"),
    );
}

#[laravel::test(app = create)]
async fn users_answer_a_forged_token_as_a_guest(app: Application) {
    seed_admin().await;

    app.get("/api/user")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create)]
async fn users_refuse_a_user_who_cannot_manage_users(app: Application) {
    seed_admin().await;
    seed_other_users().await;
    app::testing::seed_sanctum_token(2).await.unwrap();

    let response = app
        .get("/api/user")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_2)
        .await;

    response.assert_status(403);
    assert_eq!(
        response.text(),
        r#"{"message":"This action is unauthorized."}"#
    );
}

#[laravel::test(app = create)]
async fn users_list_the_organizations_users_with_phps_user_resources(app: Application) {
    seed_admin().await;
    seed_other_users().await;
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000001", name: "Other" })
        .await
        .unwrap();
    db::table("users")
        .insert(values! {
            id: 7,
            name: "Outsider",
            email: "outsider@example.com",
            public_id: "00000000-0000-0000-0000-000000000007",
            organization_id: "01jf0000000000000000000001",
        })
        .await
        .unwrap();

    let response = app
        .get("/api/user")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_ok()
        .assert_header("content-type", "application/json");
    futago_laravel::php_page::assert_same(
        &response.text(),
        include_str!("php/get-api-user/req-a90cd77c0e248964.json.body"),
    );
}

#[laravel::test(app = create)]
async fn users_index_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app.get("/api/users").header("Host", "127.0.0.1:8001").await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-users/req-649cb40d52d2871e.json.body"),
    );
}

#[laravel::test(app = create)]
async fn users_index_lists_the_organizations_users_with_phps_user_resources(app: Application) {
    seed_admin().await;
    seed_other_users().await;

    let response = app
        .get("/api/users")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_ok()
        .assert_header("content-type", "application/json");
    futago_laravel::php_page::assert_same(
        &response.text(),
        include_str!("php/get-api-users/req-1010096e7f422338.json.body"),
    );
}
