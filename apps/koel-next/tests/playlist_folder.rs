use laravel::db::{self, values};
use laravel::testing::prelude::*;

/// `printf 'v1.1.1700000000' | openssl dgst -sha256 -hmac secret`, accepted with a long max age.
const SIGNED_USER_1: &str =
    "v1.1.1700000000.23c666bffe3fc56aa87e33775011c98f64a7c8d838292c02ad9d3c8c39852bd9";

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("FUTAGO_IDENTITY_SECRET", "secret"),
            ("FUTAGO_IDENTITY_MAX_AGE", "4000000000"),
        ])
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
}

#[laravel::test(app = create)]
async fn index_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .get("/api/playlist-folders")
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-playlist-folders/req-f5779e6c9257674a.json.body"),
    );
}

#[laravel::test(app = create)]
async fn index_answers_a_forged_identity_as_a_guest(app: Application) {
    seed_users().await;

    app.get("/api/playlist-folders")
        .header("Host", "127.0.0.1:8014")
        .header(
            "X-Futago-Identity",
            SIGNED_USER_1.replacen("v1.1.", "v1.2.", 1),
        )
        .await
        .assert_status(401);
}

#[laravel::test(app = create)]
async fn index_answers_a_signed_identity_without_a_user_as_a_guest(app: Application) {
    app.get("/api/playlist-folders")
        .header("Host", "127.0.0.1:8014")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await
        .assert_status(401);
}

#[laravel::test(app = create)]
async fn index_answers_a_user_without_folders_with_phps_empty_collection(app: Application) {
    seed_users().await;

    let response = app
        .get("/api/playlist-folders")
        .header("Host", "127.0.0.1:8014")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await;

    response
        .assert_ok()
        .assert_header("content-type", "application/json");
    futago_laravel::php_page::assert_same(
        &response.text(),
        include_str!("php/get-api-playlist-folders/req-6fae39cef12c7d4c.json.body"),
    );
}

#[laravel::test(app = create)]
async fn index_lists_only_the_users_folders_as_playlist_folder_resources(app: Application) {
    seed_users().await;
    let created_at: laravel::time::Timestamp = "2024-05-06T07:08:09Z".parse().unwrap();
    db::table("playlist_folders")
        .insert([
            values! {
                id: "0b9d7a3e-1c1f-4f1e-8a51-6f1f4b7c2d01",
                name: "Rock/Metal é",
                user_id: 1,
                created_at: created_at,
                updated_at: created_at,
            },
            values! {
                id: "0b9d7a3e-1c1f-4f1e-8a51-6f1f4b7c2d02",
                name: "Other's",
                user_id: 2,
                created_at: created_at,
                updated_at: created_at,
            },
        ])
        .await
        .unwrap();
    db::table("playlist_folders")
        .insert(values! {
            id: "0b9d7a3e-1c1f-4f1e-8a51-6f1f4b7c2d03",
            name: "Nested",
            user_id: 1,
            parent_id: "0b9d7a3e-1c1f-4f1e-8a51-6f1f4b7c2d01",
        })
        .await
        .unwrap();

    let response = app
        .get("/api/playlist-folders")
        .header("Host", "127.0.0.1:8014")
        .header("X-Futago-Identity", SIGNED_USER_1)
        .await;

    response.assert_ok();
    assert_eq!(
        response.text(),
        concat!(
            r#"[{"type":"playlist-folders","id":"0b9d7a3e-1c1f-4f1e-8a51-6f1f4b7c2d01","#,
            r#""name":"Rock\/Metal \u00e9","parent_id":null,"user_id":1,"#,
            r#""created_at":"2024-05-06T07:08:09.000000Z"},"#,
            r#"{"type":"playlist-folders","id":"0b9d7a3e-1c1f-4f1e-8a51-6f1f4b7c2d03","#,
            r#""name":"Nested","parent_id":"0b9d7a3e-1c1f-4f1e-8a51-6f1f4b7c2d01","user_id":1,"#,
            r#""created_at":null}]"#,
        ),
    );
}
