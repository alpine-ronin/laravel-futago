use std::path::PathBuf;
use std::sync::Once;
use std::time::Duration;

use app::http::handlers::reset_password::PasswordChanged;
use app::http::handlers::user::EmailChanged;
use futago_laravel::legacy_rate_limiter::sha1_hex;
use futago_laravel::legacy_session;
use laravel::db::{self, values};
use laravel::mail;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";

/// User 2's Sanctum token, as `app::testing::seed_sanctum_token(2)` stores it.
const TOKEN_USER_2: &str = "Bearer 2|futago-2";

const ORGANIZATION_ID: &str = "01jf0000000000000000000000";

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("user");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("storage")).unwrap();
        std::fs::write(
            root.join(".env"),
            "APP_KEY=base64:NObpYeJPZGYzFbO6ACVLDgnCiyMjW6xEnE2PpoezaOg=\n",
        )
        .unwrap();
        // SAFETY: every test creates its app through this `Once` first, and only Rust code, which
        // locks the environment, reads it here.
        unsafe {
            std::env::set_var("FUTAGO_LEGACY_ENV", root.join(".env"));
            std::env::set_var("FUTAGO_LEGACY_STORAGE", root.join("storage"));
        }
    });
}

fn create() -> Application {
    use_test_php_storage();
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

    // The index has no `ORDER BY`, as in PHP, and rows reuse the space of rolled back tests: store
    // them by id again.
    db::query!("CLUSTER users USING users_pkey")
        .update()
        .await
        .unwrap();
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

const HOST: &str = "127.0.0.1:8001";

/// `seed_other_users()`'s user 2.
const USER_2: &str = "7db09abf-3e1b-435d-a0a1-0d29ac464290";

/// Under `public/`, apart from the images of a running app.
const IMAGES_DIR: &str = "futago-test-user-images";

fn create_with_images_dir() -> Application {
    use_test_php_storage();
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("STORAGE_DRIVER", "local"),
            ("BACKUP_ON_DELETE", "true"),
            ("IMAGE_STORAGE_DRIVER", "local"),
            ("IMAGE_STORAGE_DIR", IMAGES_DIR),
        ])
        .with_envs([(
            "APP_KEY",
            "base64:NObpYeJPZGYzFbO6ACVLDgnCiyMjW6xEnE2PpoezaOg=",
        )])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

/// The strings a query selects.
macro_rules! select_strings {
    ($query:literal) => {
        db::query!($query).select_as::<String>().await.unwrap()
    };
}

async fn assign_role(user_id: i64, role_id: i64) {
    db::table("model_has_roles")
        .insert(values! { role_id: role_id, model_type: "App\\Models\\User", model_id: user_id })
        .await
        .unwrap();
}

#[laravel::test(app = create)]
async fn destroy_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    seed_admin().await;
    seed_other_users().await;

    let response = app
        .delete(format!("/api/user/{USER_2}"))
        .header("Host", HOST)
        .header("Authorization", "Bearer 1|futago-2")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    assert_eq!(select_strings!("SELECT name FROM users").len(), 6);
}

#[laravel::test(app = create)]
async fn destroy_answers_a_missing_user_before_checking_permissions(app: Application) {
    seed_admin().await;
    seed_other_users().await;
    app::testing::seed_sanctum_token(2).await.unwrap();

    for token in [TOKEN_USER_1, TOKEN_USER_2] {
        // The route key is `public_id`, never the numeric id.
        let response = app
            .delete("/api/user/3")
            .header("Host", HOST)
            .header("Authorization", token)
            .await;

        response
            .assert_status(404)
            .assert_header("content-type", "application/json");
        assert_eq!(
            response.text(),
            "{\n    \"message\": \"No query results for model [App\\\\Models\\\\User] 3\"\n}",
        );
    }
}

#[laravel::test(app = create)]
async fn destroy_refuses_whoever_the_user_policy_refuses(app: Application) {
    seed_admin().await;
    seed_other_users().await;
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000001", name: "Other" })
        .await
        .unwrap();
    db::query!("UPDATE users SET organization_id = '01jf0000000000000000000001' WHERE id = 3")
        .update()
        .await
        .unwrap();
    db::table("roles")
        .insert(values! { id: 2, name: "manager", guard_name: "web" })
        .await
        .unwrap();
    db::table("role_has_permissions")
        .insert(values! { permission_id: 2, role_id: 2 })
        .await
        .unwrap();
    assign_role(2, 2).await;
    app::testing::seed_sanctum_token(2).await.unwrap();
    app::testing::seed_sanctum_token(4).await.unwrap();

    for (case, token, public_id) in [
        (
            "without the permission",
            "Bearer 4|futago-4",
            "a1aaa6a3-b4d0-4d52-a7ec-c7107c58ca87",
        ),
        (
            "themselves",
            TOKEN_USER_1,
            "81c923bc-f3c1-4bf3-b0d4-85d5b015a22a",
        ),
        (
            "another organization",
            TOKEN_USER_1,
            "bc1bf534-2492-48cc-9bd5-c327a9d6505c",
        ),
        (
            "a higher role",
            TOKEN_USER_2,
            "81c923bc-f3c1-4bf3-b0d4-85d5b015a22a",
        ),
    ] {
        let response = app
            .delete(format!("/api/user/{public_id}"))
            .header("Host", HOST)
            .header("Authorization", token)
            .await;

        response.assert_status(403);
        assert_eq!(
            response.text(),
            "{\n    \"message\": \"This action is unauthorized.\"\n}",
            "{case}",
        );
    }
    assert_eq!(select_strings!("SELECT name FROM users").len(), 6);
    assert!(select_strings!("SELECT event FROM audits").is_empty());
}

#[laravel::test(app = create)]
async fn destroy_deletes_the_user_with_its_tokens_and_roles_and_audits_it(app: Application) {
    seed_admin().await;
    seed_other_users().await;
    db::query!(
        "UPDATE users SET preferences = '{{\"a\":\"b/c\"}}', name = 'Zoé', invited_by_id = 1, \
         invited_at = '2026-01-02 03:04:05' WHERE id = 2"
    )
    .update()
    .await
    .unwrap();
    assign_role(2, 1).await;
    app::testing::seed_sanctum_token(2).await.unwrap();

    let response = app
        .delete(format!("/api/user/{USER_2}"))
        .header("Host", HOST)
        .header("User-Agent", "Futago")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response.assert_status(204);
    assert_eq!(response.text(), "");
    assert_eq!(
        select_strings!("SELECT id::text FROM users ORDER BY id"),
        ["1", "3", "4", "5", "6"],
    );
    assert_eq!(
        select_strings!("SELECT tokenable_id::text FROM personal_access_tokens"),
        ["1"],
    );
    assert_eq!(
        select_strings!("SELECT model_id::text FROM model_has_roles"),
        ["1"],
    );
    let audits = select_strings!(
        "SELECT concat_ws(' ', event, auditable_type, auditable_id, user_type, user_id, url, \
         user_agent, \
         regexp_replace(old_values, '(requested_at\":\")[-0-9]+ [:0-9]+', '\\1NOW'), \
         regexp_replace(new_values, '(requested_at\":\")[-0-9]+ [:0-9]+', '\\1NOW')) \
         FROM audits ORDER BY id"
    );
    let context =
        format!("App\\Models\\User 2 App\\Models\\User 1 http://{HOST}/api/user/{USER_2} Futago");
    assert_eq!(
        audits,
        [
            format!(
                r#"updated {context} {{"deletion_requested_at":null}} {{"deletion_requested_at":"NOW"}}"#
            ),
            format!(
                "deleted {context} {} []",
                concat!(
                    r#"{"id":2,"name":"Zo\u00e9","email":"lacy.schneider@example.com","#,
                    r#""preferences":"{\"a\":\"b\/c\"}","invited_at":"2026-01-02 03:04:05","#,
                    r#""invitation_accepted_at":null,"invited_by_id":1,"avatar":null,"#,
                    r#""sso_provider":null,"sso_id":null,"#,
                    r#""public_id":"7db09abf-3e1b-435d-a0a1-0d29ac464290","#,
                    r#""organization_id":"01jf0000000000000000000000","subsonic_api_key":null,"#,
                    r#""subsonic_api_key_hash":null,"two_factor_secret":null,"#,
                    r#""two_factor_recovery_codes":null,"two_factor_confirmed_at":null,"#,
                    r#""deletion_requested_at":"NOW"}"#,
                ),
            ),
        ],
    );
}

async fn seed_song(id: &str, owner_id: i64, path: &str, album: &str, artist: &str) {
    db::table("songs")
        .insert(values! {
            id: id,
            title: id,
            length: 1.0,
            lyrics: "",
            path: path,
            mtime: 1,
            owner_id: owner_id,
            album_id: album,
            artist_id: artist,
        })
        .await
        .unwrap();
}

/// User 2's library: a scanned song, an uploaded one with a transcode, and an album and artist
/// user 3's song uses.
async fn seed_library(upload: &str, transcode: &str) {
    for name in ["scanned", "uploaded", "shared", "empty"] {
        db::table("artists")
            .insert(values! { id: name, name: name, user_id: 2 })
            .await
            .unwrap();
        db::table("albums")
            .insert(values! { id: name, name: name, artist_id: name, user_id: 2 })
            .await
            .unwrap();
    }
    seed_song("scanned", 2, "/music/scanned.mp3", "scanned", "scanned").await;
    seed_song("uploaded", 2, upload, "uploaded", "uploaded").await;
    seed_song("other", 3, "/music/other.mp3", "shared", "shared").await;
    db::table("transcodes")
        .insert(values! {
            id: "0c000000-0000-4000-8000-000000000001",
            song_id: "uploaded",
            bit_rate: 128,
            location: transcode,
            hash: "hash",
        })
        .await
        .unwrap();
    db::table("genres")
        .insert([
            values! { id: 1, public_id: "kept", name: "Kept" },
            values! { id: 2, public_id: "gone", name: "Gone" },
        ])
        .await
        .unwrap();
    db::table("genre_song")
        .insert([
            values! { song_id: "other", genre_id: 1 },
            values! { song_id: "uploaded", genre_id: 2 },
        ])
        .await
        .unwrap();
}

/// User 2's playlist, radio station, favorite, and two podcasts, one of which user 3 follows.
async fn seed_collections() {
    db::table("playlists")
        .insert([
            values! { id: "mine", name: "Mine", cover: "cover.webp" },
            values! { id: "theirs", name: "Theirs", cover: "theirs.webp" },
        ])
        .await
        .unwrap();
    db::table("playlist_user")
        .insert([
            values! { user_id: 2, playlist_id: "mine", role: "owner" },
            values! { user_id: 3, playlist_id: "theirs", role: "owner" },
            values! { user_id: 2, playlist_id: "theirs", role: "collaborator" },
        ])
        .await
        .unwrap();
    db::table("radio_stations")
        .insert([
            values! { id: "station-2", user_id: 2, name: "FM", url: "https://fm.test/2", logo: "logo.webp" },
            values! { id: "station-3", user_id: 3, name: "FM", url: "https://fm.test/3", logo: "theirs.webp" },
        ])
        .await
        .unwrap();
    db::table("favorites")
        .insert([
            values! { user_id: 2, favoriteable_id: "other" },
            values! { user_id: 3, favoriteable_id: "other" },
        ])
        .await
        .unwrap();
    for id in ["followed", "abandoned"] {
        db::table("podcasts")
            .insert(values! {
                id: id,
                url: id,
                link: id,
                title: id,
                image: "",
                description: "",
                categories: "[]",
                explicit: false,
                language: "en",
                metadata: "{}",
                last_synced_at: db::raw!("now()"),
            })
            .await
            .unwrap();
    }
    db::table("podcast_user")
        .insert([
            values! { user_id: 2, podcast_id: "followed" },
            values! { user_id: 3, podcast_id: "followed" },
            values! { user_id: 2, podcast_id: "abandoned" },
        ])
        .await
        .unwrap();
}

#[laravel::test(app = create_with_images_dir)]
async fn destroy_hands_over_the_scanned_library_and_removes_everything_else(app: Application) {
    let images_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("public")
        .join(IMAGES_DIR);
    let uploads_dir = images_dir.join("__KOEL_UPLOADS_$2__");
    std::fs::create_dir_all(&uploads_dir).unwrap();
    for image in ["avatar.webp", "cover.webp", "logo.webp", "theirs.webp"] {
        std::fs::write(images_dir.join(image), image).unwrap();
    }
    let upload = uploads_dir.join("song.mp3");
    let transcode = uploads_dir.join("song.m4a");
    std::fs::write(&upload, "song").unwrap();
    std::fs::write(&transcode, "transcode").unwrap();

    seed_admin().await;
    seed_other_users().await;
    db::query!("UPDATE users SET avatar = 'avatar.webp' WHERE id = 2")
        .update()
        .await
        .unwrap();
    // Admins 4 and 5 are older than admin 1, but one is a prospect and the other is being deleted.
    assign_role(4, 1).await;
    assign_role(5, 1).await;
    db::query!(
        "UPDATE users SET created_at = CAST('2026-01-01' AS timestamp) + id * interval '-1 day', \
         invitation_token = CASE WHEN id = 4 THEN 'token' END, \
         deletion_requested_at = CASE WHEN id = 5 THEN now() END"
    )
    .update()
    .await
    .unwrap();
    seed_library(upload.to_str().unwrap(), transcode.to_str().unwrap()).await;
    seed_collections().await;

    let response = app
        .delete(format!("/api/user/{USER_2}"))
        .header("Host", HOST)
        .header("Authorization", TOKEN_USER_1)
        .await;

    let mut remaining_images: Vec<String> = std::fs::read_dir(&images_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".webp"))
        .collect();
    remaining_images.sort();
    let backup = std::fs::read_to_string(uploads_dir.join("song.mp3.bak"));
    let (upload_exists, transcode_exists) = (upload.exists(), transcode.exists());
    std::fs::remove_dir_all(&images_dir).unwrap();

    response.assert_status(204);
    assert_eq!(remaining_images, ["theirs.webp"]);
    assert_eq!(backup.unwrap(), "song");
    assert!(!upload_exists);
    assert!(!transcode_exists);

    assert_eq!(
        select_strings!("SELECT id || ' ' || owner_id FROM songs ORDER BY id"),
        ["other 3", "scanned 1"],
    );
    assert_eq!(
        select_strings!("SELECT id || ' ' || user_id FROM albums ORDER BY id"),
        ["scanned 1", "shared 1"],
    );
    assert_eq!(
        select_strings!("SELECT id || ' ' || user_id FROM artists ORDER BY id"),
        ["scanned 1", "shared 1"],
    );
    assert_eq!(select_strings!("SELECT name FROM genres"), ["Kept"]);
    assert_eq!(select_strings!("SELECT id FROM playlists"), ["theirs"]);
    assert_eq!(
        select_strings!("SELECT id FROM radio_stations"),
        ["station-3"],
    );
    assert_eq!(select_strings!("SELECT id FROM podcasts"), ["followed"]);
    assert_eq!(
        select_strings!("SELECT user_id::text FROM favorites"),
        ["3"],
    );
    assert_eq!(
        select_strings!(
            "SELECT concat_ws(' ', event, auditable_type, auditable_id) FROM audits \
             ORDER BY id"
        )
        .into_iter()
        .filter(|audit| !audit.contains(" artist ") && !audit.contains(" album "))
        .collect::<Vec<_>>(),
        [
            "updated App\\Models\\User 2",
            "deleted playlist mine",
            "deleted radio-station station-2",
            "deleted App\\Models\\User 2",
        ],
    );
    assert_eq!(
        select_strings!(
            "SELECT concat_ws(' ', auditable_type, auditable_id, old_values, new_values) \
             FROM audits WHERE auditable_type IN ('album', 'artist') \
             ORDER BY auditable_type, auditable_id"
        ),
        [
            r#"album scanned {"user_id":2} {"user_id":1}"#,
            r#"album shared {"user_id":2} {"user_id":1}"#,
            r#"artist scanned {"user_id":2} {"user_id":1}"#,
            r#"artist shared {"user_id":2} {"user_id":1}"#,
        ],
    );
    assert_eq!(
        select_strings!("SELECT old_values FROM audits WHERE auditable_type = 'radio-station'"),
        [concat!(
            r#"{"id":"station-2","user_id":2,"name":"FM","url":"https:\/\/fm.test\/2","#,
            r#""logo":"logo.webp","description":null,"is_public":false,"homepage_url":null}"#,
        )],
    );
}

const SERVER_ERROR: &str = "{\n    \"message\": \"Server Error\"\n}";

/// `seed_admin()` and `seed_other_users()`, whose ids the sequence doesn't know of.
async fn seed_organization() {
    seed_admin().await;
    seed_other_users().await;
    db::query!("ALTER SEQUENCE users_id_seq RESTART WITH 100")
        .update()
        .await
        .unwrap();
    db::table("roles")
        .insert([
            values! { id: 2, name: "manager", guard_name: "web" },
            values! { id: 3, name: "user", guard_name: "web" },
        ])
        .await
        .unwrap();
}

fn new_user() -> Value {
    json!({
        "name": " Zoé / Foo ",
        "email": " bar@baz.com ",
        "password": " secret ",
        "role": "admin",
    })
}

async fn store(app: &Application, token: &str, body: &Value) -> TestResponse {
    app.post("/api/user")
        .header("Host", HOST)
        .header("User-Agent", "Futago")
        .header("Authorization", token)
        .json(body)
        .await
}

async fn assert_nobody_created() {
    assert_eq!(select_strings!("SELECT name FROM users").len(), 6);
    assert!(select_strings!("SELECT event FROM audits").is_empty());
}

#[laravel::test(app = create)]
async fn store_creates_the_user_with_its_role_and_audits_it(app: Application) {
    seed_organization().await;

    let response = store(&app, TOKEN_USER_1, &new_user()).await;

    response
        .assert_status(201)
        .assert_header("content-type", "application/json");
    let public_id = select_strings!("SELECT public_id FROM users WHERE id = 100").remove(0);
    let body: Value = serde_json::from_str(&response.text()).unwrap();
    let avatar = body["avatar"].as_str().unwrap().replace('/', "\\/");
    assert!(avatar.starts_with("https:\\/\\/www.gravatar.com\\/avatar\\/"));
    assert_eq!(
        response.text(),
        format!(
            "{{\"type\":\"users\",\"id\":\"{public_id}\",\"name\":\"Zo\\u00e9 \\/ Foo\",\
             \"email\":\"bar@baz.com\",\"avatar\":\"{avatar}\",\"is_prospect\":false,\
             \"sso_provider\":null,\"sso_id\":null,\"is_admin\":true,\"role\":\"admin\",\
             \"permissions\":{{\"edit\":true,\"delete\":true}}}}"
        ),
    );

    assert_eq!(
        select_strings!(
            "SELECT concat_ws('|', name, email, organization_id, avatar) FROM users WHERE id = 100"
        ),
        [format!("Zoé / Foo|bar@baz.com|{ORGANIZATION_ID}")],
    );
    let password = select_strings!("SELECT password FROM users WHERE id = 100").remove(0);
    assert!(laravel::hash::check(" secret ", password).await);
    assert_eq!(
        select_strings!("SELECT role_id::text FROM model_has_roles WHERE model_id = 100"),
        ["1"],
    );
    assert_eq!(
        select_strings!("SELECT owner_id::text FROM organizations"),
        ["100"],
    );

    assert_eq!(
        select_strings!(
            "SELECT concat_ws(' ', event, auditable_type, auditable_id, user_id, url, user_agent, \
             old_values) FROM audits"
        ),
        [format!(
            "created App\\Models\\User 100 1 http://{HOST}/api/user Futago []"
        )],
    );
    let audited = select_strings!("SELECT new_values FROM audits").remove(0);
    assert!(audited.starts_with(&format!(
        "{{\"name\":\"Zo\\u00e9 \\/ Foo\",\"email\":\"bar@baz.com\",\"avatar\":null,\
         \"sso_id\":null,\"sso_provider\":null,\"organization_id\":\"{ORGANIZATION_ID}\",\
         \"public_id\":\"{public_id}\",\"subsonic_api_key\":"
    )));
    assert!(!audited.contains("password"));
}

#[laravel::test(app = create)]
async fn store_reads_a_form_and_keeps_the_organizations_owner(app: Application) {
    seed_organization().await;
    db::query!("UPDATE organizations SET owner_id = 1")
        .update()
        .await
        .unwrap();
    // PHP's bcrypt ignores what follows the 72nd byte.
    let password = "a".repeat(80);

    let response = app
        .post("/api/user?role=user")
        .header("Host", HOST)
        .header("Authorization", TOKEN_USER_1)
        .form([
            ("name", "12"),
            ("email", "bar@baz.com"),
            ("password", password.as_str()),
        ])
        .await;

    response.assert_status(201);
    let body: Value = serde_json::from_str(&response.text()).unwrap();
    assert_eq!(body["name"], "12");
    assert_eq!(body["role"], "user");
    assert_eq!(body["is_admin"], false);
    let hash = select_strings!("SELECT password FROM users WHERE id = 100").remove(0);
    assert!(laravel::hash::check(&password[..72], hash).await);
    assert_eq!(
        select_strings!("SELECT owner_id::text FROM organizations"),
        ["1"],
    );
}

#[laravel::test(app = create)]
async fn store_answers_guests_and_forged_tokens_with_401(app: Application) {
    seed_organization().await;

    for request in [
        app.post("/api/user"),
        app.post("/api/user")
            .header("Authorization", "Bearer 1|futago-2"),
    ] {
        let response = request.header("Host", HOST).json(new_user()).await;

        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert_nobody_created().await;
}

#[laravel::test(app = create)]
async fn store_validates_before_it_authorizes(app: Application) {
    seed_organization().await;
    app::testing::seed_sanctum_token(2).await.unwrap();

    for (token, body, expected) in [
        (
            TOKEN_USER_2,
            json!({}),
            r#"{"message":"The name field is required. (and 3 more errors)","errors":{"name":["The name field is required."],"email":["The email field is required."],"password":["The password field is required."],"role":["The role field is required."]}}"#,
        ),
        (
            TOKEN_USER_1,
            json!({ "name": " ", "email": "foo", "password": "   ", "role": "" }),
            r#"{"message":"The name field is required. (and 3 more errors)","errors":{"name":["The name field is required."],"email":["The email must be a valid email address."],"password":["The password field is required."],"role":["The role field is required."]}}"#,
        ),
        (
            TOKEN_USER_1,
            json!({ "name": "Foo", "email": ["bar@baz.com"], "password": 12, "role": "manager" }),
            r#"{"message":"The email must be a valid email address. (and 3 more errors)","errors":{"email":["The email must be a valid email address."],"password":["The password must be a string.","The password must be at least 6 characters."],"role":["Invalid role manager."]}}"#,
        ),
        (
            TOKEN_USER_2,
            json!({ "name": "Foo", "email": "admin@koel.test", "password": "secret", "role": "admin" }),
            r#"{"message":"The email has already been taken. (and 1 more error)","errors":{"email":["The email has already been taken."],"role":["The role admin is not manageable by the current user's role user."]}}"#,
        ),
    ] {
        let response = store(&app, token, &body).await;

        response
            .assert_status(422)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), expected, "{body}");
    }
    assert_nobody_created().await;
}

#[laravel::test(app = create)]
async fn store_refuses_a_user_who_cannot_manage_users(app: Application) {
    seed_organization().await;
    app::testing::seed_sanctum_token(2).await.unwrap();
    let mut body = new_user();
    body["role"] = json!("user");

    // PHP authorizes before the name's `TypeError`.
    for name in [json!("Foo"), json!(["Foo"])] {
        body["name"] = name;
        let response = store(&app, TOKEN_USER_2, &body).await;

        response
            .assert_status(403)
            .assert_header("content-type", "application/json");
        assert_eq!(
            response.text(),
            "{\n    \"message\": \"This action is unauthorized.\"\n}",
        );
    }
    assert_nobody_created().await;
}

#[laravel::test(app = create)]
async fn store_fails_like_php_on_input_its_rules_let_through(app: Application) {
    seed_organization().await;

    for (field, value) in [
        ("role", json!("owner")),
        ("role", json!(["admin"])),
        ("name", json!(["Foo"])),
    ] {
        let mut body = new_user();
        body[field] = value;
        let response = store(&app, TOKEN_USER_1, &body).await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), SERVER_ERROR, "{body}");
    }
    assert_nobody_created().await;
}

#[laravel::test(app = create)]
async fn store_accepts_every_role_on_plus(app: Application) {
    seed_organization().await;
    db::table("licenses")
        .insert(values! { id: 100, key: "unread", hash: "hash", instance: "{}", meta: "{}" })
        .await
        .unwrap();
    app::models::license::cache_status(100, true, Duration::from_secs(60))
        .await
        .unwrap();
    let mut body = new_user();
    body["role"] = json!("manager");

    let response = store(&app, TOKEN_USER_1, &body).await;

    response.assert_status(201);
    let created: Value = serde_json::from_str(&response.text()).unwrap();
    assert_eq!(created["role"], "manager");
    assert_eq!(
        select_strings!("SELECT role_id::text FROM model_has_roles WHERE model_id = 100"),
        ["2"],
    );
}

fn create_with_mailer() -> Application {
    use_test_php_storage();
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            (
                "APP_KEY",
                "base64:NObpYeJPZGYzFbO6ACVLDgnCiyMjW6xEnE2PpoezaOg=",
            ),
            ("MAIL_MAILER", "resend"),
        ])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

async fn update(app: &Application, token: &str, public_id: &str, body: &Value) -> TestResponse {
    app.put(format!("/api/user/{public_id}"))
        .header("Host", HOST)
        .header("User-Agent", "Futago")
        .header("Authorization", token)
        .json(body)
        .await
}

/// User 2's columns an update may write, and the audits.
async fn assert_user_2_untouched() {
    assert_eq!(
        select_strings!(
            "SELECT concat_ws('|', name, email, password, updated_at) FROM users WHERE id = 2"
        ),
        ["Dr. Glen Torp|lacy.schneider@example.com|\
             $2y$12$2s1oJ0j7mEJbYcUtl3ZQnuqXvUnVf1GXXl7b0kF0CTGh2Y8hHd9vK"],
    );
    assert!(select_strings!("SELECT event FROM audits").is_empty());
}

#[laravel::test(app = create_with_mailer)]
async fn update_changes_everything_signs_the_user_out_and_tells_both_addresses(app: Application) {
    seed_organization().await;
    db::query!("UPDATE users SET avatar = 'foo.jpg' WHERE id = 2")
        .update()
        .await
        .unwrap();
    assign_role(2, 3).await;
    app::testing::seed_sanctum_token(2).await.unwrap();
    let cache_key =
        select_strings!("SELECT md5('koel-hash:latest email change request.' || 2)").remove(0);
    let hash = sha1_hex(&cache_key);
    let cache = legacy_session::config().unwrap().cache();
    let pending_change = cache.join(&hash[..2]).join(&hash[2..4]).join(&hash);
    std::fs::create_dir_all(pending_change.parent().unwrap()).unwrap();
    std::fs::write(&pending_change, "9000000000s:5:\"token\";").unwrap();
    let mails = mail::fake();

    let response = update(&app, TOKEN_USER_1, USER_2, &new_user()).await;

    response
        .assert_ok()
        .assert_header("content-type", "application/json");
    let body: Value = serde_json::from_str(&response.text()).unwrap();
    let avatar = body["avatar"].as_str().unwrap();
    assert!(avatar.ends_with("/foo.jpg"), "{avatar}");
    let avatar = avatar.replace('/', "\\/");
    assert_eq!(
        response.text(),
        format!(
            "{{\"type\":\"users\",\"id\":\"{USER_2}\",\"name\":\"Zo\\u00e9 \\/ Foo\",\
             \"email\":\"bar@baz.com\",\"avatar\":\"{avatar}\",\"is_prospect\":false,\
             \"sso_provider\":null,\"sso_id\":null,\"is_admin\":true,\"role\":\"admin\",\
             \"permissions\":{{\"edit\":true,\"delete\":true}}}}"
        ),
    );

    assert_eq!(
        select_strings!(
            "SELECT concat_ws('|', name, email, avatar, updated_at IS NOT NULL) \
             FROM users WHERE id = 2"
        ),
        ["Zoé / Foo|bar@baz.com|foo.jpg|t"],
    );
    let password = select_strings!("SELECT password FROM users WHERE id = 2").remove(0);
    assert!(laravel::hash::check(" secret ", password).await);
    assert_eq!(
        select_strings!("SELECT role_id::text FROM model_has_roles WHERE model_id = 2"),
        ["1"],
    );
    assert_eq!(
        select_strings!("SELECT tokenable_id::text FROM personal_access_tokens"),
        ["1"],
    );
    assert!(!pending_change.exists());
    assert_eq!(
        select_strings!(
            "SELECT concat_ws(' ', event, auditable_type, auditable_id, user_id, url, user_agent, \
             old_values, new_values) FROM audits"
        ),
        [format!(
            "updated App\\Models\\User 2 1 http://{HOST}/api/user/{USER_2} Futago \
             {{\"name\":\"Dr. Glen Torp\",\"email\":\"lacy.schneider@example.com\"}} \
             {{\"name\":\"Zo\\u00e9 \\/ Foo\",\"email\":\"bar@baz.com\"}}"
        )],
    );

    let password_notices = mails.sent::<PasswordChanged>();
    assert_eq!(password_notices.len(), 1);
    assert!(password_notices[0].has_to("bar@baz.com"));
    let email_notices = mails.sent::<EmailChanged>();
    assert_eq!(email_notices.len(), 2);
    assert!(email_notices[0].has_to("lacy.schneider@example.com"));
    assert!(email_notices[1].has_to("bar@baz.com"));
    assert_eq!(email_notices[0].subject(), "Your email address was changed");
    assert!(email_notices[0].html().unwrap().contains(
        "The email address of your Koel account was changed from lacy.schneider@example.com to \
         bar@baz.com."
    ));
}

#[laravel::test(app = create_with_mailer)]
async fn update_leaves_the_password_and_tokens_alone_without_a_new_password(app: Application) {
    seed_organization().await;
    app::testing::seed_sanctum_token(2).await.unwrap();
    let mails = mail::fake();

    // The user keeps their own email, and the `user` role they have by default.
    let unchanged = json!({
        "name": "Dr. Glen Torp",
        "email": "lacy.schneider@example.com",
        "role": "user",
    });
    update(&app, TOKEN_USER_1, USER_2, &unchanged)
        .await
        .assert_ok();
    assert_user_2_untouched().await;
    assert_eq!(
        select_strings!("SELECT role_id::text FROM model_has_roles WHERE model_id = 2").len(),
        0,
    );

    let response = app
        .patch(format!("/api/user/{USER_2}?role=user"))
        .header("Host", HOST)
        .header("Authorization", TOKEN_USER_1)
        .form([("name", "12"), ("email", "lacy.schneider@example.com")])
        .await;

    response.assert_ok();
    let body: Value = serde_json::from_str(&response.text()).unwrap();
    assert_eq!(body["name"], "12");
    assert_eq!(body["role"], "user");
    assert_eq!(
        select_strings!("SELECT old_values || new_values FROM audits"),
        [r#"{"name":"Dr. Glen Torp"}{"name":"12"}"#],
    );
    assert_eq!(
        select_strings!("SELECT password FROM users WHERE id = 2"),
        ["$2y$12$2s1oJ0j7mEJbYcUtl3ZQnuqXvUnVf1GXXl7b0kF0CTGh2Y8hHd9vK"],
    );
    assert_eq!(
        select_strings!("SELECT tokenable_id::text FROM personal_access_tokens ORDER BY id"),
        ["1", "2"],
    );
    mails.assert_nothing_sent();
}

#[laravel::test(app = create)]
async fn update_keeps_what_the_identity_provider_owns(app: Application) {
    seed_organization().await;
    db::query!(
        "UPDATE users SET sso_id = '42', \
         sso_provider = CASE WHEN id = 2 THEN 'Google' ELSE 'Reverse Proxy' END \
         WHERE id IN (2, 3)"
    )
    .update()
    .await
    .unwrap();

    for (public_id, email, provider, takes_password) in [
        (USER_2, "lacy.schneider@example.com", "Google", true),
        (
            "bc1bf534-2492-48cc-9bd5-c327a9d6505c",
            "gsatterfield@example.net",
            "Reverse Proxy",
            false,
        ),
    ] {
        let response = update(
            &app,
            TOKEN_USER_1,
            public_id,
            &json!({ "name": "Foo", "email": "bar@baz.com", "password": "secret", "role": "user" }),
        )
        .await;

        response.assert_ok();
        let body: Value = serde_json::from_str(&response.text()).unwrap();
        assert_eq!(body["name"], "Foo");
        assert_eq!(body["email"], email);
        assert_eq!(body["sso_provider"], provider);
        assert_eq!(body["sso_id"], "42");
        let password = db::query!("SELECT password FROM users WHERE public_id = {public_id}")
            .select_one_as::<String>()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            laravel::hash::check("secret", password).await,
            takes_password,
            "{provider}",
        );
    }
}

#[laravel::test(app = create)]
async fn update_answers_guests_then_missing_users_before_it_validates(app: Application) {
    seed_organization().await;

    let guest = update(&app, "Bearer 1|futago-2", "3", &json!({})).await;
    guest
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(guest.text(), r#"{"error":"Unauthenticated."}"#);

    let missing = update(&app, TOKEN_USER_1, "3", &json!({})).await;
    missing
        .assert_status(404)
        .assert_header("content-type", "application/json");
    assert_eq!(
        missing.text(),
        "{\n    \"message\": \"No query results for model [App\\\\Models\\\\User] 3\"\n}",
    );
}

#[laravel::test(app = create)]
async fn update_validates_before_it_authorizes(app: Application) {
    seed_organization().await;
    app::testing::seed_sanctum_token(2).await.unwrap();

    for (token, body, expected) in [
        (
            TOKEN_USER_2,
            json!({}),
            r#"{"message":"The name field is required. (and 2 more errors)","errors":{"name":["The name field is required."],"email":["The email field is required."],"role":["The role field is required."]}}"#,
        ),
        (
            TOKEN_USER_1,
            json!({ "name": "Foo", "email": "foo", "password": "", "role": "manager" }),
            r#"{"message":"The email must be a valid email address. (and 3 more errors)","errors":{"email":["The email must be a valid email address."],"password":["The password must be a string.","The password must be at least 6 characters."],"role":["Invalid role manager."]}}"#,
        ),
        (
            TOKEN_USER_2,
            json!({ "name": "Foo", "email": "admin@koel.test", "password": "short", "role": "admin" }),
            r#"{"message":"The email has already been taken. (and 2 more errors)","errors":{"email":["The email has already been taken."],"password":["The password must be at least 6 characters."],"role":["The role admin is not manageable by the current user's role user."]}}"#,
        ),
    ] {
        let response = update(&app, token, USER_2, &body).await;

        response
            .assert_status(422)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), expected, "{body}");
    }
    assert_user_2_untouched().await;
}

#[laravel::test(app = create)]
async fn update_refuses_whoever_the_user_policy_refuses_and_prospects(app: Application) {
    seed_organization().await;
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000001", name: "Other" })
        .await
        .unwrap();
    db::query!(
        "UPDATE users SET \
         organization_id = CASE WHEN id = 3 THEN '01jf0000000000000000000001' \
         ELSE organization_id END, \
         invitation_token = CASE WHEN id = 4 THEN 'token' END"
    )
    .update()
    .await
    .unwrap();
    db::table("role_has_permissions")
        .insert(values! { permission_id: 2, role_id: 2 })
        .await
        .unwrap();
    assign_role(2, 2).await;
    app::testing::seed_sanctum_token(2).await.unwrap();
    app::testing::seed_sanctum_token(5).await.unwrap();

    let unauthorized = "This action is unauthorized.";
    for (case, token, public_id, message) in [
        (
            "without the permission",
            "Bearer 5|futago-5",
            USER_2,
            unauthorized,
        ),
        (
            "themselves",
            TOKEN_USER_1,
            "81c923bc-f3c1-4bf3-b0d4-85d5b015a22a",
            unauthorized,
        ),
        (
            "another organization",
            TOKEN_USER_1,
            "bc1bf534-2492-48cc-9bd5-c327a9d6505c",
            unauthorized,
        ),
        (
            "a higher role",
            TOKEN_USER_2,
            "81c923bc-f3c1-4bf3-b0d4-85d5b015a22a",
            unauthorized,
        ),
        (
            "a prospect",
            TOKEN_USER_1,
            "0ef894de-164d-4419-8f1f-722315396611",
            "Cannot update a user prospect.",
        ),
    ] {
        let body = json!({ "name": "Foo", "email": "bar@baz.com", "role": "user" });
        let response = update(&app, token, public_id, &body).await;

        response
            .assert_status(403)
            .assert_header("content-type", "application/json");
        assert_eq!(
            response.text(),
            format!("{{\n    \"message\": \"{message}\"\n}}"),
            "{case}",
        );
    }
    assert!(select_strings!("SELECT id::text FROM users WHERE name = 'Foo'").is_empty());
    assert!(select_strings!("SELECT event FROM audits").is_empty());
}

#[laravel::test(app = create)]
async fn update_fails_like_php_on_input_its_rules_let_through(app: Application) {
    seed_organization().await;

    for (field, value) in [
        ("role", json!("owner")),
        ("name", json!(["Foo"])),
        ("name", json!("a".repeat(192))),
    ] {
        let mut body = new_user();
        body[field] = value;
        let response = update(&app, TOKEN_USER_1, USER_2, &body).await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), SERVER_ERROR, "{body}");
    }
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

#[laravel::test(app = create)]
async fn users_store_refuses_guests_invalid_input_and_unauthorized_users(app: Application) {
    seed_organization().await;
    app::testing::seed_sanctum_token(2).await.unwrap();
    let valid = json!({
        "name": "Foo",
        "email": "bar@baz.com",
        "password": "secret",
        "role": "user",
    });

    for (token, input, status, body) in [
        (
            "Bearer 1|futago-2",
            &valid,
            401,
            r#"{"error":"Unauthenticated."}"#,
        ),
        (
            TOKEN_USER_2,
            &json!({}),
            422,
            r#"{"message":"The name field is required. (and 3 more errors)","errors":{"name":["The name field is required."],"email":["The email field is required."],"password":["The password field is required."],"role":["The role field is required."]}}"#,
        ),
        (
            TOKEN_USER_2,
            &valid,
            403,
            "{\n    \"message\": \"This action is unauthorized.\"\n}",
        ),
    ] {
        let response = app
            .post("/api/users")
            .header("Host", HOST)
            .header("Authorization", token)
            .json(input)
            .await;

        response
            .assert_status(status)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), body);
    }
    assert_nobody_created().await;
}

#[laravel::test(app = create)]
async fn users_store_creates_the_user_and_audits_the_url(app: Application) {
    seed_organization().await;

    let response = app
        .post("/api/users")
        .header("Host", HOST)
        .header("Authorization", TOKEN_USER_1)
        .json(new_user())
        .await;

    response
        .assert_status(201)
        .assert_header("content-type", "application/json");
    let body: Value = serde_json::from_str(&response.text()).unwrap();
    assert_eq!(
        select_strings!("SELECT public_id FROM users WHERE id = 100"),
        [body["id"].as_str().unwrap()],
    );
    assert_eq!(body["email"], "bar@baz.com");
    assert_eq!(body["role"], "admin");
    assert_eq!(
        select_strings!("SELECT role_id::text FROM model_has_roles WHERE model_id = 100"),
        ["1"],
    );
    assert_eq!(
        select_strings!("SELECT event || ' ' || url FROM audits"),
        [format!("created http://{HOST}/api/users")],
    );
}

#[laravel::test(app = create)]
async fn users_update_refuses_guests_missing_users_invalid_input_and_unauthorized_users(
    app: Application,
) {
    seed_organization().await;
    app::testing::seed_sanctum_token(2).await.unwrap();
    let valid = json!({ "name": "Foo", "email": "bar@baz.com", "role": "user" });

    for (token, public_id, input, status, body) in [
        (
            "Bearer 1|futago-2",
            USER_2,
            &valid,
            401,
            r#"{"error":"Unauthenticated."}"#,
        ),
        (
            TOKEN_USER_1,
            "3",
            &json!({}),
            404,
            "{\n    \"message\": \"No query results for model [App\\\\Models\\\\User] 3\"\n}",
        ),
        (
            TOKEN_USER_2,
            USER_2,
            &json!({}),
            422,
            r#"{"message":"The name field is required. (and 2 more errors)","errors":{"name":["The name field is required."],"email":["The email field is required."],"role":["The role field is required."]}}"#,
        ),
        (
            TOKEN_USER_2,
            USER_2,
            &valid,
            403,
            "{\n    \"message\": \"This action is unauthorized.\"\n}",
        ),
    ] {
        let response = app
            .put(format!("/api/users/{public_id}"))
            .header("Host", HOST)
            .header("Authorization", token)
            .json(input)
            .await;

        response
            .assert_status(status)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), body);
    }
    assert_user_2_untouched().await;
}

#[laravel::test(app = create)]
async fn users_update_changes_the_user_with_put_and_patch_and_audits_the_url(app: Application) {
    seed_organization().await;
    let url = format!("/api/users/{USER_2}");

    for (request, name) in [(app.put(&url), "Foo"), (app.patch(&url), "Bar")] {
        let response = request
            .header("Host", HOST)
            .header("Authorization", TOKEN_USER_1)
            .json(json!({ "name": name, "email": "bar@baz.com", "role": "admin" }))
            .await;

        response
            .assert_ok()
            .assert_header("content-type", "application/json");
        let body: Value = serde_json::from_str(&response.text()).unwrap();
        assert_eq!(body["id"], USER_2);
        assert_eq!(body["name"], name);
        assert_eq!(body["email"], "bar@baz.com");
        assert_eq!(body["role"], "admin");
        assert_eq!(
            select_strings!("SELECT concat_ws('|', name, email) FROM users WHERE id = 2"),
            [format!("{name}|bar@baz.com")],
        );
    }
    assert_eq!(
        select_strings!("SELECT role_id::text FROM model_has_roles WHERE model_id = 2"),
        ["1"],
    );
    assert_eq!(
        select_strings!("SELECT event || ' ' || url FROM audits ORDER BY id"),
        ["updated", "updated"].map(|event| format!("{event} http://{HOST}{url}")),
    );
}

#[laravel::test(app = create)]
async fn users_destroy_refuses_guests_missing_users_and_unauthorized_users(app: Application) {
    seed_admin().await;
    seed_other_users().await;
    app::testing::seed_sanctum_token(2).await.unwrap();

    for (token, public_id, status, body) in [
        (
            "Bearer 1|futago-2",
            USER_2,
            401,
            r#"{"error":"Unauthenticated."}"#,
        ),
        (
            TOKEN_USER_1,
            "3",
            404,
            "{\n    \"message\": \"No query results for model [App\\\\Models\\\\User] 3\"\n}",
        ),
        (
            TOKEN_USER_2,
            "bc1bf534-2492-48cc-9bd5-c327a9d6505c",
            403,
            "{\n    \"message\": \"This action is unauthorized.\"\n}",
        ),
    ] {
        let response = app
            .delete(format!("/api/users/{public_id}"))
            .header("Host", HOST)
            .header("Authorization", token)
            .await;

        response
            .assert_status(status)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), body);
    }
    assert_eq!(select_strings!("SELECT name FROM users").len(), 6);
    assert!(select_strings!("SELECT event FROM audits").is_empty());
}

#[laravel::test(app = create)]
async fn users_destroy_deletes_the_user_with_its_tokens_and_audits_the_url(app: Application) {
    seed_admin().await;
    seed_other_users().await;
    app::testing::seed_sanctum_token(2).await.unwrap();

    let response = app
        .delete(format!("/api/users/{USER_2}"))
        .header("Host", HOST)
        .header("Authorization", TOKEN_USER_1)
        .await;

    response.assert_status(204);
    assert_eq!(response.text(), "");
    assert_eq!(
        select_strings!("SELECT id::text FROM users ORDER BY id"),
        ["1", "3", "4", "5", "6"],
    );
    assert_eq!(
        select_strings!("SELECT tokenable_id::text FROM personal_access_tokens"),
        ["1"],
    );
    assert_eq!(
        select_strings!("SELECT event || ' ' || url FROM audits ORDER BY id"),
        ["updated", "deleted"].map(|event| format!("{event} http://{HOST}/api/users/{USER_2}")),
    );
}
