use laravel::db::{self, values};
use laravel::testing::prelude::*;

/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";
const HOST: &str = "127.0.0.1:8001";
const USER_1_PUBLIC_ID: &str = "81c923bc-f3c1-4bf3-b0d4-85d5b015a22a";
const USER_2_PUBLIC_ID: &str = "f2b0e9a4-5a0c-4b1e-9d4c-1c0f6b8a7e21";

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
                public_id: USER_1_PUBLIC_ID,
                organization_id: "01jf0000000000000000000000",
            },
            values! {
                id: 2,
                name: "Other",
                email: "other@koel.test",
                password: "$2y$12$2s1oJ0j7mEJbYcUtl3ZQnuqXvUnVf1GXXl7b0kF0CTGh2Y8hHd9vK",
                public_id: USER_2_PUBLIC_ID,
                organization_id: "01jf0000000000000000000000",
            },
        ])
        .await
        .unwrap();
    app::testing::seed_sanctum_token(1).await.unwrap();
}

async fn link_user(id: i64, playlist_id: &str, user_id: i64, role: &str) {
    db::table("playlist_user")
        .insert(values! { id: id, user_id: user_id, playlist_id: playlist_id, role: role })
        .await
        .unwrap();
}

#[laravel::test(app = create)]
async fn index_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app.get("/api/playlists").header("Host", HOST).await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-playlists/req-ba0d2c2fb05c7b1c.json.body"),
    );
}

#[laravel::test(app = create)]
async fn index_answers_a_forged_token_as_a_guest(app: Application) {
    seed_users().await;

    app.get("/api/playlists")
        .header("Host", HOST)
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create)]
async fn index_answers_the_users_playlist_as_php_does(app: Application) {
    seed_users().await;
    let created_at: laravel::time::Timestamp = "2026-12-17T16:10:12Z".parse().unwrap();
    db::table("playlists")
        .insert(values! {
            id: "01a284c4-b0fc-73fb-b95b-45a16e67e4a7",
            name: "Ms. Maybell Ritchie I",
            description: "March Hare. Alice was silent. The King and Queen of Hearts were seated on their slates, and then treading on her toes when they hit her; and the White Rabbit was still in sight, and no one to listen.",
            cover: "01ma2c9c7vjj5em3fp8t662ent.webp",
            created_at: created_at,
            updated_at: created_at,
        })
        .await
        .unwrap();
    link_user(1, "01a284c4-b0fc-73fb-b95b-45a16e67e4a7", 1, "owner").await;

    let response = app
        .get("/api/playlists")
        .header("Host", HOST)
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_ok()
        .assert_header("content-type", "application/json");
    futago_laravel::php_page::assert_same(
        &response.text(),
        include_str!("php/get-api-playlists/req-37cff34e99a181ee.json.body"),
    );
}

#[laravel::test(app = create)]
async fn index_answers_a_user_without_playlists_with_an_empty_list(app: Application) {
    seed_users().await;

    let response = app
        .get("/api/playlists")
        .header("Host", HOST)
        .header("Authorization", TOKEN_USER_1)
        .await;

    response.assert_ok();
    assert_eq!(response.text(), "[]");
}

#[laravel::test(app = create)]
async fn index_lists_only_owned_playlists_with_the_users_folder_and_smart_settings(
    app: Application,
) {
    seed_users().await;
    db::table("playlists")
        .insert(values! {
            id: "0a000000-0000-4000-8000-000000000001",
            name: "Smart é/",
            description: "",
            rules: r#"[{"id":"0b000000-0000-4000-8000-000000000001","rules":[{"id":"0c000000-0000-4000-8000-000000000001","model":"rating","operator":"isBetween","value":[1,"4"]}]}]"#,
            smart_limit: 20,
            smart_limit_unit: "songs",
            smart_order: "most_played",
        })
        .await
        .unwrap();
    db::table("playlists")
        .insert(values! {
            id: "0a000000-0000-4000-8000-000000000002",
            name: "Collaborated",
            description: "",
        })
        .await
        .unwrap();
    link_user(1, "0a000000-0000-4000-8000-000000000001", 1, "owner").await;
    link_user(2, "0a000000-0000-4000-8000-000000000002", 2, "owner").await;
    link_user(3, "0a000000-0000-4000-8000-000000000002", 1, "collaborator").await;
    db::table("playlist_folders")
        .insert([
            values! { id: "0d000000-0000-4000-8000-000000000001", name: "Mine", user_id: 1 },
            values! { id: "0d000000-0000-4000-8000-000000000002", name: "Theirs", user_id: 2 },
        ])
        .await
        .unwrap();
    db::table("playlist_playlist_folder")
        .insert([
            values! {
                folder_id: "0d000000-0000-4000-8000-000000000002",
                playlist_id: "0a000000-0000-4000-8000-000000000001",
            },
            values! {
                folder_id: "0d000000-0000-4000-8000-000000000001",
                playlist_id: "0a000000-0000-4000-8000-000000000001",
            },
        ])
        .await
        .unwrap();

    let response = app
        .get("/api/playlists")
        .header("Host", HOST)
        .header("Authorization", TOKEN_USER_1)
        .await;

    response.assert_ok();
    assert_eq!(
        response.text(),
        concat!(
            r#"[{"type":"playlists","id":"0a000000-0000-4000-8000-000000000001","#,
            r#""name":"Smart \u00e9\/","description":"","#,
            r#""folder_id":"0d000000-0000-4000-8000-000000000001","#,
            r#""user_id":"81c923bc-f3c1-4bf3-b0d4-85d5b015a22a","#,
            r#""owner_id":"81c923bc-f3c1-4bf3-b0d4-85d5b015a22a","#,
            r#""is_smart":true,"is_collaborative":false,"#,
            r#""rules":[{"id":"0b000000-0000-4000-8000-000000000001","rules":[{"#,
            r#""id":"0c000000-0000-4000-8000-000000000001","model":"rating","#,
            r#""operator":"isBetween","value":[1,"4"]}]}],"#,
            r#""limit":{"value":20,"unit":"songs"},"order":"most_played","#,
            r#""cover":null,"created_at":null,"permissions":{"edit":true,"delete":true}}]"#,
        ),
    );
}

#[laravel::test(app = create)]
async fn index_shows_invalid_rules_and_a_zero_limit_as_null(app: Application) {
    seed_users().await;
    db::table("playlists")
        .insert(values! {
            id: "0a000000-0000-4000-8000-000000000003",
            name: "Broken rules",
            description: "",
            rules: r#"[{"id":"not-a-uuid","rules":[]}]"#,
            smart_limit: 0,
            smart_limit_unit: "songs",
        })
        .await
        .unwrap();
    link_user(1, "0a000000-0000-4000-8000-000000000003", 1, "owner").await;

    let response = app
        .get("/api/playlists")
        .header("Host", HOST)
        .header("Authorization", TOKEN_USER_1)
        .await;

    response.assert_ok();
    assert_eq!(
        response.text(),
        concat!(
            r#"[{"type":"playlists","id":"0a000000-0000-4000-8000-000000000003","#,
            r#""name":"Broken rules","description":"","folder_id":null,"#,
            r#""user_id":"81c923bc-f3c1-4bf3-b0d4-85d5b015a22a","#,
            r#""owner_id":"81c923bc-f3c1-4bf3-b0d4-85d5b015a22a","#,
            r#""is_smart":false,"is_collaborative":false,"rules":null,"limit":null,"#,
            r#""order":null,"cover":null,"created_at":null,"#,
            r#""permissions":{"edit":true,"delete":true}}]"#,
        ),
    );
}

#[laravel::test(app = create)]
async fn index_fails_on_an_unknown_smart_order_as_the_enum_cast_does(app: Application) {
    seed_users().await;
    db::table("playlists")
        .insert(values! {
            id: "0a000000-0000-4000-8000-000000000001",
            name: "Unknown order",
            description: "",
            smart_order: "loudest",
        })
        .await
        .unwrap();
    link_user(1, "0a000000-0000-4000-8000-000000000001", 1, "owner").await;

    app.get("/api/playlists")
        .header("Host", HOST)
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(500);
}

const OWNED: &str = "0a000000-0000-4000-8000-000000000011";
const COLLABORATED: &str = "0a000000-0000-4000-8000-000000000012";
const OWNERLESS: &str = "0a000000-0000-4000-8000-000000000013";
const FOLDER: &str = "0d000000-0000-4000-8000-000000000011";
const COVER: &str = "01ma2c9c7vjj5em3fp8t662ent.webp";
/// Under `public/`, apart from the images of a running app.
const IMAGES_DIR: &str = "futago-test-playlist-covers";

fn create_with_images_dir() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("IMAGE_STORAGE_DRIVER", "local"),
            ("IMAGE_STORAGE_DIR", IMAGES_DIR),
        ])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

/// User 1's smart playlist in a folder, user 2's playlist user 1 collaborates on, and a playlist
/// without an owner.
async fn seed_playlists() {
    db::table("playlists")
        .insert(values! {
            id: OWNED,
            name: "Rock/Metal é 🎸",
            description: "Loud",
            rules: r#"[{"id":"x/y","rules":[]}]"#,
            cover: COVER,
            smart_limit: 20,
            smart_limit_unit: "songs",
            smart_order: "title",
        })
        .await
        .unwrap();
    for (id, name) in [(COLLABORATED, "Collaborated"), (OWNERLESS, "Ownerless")] {
        db::table("playlists")
            .insert(values! { id: id, name: name })
            .await
            .unwrap();
    }
    link_user(1, OWNED, 1, "owner").await;
    link_user(2, COLLABORATED, 2, "owner").await;
    link_user(3, COLLABORATED, 1, "collaborator").await;
    db::table("playlist_folders")
        .insert(values! { id: FOLDER, name: "Mine", user_id: 1 })
        .await
        .unwrap();
    db::table("playlist_playlist_folder")
        .insert(values! { folder_id: FOLDER, playlist_id: OWNED })
        .await
        .unwrap();
}

async fn playlist_ids() -> Vec<String> {
    db::query!("SELECT id FROM playlists ORDER BY id")
        .select_as::<String>()
        .await
        .unwrap()
}

#[laravel::test(app = create_with_images_dir)]
async fn destroy_deletes_the_playlist_with_its_cover_and_audits_it(app: Application) {
    seed_users().await;
    seed_playlists().await;
    let images_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("public")
        .join(IMAGES_DIR);
    std::fs::create_dir_all(&images_dir).unwrap();
    std::fs::write(images_dir.join(COVER), "cover").unwrap();
    std::fs::write(images_dir.join("other.webp"), "other").unwrap();

    let response = app
        .delete(format!("/api/playlists/{OWNED}"))
        .header("Host", HOST)
        .header("User-Agent", "Futago")
        .header("Authorization", TOKEN_USER_1)
        .await;

    let cover_exists = images_dir.join(COVER).exists();
    let other_exists = images_dir.join("other.webp").exists();
    std::fs::remove_dir_all(&images_dir).unwrap();

    response.assert_status(204);
    assert_eq!(response.text(), "");
    assert!(!cover_exists);
    assert!(other_exists);
    assert_eq!(playlist_ids().await, [COLLABORATED, OWNERLESS]);
    let linked = db::query!("SELECT playlist_id FROM playlist_user ORDER BY id")
        .select_as::<String>()
        .await
        .unwrap();
    assert_eq!(linked, [COLLABORATED, COLLABORATED]);
    let folders = db::query!(
        "SELECT playlist_folders.id || ' ' || COALESCE(playlist_id, '-') FROM playlist_folders \
         LEFT JOIN playlist_playlist_folder ON folder_id = playlist_folders.id"
    )
    .select_as::<String>()
    .await
    .unwrap();
    assert_eq!(folders, [format!("{FOLDER} -")]);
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
            "deleted playlist {OWNED} App\\Models\\User 1 \
             http://{HOST}/api/playlists/{OWNED} Futago [] {}",
            concat!(
                r#"{"id":"0a000000-0000-4000-8000-000000000011","#,
                r#""name":"Rock\/Metal \u00e9 \ud83c\udfb8","#,
                r#""rules":"[{\"id\":\"x\/y\",\"rules\":[]}]","#,
                r#""cover":"01ma2c9c7vjj5em3fp8t662ent.webp","description":"Loud","#,
                r#""smart_limit":20,"smart_limit_unit":"songs","smart_order":"title"}"#,
            ),
        )],
    );
}

#[laravel::test(app = create_with_images_dir)]
async fn destroy_succeeds_when_the_cover_file_is_missing(app: Application) {
    seed_users().await;
    seed_playlists().await;
    db::query!("UPDATE playlists SET cover = 'missing.webp' WHERE id = {OWNED}")
        .update()
        .await
        .unwrap();

    app.delete(format!("/api/playlists/{OWNED}"))
        .header("Host", HOST)
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(204);
    assert_eq!(playlist_ids().await, [COLLABORATED, OWNERLESS]);
}

#[laravel::test(app = create)]
async fn destroy_refuses_a_collaborator_and_fails_without_an_owner(app: Application) {
    seed_users().await;
    seed_playlists().await;

    for (id, status, message) in [
        (COLLABORATED, 403, "This action is unauthorized."),
        (OWNERLESS, 500, "Server Error"),
    ] {
        let response = app
            .delete(format!("/api/playlists/{id}"))
            .header("Host", HOST)
            .header("Authorization", TOKEN_USER_1)
            .await;

        response
            .assert_status(status)
            .assert_header("content-type", "application/json");
        assert_eq!(
            response.text(),
            format!("{{\n    \"message\": \"{message}\"\n}}"),
        );
    }
    assert_eq!(playlist_ids().await, [OWNED, COLLABORATED, OWNERLESS]);
    let audits = db::query!("SELECT event FROM audits")
        .select_as::<String>()
        .await
        .unwrap();
    assert!(audits.is_empty());
}

#[laravel::test(app = create)]
async fn destroy_answers_a_missing_playlist_with_the_model_not_found_404(app: Application) {
    seed_users().await;

    for id in [OWNED, "99999999"] {
        let response = app
            .delete(format!("/api/playlists/{id}"))
            .header("Host", HOST)
            .header("Authorization", TOKEN_USER_1)
            .await;

        response
            .assert_status(404)
            .assert_header("content-type", "application/json");
        assert_eq!(
            response.text(),
            format!(
                "{{\n    \"message\": \"No query results for model \
                 [App\\\\Models\\\\Playlist] {id}\"\n}}"
            ),
        );
    }
}

#[laravel::test(app = create)]
async fn destroy_answers_a_guest_or_a_forged_token_with_401(app: Application) {
    seed_users().await;
    seed_playlists().await;
    let url = format!("/api/playlists/{OWNED}");

    let guest = app.delete(&url).header("Host", HOST).await;
    let forged = app
        .delete(&url)
        .header("Host", HOST)
        .header("Authorization", "Bearer 1|futago-2")
        .await;

    for response in [guest, forged] {
        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert_eq!(playlist_ids().await, [OWNED, COLLABORATED, OWNERLESS]);
}
