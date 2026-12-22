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
async fn index_answers_a_forged_token_as_a_guest(app: Application) {
    seed_users().await;

    app.get("/api/playlist-folders")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create)]
async fn index_answers_a_token_without_a_user_as_a_guest(app: Application) {
    app::testing::seed_sanctum_token(1).await.unwrap();

    app.get("/api/playlist-folders")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(401);
}

#[laravel::test(app = create)]
async fn index_answers_a_user_without_folders_with_phps_empty_collection(app: Application) {
    seed_users().await;

    let response = app
        .get("/api/playlist-folders")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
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
        .header("Authorization", TOKEN_USER_1)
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

const FOLDER: &str = "0b9d7a3e-1c1f-4f1e-8a51-6f1f4b7c2d01";
const CHILD: &str = "0b9d7a3e-1c1f-4f1e-8a51-6f1f4b7c2d02";
const GRANDCHILD: &str = "0b9d7a3e-1c1f-4f1e-8a51-6f1f4b7c2d03";
const OTHERS_FOLDER: &str = "0b9d7a3e-1c1f-4f1e-8a51-6f1f4b7c2d04";
const DIRECT_PLAYLIST: &str = "5c0e8f52-7a36-4d0b-9b0e-2f7f3f1a6e01";
const CHILD_PLAYLIST: &str = "5c0e8f52-7a36-4d0b-9b0e-2f7f3f1a6e02";

/// User 1's folder, child and grandchild, a playlist in each of the first two, and user 2's folder.
async fn seed_folder_tree() {
    for (id, name, user_id, parent_id) in [
        (FOLDER, "Rock/Metal é", 1, None),
        (CHILD, "Child", 1, Some(FOLDER)),
        (GRANDCHILD, "Grandchild", 1, Some(CHILD)),
        (OTHERS_FOLDER, "Other's", 2, None),
    ] {
        db::table("playlist_folders")
            .insert(values! { id: id, name: name, user_id: user_id, parent_id: parent_id })
            .await
            .unwrap();
    }
    for (playlist_id, folder_id) in [(DIRECT_PLAYLIST, FOLDER), (CHILD_PLAYLIST, CHILD)] {
        db::table("playlists")
            .insert(values! { id: playlist_id, name: "Playlist" })
            .await
            .unwrap();
        db::table("playlist_playlist_folder")
            .insert(values! { folder_id: folder_id, playlist_id: playlist_id })
            .await
            .unwrap();
    }
}

/// Every folder as `<id> <parent id>`.
async fn folder_tree() -> Vec<String> {
    db::query!("SELECT id || ' ' || COALESCE(parent_id, '-') FROM playlist_folders ORDER BY id")
        .select_as::<String>()
        .await
        .unwrap()
}

#[laravel::test(app = create)]
async fn destroy_deletes_only_the_folder_and_audits_it(app: Application) {
    seed_users().await;
    seed_folder_tree().await;

    let response = app
        .delete(format!("/api/playlist-folders/{FOLDER}"))
        .header("Host", "127.0.0.1:8014")
        .header("User-Agent", "Futago")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response.assert_status(204);
    assert_eq!(response.text(), "");
    assert_eq!(
        folder_tree().await,
        [
            format!("{CHILD} -"),
            format!("{GRANDCHILD} {CHILD}"),
            format!("{OTHERS_FOLDER} -"),
        ],
    );
    let playlists = db::query!("SELECT id FROM playlists ORDER BY id")
        .select_as::<String>()
        .await
        .unwrap();
    assert_eq!(playlists, [DIRECT_PLAYLIST, CHILD_PLAYLIST]);
    let attached =
        db::query!("SELECT folder_id || ' ' || playlist_id FROM playlist_playlist_folder")
            .select_as::<String>()
            .await
            .unwrap();
    assert_eq!(attached, [format!("{CHILD} {CHILD_PLAYLIST}")]);

    let audits = db::query!(
        "SELECT concat_ws(' ', event, auditable_type, auditable_id, user_type, user_id, url, \
         user_agent, new_values, old_values) FROM audits"
    )
    .select_as::<String>()
    .await
    .unwrap();
    assert_eq!(
        audits,
        [format!(
            "deleted App\\Models\\PlaylistFolder {FOLDER} App\\Models\\User 1 \
             http://127.0.0.1:8014/api/playlist-folders/{FOLDER} Futago [] {}",
            r#"{"id":"0b9d7a3e-1c1f-4f1e-8a51-6f1f4b7c2d01","name":"Rock\/Metal \u00e9","user_id":1,"parent_id":null}"#,
        )],
    );
}

#[laravel::test(app = create)]
async fn destroy_refuses_another_users_folder(app: Application) {
    seed_users().await;
    seed_folder_tree().await;

    let response = app
        .delete(format!("/api/playlist-folders/{OTHERS_FOLDER}"))
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_status(403)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        "{\n    \"message\": \"This action is unauthorized.\"\n}",
    );
    assert_eq!(folder_tree().await.len(), 4);
    let audits = db::query!("SELECT event FROM audits")
        .select_as::<String>()
        .await
        .unwrap();
    assert!(audits.is_empty());
}

#[laravel::test(app = create)]
async fn destroy_answers_a_missing_folder_with_the_model_not_found_404(app: Application) {
    seed_users().await;

    for id in [FOLDER, "99999999"] {
        let response = app
            .delete(format!("/api/playlist-folders/{id}"))
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .await;

        response
            .assert_status(404)
            .assert_header("content-type", "application/json");
        assert_eq!(
            response.text(),
            format!(
                "{{\n    \"message\": \"No query results for model \
                 [App\\\\Models\\\\PlaylistFolder] {id}\"\n}}"
            ),
        );
    }
}

#[laravel::test(app = create)]
async fn destroy_answers_a_guest_or_a_forged_token_with_401(app: Application) {
    seed_users().await;
    seed_folder_tree().await;
    let url = format!("/api/playlist-folders/{FOLDER}");

    let guest = app.delete(&url).header("Host", "127.0.0.1:8014").await;
    let forged = app
        .delete(&url)
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", "Bearer 1|futago-2")
        .await;

    for response in [guest, forged] {
        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert_eq!(folder_tree().await.len(), 4);
}
