use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";

const FOLDER: &str = "0b9d7a3e-1c1f-4f1e-8a51-6f1f4b7c2d01";
const SECOND_FOLDER: &str = "0b9d7a3e-1c1f-4f1e-8a51-6f1f4b7c2d02";
const OTHERS_FOLDER: &str = "0b9d7a3e-1c1f-4f1e-8a51-6f1f4b7c2d03";
const OWNED: &str = "5c0e8f52-7a36-4d0b-9b0e-2f7f3f1a6e01";
const COLLABORATED: &str = "5c0e8f52-7a36-4d0b-9b0e-2f7f3f1a6e02";
const KEPT: &str = "5c0e8f52-7a36-4d0b-9b0e-2f7f3f1a6e03";
const OTHERS: &str = "5c0e8f52-7a36-4d0b-9b0e-2f7f3f1a6e04";

const REQUIRED: &str = r#"{"message":"The playlists field is required.","errors":{"playlists":["The playlists field is required."]}}"#;
const NOT_AN_ARRAY: &str = r#"{"message":"The playlists must be an array.","errors":{"playlists":["The playlists must be an array."]}}"#;
const NOT_OWNED: &str = r#"{"message":"Not all playlists belong to the user","errors":{"playlists":["Not all playlists belong to the user"]}}"#;
const NOT_AN_ARRAY_NOR_OWNED: &str = r#"{"message":"The playlists must be an array. (and 1 more error)","errors":{"playlists":["The playlists must be an array.","Not all playlists belong to the user"]}}"#;
const SERVER_ERROR: &str = "{\n    \"message\": \"Server Error\"\n}";

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

async fn seed_users_and_folders() {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    for (id, email, public_id) in [
        (1, "one@koel.test", "81c923bc-f3c1-4bf3-b0d4-85d5b015a22a"),
        (2, "two@koel.test", "81c923bc-f3c1-4bf3-b0d4-85d5b015a22b"),
    ] {
        db::table("users")
            .insert(values! {
                id: id,
                name: "Flavio Raynor",
                email: email,
                password: "secret",
                public_id: public_id,
                organization_id: "01jf0000000000000000000000",
            })
            .await
            .unwrap();
    }
    app::testing::seed_sanctum_token(1).await.unwrap();
    for (id, user_id) in [(FOLDER, 1), (SECOND_FOLDER, 1), (OTHERS_FOLDER, 2)] {
        db::table("playlist_folders")
            .insert(values! { id: id, name: "Folder", user_id: user_id })
            .await
            .unwrap();
    }
}

/// Four playlists in user 1's folder, the first also in two others; user 1 has all but the last.
async fn seed() {
    seed_users_and_folders().await;
    for (id, user_id, role) in [
        (OWNED, 1, "owner"),
        (COLLABORATED, 1, "collaborator"),
        (KEPT, 1, "owner"),
        (OTHERS, 2, "owner"),
    ] {
        db::table("playlists")
            .insert(values! { id: id, name: "Playlist" })
            .await
            .unwrap();
        db::table("playlist_user")
            .insert(values! { playlist_id: id, user_id: user_id, role: role })
            .await
            .unwrap();
        attach(FOLDER, id).await;
    }
    attach(SECOND_FOLDER, OWNED).await;
    attach(OTHERS_FOLDER, OWNED).await;
}

async fn attach(folder_id: &str, playlist_id: &str) {
    db::table("playlist_playlist_folder")
        .insert(values! { folder_id: folder_id, playlist_id: playlist_id })
        .await
        .unwrap();
}

/// Every attached playlist as `<folder id> <playlist id>`.
async fn attached() -> Vec<String> {
    db::query!(
        "SELECT folder_id || ' ' || playlist_id FROM playlist_playlist_folder \
         ORDER BY folder_id, playlist_id"
    )
    .select_as::<String>()
    .await
    .unwrap()
}

async fn delete(app: &Application, folder_id: &str, body: &Value) -> TestResponse {
    app.delete(format!("/api/playlist-folders/{folder_id}/playlists"))
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .json(body)
        .await
}

async fn post(app: &Application, folder_id: &str, body: &Value) -> TestResponse {
    app.post(format!("/api/playlist-folders/{folder_id}/playlists"))
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .json(body)
        .await
}

#[laravel::test(app = create)]
async fn store_moves_the_playlists_from_the_users_other_folders(app: Application) {
    seed().await;

    let response = post(
        &app,
        SECOND_FOLDER,
        &json!({ "playlists": [OWNED, format!(" {COLLABORATED} ")] }),
    )
    .await;

    response.assert_status(204);
    assert_eq!(response.text(), "");
    assert_eq!(
        attached().await,
        [
            format!("{FOLDER} {KEPT}"),
            format!("{FOLDER} {OTHERS}"),
            format!("{SECOND_FOLDER} {OWNED}"),
            format!("{SECOND_FOLDER} {COLLABORATED}"),
            format!("{OTHERS_FOLDER} {OWNED}"),
        ],
    );
}

#[laravel::test(app = create)]
async fn store_refuses_a_repeated_playlist_and_keeps_the_folders(app: Application) {
    seed().await;
    let before = attached().await;

    let response = post(&app, SECOND_FOLDER, &json!({ "playlists": [KEPT, KEPT] })).await;

    response
        .assert_status(500)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), SERVER_ERROR);
    assert_eq!(attached().await, before);
}

#[laravel::test(app = create)]
async fn store_validates_then_authorizes(app: Application) {
    seed().await;
    let before = attached().await;

    for (folder_id, body, status, expected) in [
        (OTHERS_FOLDER, json!({}), 422, REQUIRED),
        (FOLDER, json!({ "playlists": OWNED }), 422, NOT_AN_ARRAY),
        (
            FOLDER,
            json!({ "playlists": [KEPT, OTHERS] }),
            422,
            NOT_OWNED,
        ),
        (
            OTHERS_FOLDER,
            json!({ "playlists": [KEPT] }),
            403,
            "{\n    \"message\": \"This action is unauthorized.\"\n}",
        ),
        (
            "99999999",
            json!({}),
            404,
            "{\n    \"message\": \"No query results for model [App\\\\Models\\\\PlaylistFolder] 99999999\"\n}",
        ),
    ] {
        let response = post(&app, folder_id, &body).await;

        response
            .assert_status(status)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), expected, "{body}");
    }
    assert_eq!(attached().await, before);
}

#[laravel::test(app = create)]
async fn store_refuses_a_guest_or_a_forged_token(app: Application) {
    seed().await;
    let before = attached().await;
    let url = format!("/api/playlist-folders/{SECOND_FOLDER}/playlists");

    for request in [
        app.post(&url),
        app.post(&url).header("Authorization", "Bearer 1|futago-2"),
    ] {
        let response = request
            .header("Host", "127.0.0.1:8014")
            .json(json!({ "playlists": [KEPT] }))
            .await;

        response.assert_status(401);
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert_eq!(attached().await, before);
}

#[laravel::test(app = create)]
async fn moves_only_the_given_playlists_out_of_the_folder(app: Application) {
    seed().await;

    let response = delete(
        &app,
        FOLDER,
        &json!({ "playlists": [OWNED, format!(" {COLLABORATED} "), OWNED] }),
    )
    .await;

    response.assert_status(204);
    assert_eq!(response.text(), "");
    assert_eq!(
        attached().await,
        [
            format!("{FOLDER} {KEPT}"),
            format!("{FOLDER} {OTHERS}"),
            format!("{SECOND_FOLDER} {OWNED}"),
            format!("{OTHERS_FOLDER} {OWNED}"),
        ],
    );
    let playlists = db::query!("SELECT id FROM playlists")
        .select_as::<String>()
        .await
        .unwrap();
    assert_eq!(playlists.len(), 4);
    let audits = db::query!("SELECT event FROM audits")
        .select_as::<String>()
        .await
        .unwrap();
    assert!(audits.is_empty());
}

#[laravel::test(app = create)]
async fn a_playlist_outside_the_folder_is_ignored(app: Application) {
    seed().await;
    let before = attached().await;

    delete(&app, SECOND_FOLDER, &json!({ "playlists": { "a": KEPT } }))
        .await
        .assert_status(204);

    assert_eq!(attached().await, before);
}

#[laravel::test(app = create)]
async fn refuses_invalid_playlists_like_the_form_request(app: Application) {
    seed().await;
    let before = attached().await;

    for (body, expected) in [
        (json!({}), REQUIRED),
        (json!({ "playlists": null }), REQUIRED),
        (json!({ "playlists": " " }), REQUIRED),
        (json!({ "playlists": [] }), REQUIRED),
        (json!({ "playlists": OWNED }), NOT_AN_ARRAY),
        (json!({ "playlists": OTHERS }), NOT_AN_ARRAY_NOR_OWNED),
        (json!({ "playlists": false }), NOT_AN_ARRAY_NOR_OWNED),
        (json!({ "playlists": [OWNED, OTHERS] }), NOT_OWNED),
        (json!({ "playlists": [OWNED, null] }), NOT_OWNED),
        (json!({ "playlists": [12] }), NOT_OWNED),
        (json!({ "playlists": ["missing\u{0}"] }), NOT_OWNED),
    ] {
        let response = delete(&app, FOLDER, &body).await;

        response
            .assert_status(422)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), expected, "{body}");
    }
    assert_eq!(attached().await, before);
}

#[laravel::test(app = create)]
async fn nested_playlists_are_a_server_error(app: Application) {
    seed().await;

    let response = delete(&app, FOLDER, &json!({ "playlists": [OWNED, [OWNED]] })).await;

    response
        .assert_status(500)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), SERVER_ERROR);
}

#[laravel::test(app = create)]
async fn nested_playlists_of_a_user_without_any_fail_only_when_alone(app: Application) {
    seed_users_and_folders().await;

    let alone = delete(&app, FOLDER, &json!({ "playlists": [["a"]] })).await;
    alone.assert_status(500);
    assert_eq!(alone.text(), SERVER_ERROR);

    let several = delete(&app, FOLDER, &json!({ "playlists": [["a"], "b"] })).await;
    several.assert_status(422);
    assert_eq!(several.text(), NOT_OWNED);
}

#[laravel::test(app = create)]
async fn another_users_folder_is_refused_only_after_validation(app: Application) {
    seed().await;
    let before = attached().await;

    let invalid = delete(&app, OTHERS_FOLDER, &json!({})).await;
    invalid.assert_status(422);
    assert_eq!(invalid.text(), REQUIRED);

    let forbidden = delete(&app, OTHERS_FOLDER, &json!({ "playlists": [OWNED] })).await;
    forbidden
        .assert_status(403)
        .assert_header("content-type", "application/json");
    assert_eq!(
        forbidden.text(),
        "{\n    \"message\": \"This action is unauthorized.\"\n}",
    );
    assert_eq!(attached().await, before);
}

#[laravel::test(app = create)]
async fn a_missing_folder_is_the_model_not_found_404_before_validation(app: Application) {
    seed().await;

    for id in ["0b9d7a3e-1c1f-4f1e-8a51-6f1f4b7c2d99", "99999999"] {
        let response = delete(&app, id, &json!({})).await;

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
async fn a_guest_or_a_forged_token_gets_koels_unauthenticated_body(app: Application) {
    seed().await;
    let before = attached().await;
    let url = format!("/api/playlist-folders/{FOLDER}/playlists");

    for request in [
        app.delete(&url),
        app.delete(&url)
            .header("Authorization", "Bearer 1|futago-2"),
    ] {
        let response = request
            .header("Host", "127.0.0.1:8014")
            .json(json!({ "playlists": [OWNED] }))
            .await;

        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert_eq!(attached().await, before);
}

#[laravel::test(app = create)]
async fn reads_playlists_from_the_query_string(app: Application) {
    seed().await;

    for (query, status) in [
        (format!("playlists={KEPT}"), 422),
        (format!("playlists%5B%5D={KEPT}"), 204),
    ] {
        app.delete(format!("/api/playlist-folders/{FOLDER}/playlists?{query}"))
            .header("Host", "127.0.0.1:8014")
            .header("Authorization", TOKEN_USER_1)
            .await
            .assert_status(status);
    }

    assert!(!attached().await.contains(&format!("{FOLDER} {KEPT}")));
}
