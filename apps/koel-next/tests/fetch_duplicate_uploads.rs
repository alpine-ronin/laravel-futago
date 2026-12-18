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

async fn seed_upload(
    id: &str,
    user_id: i64,
    song_id: Option<&str>,
    location: &str,
    file_name: Option<&str>,
) {
    let created_at: laravel::time::Timestamp = "2024-05-06T07:08:09Z".parse().unwrap();
    db::query!(
        "INSERT INTO duplicate_uploads (id, user_id, existing_song_id, location, storage, file_name, created_at, updated_at) \
         VALUES (CAST({id} AS uuid), {user_id}, {song_id}, {location}, 'local', {file_name}, {created_at}, {created_at})"
    )
    .insert()
    .await
    .unwrap();
}

#[laravel::test(app = create)]
async fn index_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .get("/api/duplicate-uploads")
        .header("Host", "127.0.0.1:8001")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-duplicate-uploads/req-a06148101474a80e.json.body"),
    );
}

#[laravel::test(app = create)]
async fn index_answers_a_forged_token_as_a_guest(app: Application) {
    seed_users().await;

    app.get("/api/duplicate-uploads")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create)]
async fn index_answers_a_user_without_duplicate_uploads_with_phps_empty_collection(
    app: Application,
) {
    seed_users().await;

    let response = app
        .get("/api/duplicate-uploads")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_ok()
        .assert_header("content-type", "application/json");
    futago_laravel::php_page::assert_same(
        &response.text(),
        include_str!("php/get-api-duplicate-uploads/req-29b835e5c40c5cc8.json.body"),
    );
}

#[laravel::test(app = create)]
async fn index_lists_only_the_users_uploads_as_duplicate_upload_resources(app: Application) {
    seed_users().await;
    db::table("songs")
        .insert(values! {
            id: "song-1",
            title: "Café/Night",
            length: 1.5,
            lyrics: "",
            path: "/music/cafe.mp3",
            mtime: 0,
            artist_name: "Zoë",
        })
        .await
        .unwrap();
    seed_upload(
        "0193a1b2-0000-7000-8000-000000000001",
        1,
        Some("song-1"),
        "/tmp/uploads/ignored.mp3",
        Some("café.mp3"),
    )
    .await;
    seed_upload(
        "0193a1b2-0000-7000-8000-000000000002",
        2,
        Some("song-1"),
        "/tmp/uploads/other.mp3",
        None,
    )
    .await;
    seed_upload(
        "0193a1b2-0000-7000-8000-000000000003",
        1,
        None,
        "/tmp/uploads/from-location.mp3/",
        None,
    )
    .await;

    let response = app
        .get("/api/duplicate-uploads")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response.assert_ok();
    assert_eq!(
        response.text(),
        concat!(
            r#"[{"type":"duplicate-uploads","id":"0193a1b2-0000-7000-8000-000000000001","#,
            r#""song_title":"Caf\u00e9\/Night","artist_name":"Zo\u00eb","filename":"caf\u00e9.mp3","#,
            r#""created_at":"2024-05-06T07:08:09.000000Z"},"#,
            r#"{"type":"duplicate-uploads","id":"0193a1b2-0000-7000-8000-000000000003","#,
            r#""song_title":null,"artist_name":null,"filename":"from-location.mp3","#,
            r#""created_at":"2024-05-06T07:08:09.000000Z"}]"#,
        ),
    );
}
