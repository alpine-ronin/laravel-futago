use laravel::db::{self, values};
use laravel::testing::prelude::*;

/// `printf 'v1.1.1700000000' | openssl dgst -sha256 -hmac secret`, accepted with a long max age.
const SIGNED_USER_1: &str =
    "v1.1.1700000000.23c666bffe3fc56aa87e33775011c98f64a7c8d838292c02ad9d3c8c39852bd9";

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            (
                "APP_KEY",
                "base64:NObpYeJPZGYzFbO6ACVLDgnCiyMjW6xEnE2PpoezaOg=",
            ),
            ("FUTAGO_IDENTITY_SECRET", "secret"),
            ("FUTAGO_IDENTITY_MAX_AGE", "4000000000"),
        ])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

/// The admin the PHP probe signs in as, with Koel's default admin role and permissions.
async fn seed_admin() {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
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
            organization_id: "01jf0000000000000000000000",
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
}

#[laravel::test(app = create)]
async fn me_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app.get("/api/me").header("Host", "127.0.0.1:8014").await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-me/req-613b5dc8ef1c1c3e.json.body"),
    );
}

#[laravel::test(app = create)]
async fn me_answers_a_forged_identity_as_a_guest(app: Application) {
    seed_admin().await;

    app.get("/api/me")
        .header("Host", "127.0.0.1:8014")
        .header(
            "X-Futago-Identity",
            SIGNED_USER_1.replacen("v1.1.", "v1.2.", 1),
        )
        .await
        .assert_status(401);
}

#[laravel::test(app = create)]
async fn me_answers_a_signed_identity_without_a_user_as_a_guest(app: Application) {
    app.get("/api/me")
        .header("Host", "127.0.0.1:8014")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await
        .assert_status(401);
}

#[laravel::test(app = create)]
async fn me_answers_the_signed_in_user_with_phps_user_resource(app: Application) {
    seed_admin().await;

    let response = app
        .get("/api/me")
        .header("Host", "127.0.0.1:8014")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await;

    response
        .assert_ok()
        .assert_header("content-type", "application/json");
    futago_laravel::php_page::assert_same(
        &response.text(),
        include_str!("php/get-api-me/req-e4a121d3e79a7e58.json.body"),
    );
}
