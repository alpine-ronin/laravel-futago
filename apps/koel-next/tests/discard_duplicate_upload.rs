use std::path::{Path, PathBuf};

use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;

/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";
const UPLOAD_1: &str = "0193a1b2-0000-7000-8000-000000000001";
const UPLOAD_2: &str = "0193a1b2-0000-7000-8000-000000000002";
const MISSING: &str = "0193a1b2-0000-7000-8000-0000000000ff";
const NOWHERE: &str = "/futago-test-nowhere/song.mp3";

fn create() -> Application {
    create_with("false", "local", "true")
}

fn create_without_backup() -> Application {
    create_with("false", "local", "false")
}

fn create_with_remote_driver() -> Application {
    create_with("false", "sftp", "false")
}

fn create_demo() -> Application {
    create_with("true", "local", "true")
}

fn create_with(demo: &str, driver: &str, backup: &str) -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("KOEL_DEMO", demo),
            ("STORAGE_DRIVER", driver),
            ("BACKUP_ON_DELETE", backup),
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
    for id in 1..=2 {
        db::table("users")
            .insert(values! {
                id: id,
                name: "Flavio Raynor",
                email: format!("user{id}@koel.test"),
                organization_id: "01jf0000000000000000000000",
            })
            .await
            .unwrap();
    }
    app::testing::seed_sanctum_token(1).await.unwrap();
}

async fn seed_upload(id: &str, user_id: i64, location: &str, storage: &str) {
    db::query!(
        "INSERT INTO duplicate_uploads (id, user_id, location, storage) \
         VALUES (CAST(CAST({id} AS text) AS uuid), {user_id}, {location}, {storage})"
    )
    .insert()
    .await
    .unwrap();
}

async fn upload_ids() -> Vec<String> {
    db::query!("SELECT id::text FROM duplicate_uploads ORDER BY id")
        .select_as::<String>()
        .await
        .unwrap()
}

async fn discard(app: &Application, id: &str) -> TestResponse {
    app.delete(format!("/api/duplicate-uploads/{id}"))
        .header("Authorization", TOKEN_USER_1)
        .await
}

fn assert_message(response: &TestResponse, status: u16, message: &str) {
    response
        .assert_status(status)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        format!("{{\n    \"message\": \"{message}\"\n}}"),
    );
}

/// An uploaded file in a directory of its own.
fn uploaded_file(test: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!("futago-{test}-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let file = directory.join("song.mp3");
    std::fs::write(&file, "audio").unwrap();
    file
}

/// The names left in the file's directory, which is removed.
fn take_remaining(file: &Path) -> Vec<String> {
    let directory = file.parent().unwrap();
    let names = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    std::fs::remove_dir_all(directory).unwrap();
    names
}

#[laravel::test(app = create_demo)]
async fn destroy_answers_a_guest_or_a_forged_token_with_401(app: Application) {
    seed_users().await;
    seed_upload(UPLOAD_1, 1, NOWHERE, "").await;

    let uri = format!("/api/duplicate-uploads/{UPLOAD_1}");
    let guest = app.delete(uri.clone()).await;
    let forged = app
        .delete(uri)
        .header("Authorization", "Bearer 1|futago-2")
        .await;

    for response in [guest, forged] {
        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert_eq!(upload_ids().await, [UPLOAD_1]);
}

#[laravel::test(app = create_demo)]
async fn destroy_answers_a_missing_upload_even_in_demo_mode(app: Application) {
    seed_users().await;

    for id in [MISSING, "42"] {
        let response = discard(&app, id).await;

        assert_message(
            &response,
            404,
            &format!("No query results for model [App\\\\Models\\\\DuplicateUpload] {id}"),
        );
    }
}

#[laravel::test(app = create)]
async fn destroy_refuses_another_users_upload(app: Application) {
    seed_users().await;
    let file = uploaded_file("discard-other");
    seed_upload(UPLOAD_2, 2, file.to_str().unwrap(), "").await;

    let response = discard(&app, UPLOAD_2).await;

    assert_eq!(take_remaining(&file), ["song.mp3"]);
    assert_message(&response, 403, "This action is unauthorized.");
    assert_eq!(upload_ids().await, [UPLOAD_2]);
}

#[laravel::test(app = create)]
async fn destroy_deletes_only_the_upload_and_backs_its_file_up(app: Application) {
    seed_users().await;
    let file = uploaded_file("discard-backup");
    seed_upload(UPLOAD_1, 1, file.to_str().unwrap(), "").await;
    seed_upload(UPLOAD_2, 1, NOWHERE, "").await;

    let response = discard(&app, UPLOAD_1).await;

    assert_eq!(take_remaining(&file), ["song.mp3.bak"]);
    response.assert_status(204);
    assert_eq!(response.text(), "");
    assert_eq!(upload_ids().await, [UPLOAD_2]);
}

#[laravel::test(app = create_without_backup)]
async fn destroy_removes_the_file_when_backups_are_off(app: Application) {
    seed_users().await;
    let file = uploaded_file("discard-delete");
    seed_upload(UPLOAD_1, 1, file.to_str().unwrap(), "").await;

    discard(&app, UPLOAD_1).await.assert_status(204);

    assert!(take_remaining(&file).is_empty());
    assert!(upload_ids().await.is_empty());
}

#[laravel::test(app = create)]
async fn destroy_deletes_the_upload_whose_file_cannot_be_removed(app: Application) {
    seed_users().await;
    seed_upload(UPLOAD_1, 1, NOWHERE, "").await;
    seed_upload(UPLOAD_2, 1, "s3://koel/song.mp3", "s3").await;

    for id in [UPLOAD_1, UPLOAD_2] {
        discard(&app, id).await.assert_status(204);
    }

    assert!(upload_ids().await.is_empty());
}

#[laravel::test(app = create_with_remote_driver)]
async fn destroy_leaves_local_files_alone_with_a_remote_driver(app: Application) {
    seed_users().await;
    let file = uploaded_file("discard-remote");
    seed_upload(UPLOAD_1, 1, file.to_str().unwrap(), "").await;

    discard(&app, UPLOAD_1).await.assert_status(204);

    assert_eq!(take_remaining(&file), ["song.mp3"]);
    assert!(upload_ids().await.is_empty());
}

#[laravel::test(app = create)]
async fn destroy_fails_on_a_storage_the_enum_lacks(app: Application) {
    seed_users().await;
    let file = uploaded_file("discard-unknown");
    seed_upload(UPLOAD_1, 1, file.to_str().unwrap(), "local").await;

    let response = discard(&app, UPLOAD_1).await;

    assert_eq!(take_remaining(&file), ["song.mp3"]);
    assert_message(&response, 500, "Server Error");
    assert_eq!(upload_ids().await, [UPLOAD_1]);
}

#[laravel::test(app = create_demo)]
async fn destroy_is_for_admins_only_in_demo_mode(app: Application) {
    seed_users().await;
    seed_upload(UPLOAD_1, 1, NOWHERE, "").await;
    seed_upload(UPLOAD_2, 2, NOWHERE, "").await;

    for id in [UPLOAD_1, UPLOAD_2] {
        let response = discard(&app, id).await;
        assert_message(&response, 403, "This action is disabled in demo mode.");
    }

    db::table("roles")
        .insert(values! { id: 1, name: "admin", guard_name: "web" })
        .await
        .unwrap();
    db::table("model_has_roles")
        .insert(values! { role_id: 1, model_type: "App\\Models\\User", model_id: 1 })
        .await
        .unwrap();

    discard(&app, UPLOAD_1).await.assert_status(204);
    assert_message(
        &discard(&app, UPLOAD_2).await,
        403,
        "This action is unauthorized.",
    );
    assert_eq!(upload_ids().await, [UPLOAD_2]);
}
