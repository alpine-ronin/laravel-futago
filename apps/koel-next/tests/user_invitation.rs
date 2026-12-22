use laravel::db::{self, values};
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};

const TOKEN: &str = "6c2b4a10-8a63-4c1e-9a3e-0e8f3b8c1d2e";

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

fn days_ago(days: i64) -> Timestamp {
    laravel::now().checked_sub(days.days()).unwrap().timestamp()
}

async fn seed_prospect(invited_at: Timestamp) {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    db::table("users")
        .insert(values! {
            id: 2,
            name: "",
            email: "invitee@koel.test",
            password: "",
            avatar: "https://cdn.koel.test/avatars/invitee.png",
            public_id: "0b6c7e43-2f1a-4b8e-9d55-1a2b3c4d5e6f",
            organization_id: "01jf0000000000000000000000",
            invitation_token: TOKEN,
            invited_at: invited_at,
        })
        .await
        .unwrap();
}

#[laravel::test(app = create)]
async fn get_without_a_token_answers_phps_validation_error(app: Application) {
    let response = app
        .get("/api/invitations")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", "Bearer 1|futago-1")
        .await;

    response
        .assert_status(422)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-invitations/req-17d028d9d010b850.json.body"),
    );
}

#[laravel::test(app = create)]
async fn head_without_a_token_answers_422_with_an_empty_body(app: Application) {
    let response = app
        .request(
            "HEAD".parse().expect("HEAD is a method"),
            "/api/invitations",
        )
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", "Bearer 1|futago-1")
        .await;

    response.assert_status(422);
    assert_eq!(
        response.text(),
        include_str!("php/get-api-invitations/req-04c8080961cbd552.json.body"),
    );
}

#[laravel::test(app = create)]
async fn an_array_token_is_not_a_string(app: Application) {
    let response = app
        .get("/api/invitations?token[]=abc")
        .header("Host", "127.0.0.1:8001")
        .await;

    response.assert_status(422);
    assert_eq!(
        response.text(),
        r#"{"message":"The token must be a string.","errors":{"token":["The token must be a string."]}}"#,
    );
}

#[laravel::test(app = create)]
async fn a_valid_token_answers_the_user_prospect_resource(app: Application) {
    seed_prospect(days_ago(6)).await;

    let response = app
        .get(format!("/api/invitations?token={TOKEN}"))
        .header("Host", "127.0.0.1:8001")
        .await;

    response
        .assert_status(200)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        r#"{"type":"users","id":"0b6c7e43-2f1a-4b8e-9d55-1a2b3c4d5e6f","name":"","email":"invitee@koel.test","avatar":"https:\/\/cdn.koel.test\/avatars\/invitee.png","role":"user","is_prospect":true}"#,
    );
}

#[laravel::test(app = create)]
async fn an_expired_invitation_answers_404(app: Application) {
    seed_prospect(days_ago(8)).await;

    let response = app
        .get(format!("/api/invitations?token={TOKEN}"))
        .header("Host", "127.0.0.1:8001")
        .await;

    response.assert_status(404);
    assert_eq!(
        response.text(),
        r#"{"message":"The invitation token is invalid."}"#,
    );
}

#[laravel::test(app = create)]
async fn an_unknown_token_answers_404(app: Application) {
    seed_prospect(days_ago(1)).await;

    app.get("/api/invitations?token=unknown")
        .header("Host", "127.0.0.1:8001")
        .await
        .assert_status(404);
}

const HOST: &str = "127.0.0.1:8001";
const ADMIN_TOKEN: &str = "Bearer 1|futago-1";
const PROSPECT_EMAIL: &str = "invitee@koel.test";
const FORBIDDEN: &str = "{\n    \"message\": \"This action is unauthorized.\"\n}";
const NOT_FOUND: &str = "{\n    \"message\": \"The invitation token is invalid.\"\n}";

/// Under `public/`, apart from the images of a running app.
const IMAGES_DIR: &str = "futago-test-invitation-images";

fn create_with_images_dir() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("STORAGE_DRIVER", "local"),
            ("BACKUP_ON_DELETE", "true"),
            ("IMAGE_STORAGE_DRIVER", "local"),
            ("IMAGE_STORAGE_DIR", IMAGES_DIR),
        ])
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

/// The prospect, user 2, then in the same organization the admin, user 1, and user 3, who has no
/// role.
async fn seed_revocation() {
    seed_prospect(days_ago(8)).await;
    for (id, name) in [(1, "admin"), (3, "member")] {
        db::table("users")
            .insert(values! {
                id: id,
                name: name,
                email: format!("{name}@koel.test"),
                organization_id: "01jf0000000000000000000000",
            })
            .await
            .unwrap();
        app::testing::seed_sanctum_token(id).await.unwrap();
    }
    db::table("roles")
        .insert(values! { id: 1, name: "admin", guard_name: "web" })
        .await
        .unwrap();
    db::table("permissions")
        .insert(values! { id: 1, name: "manage users", guard_name: "web" })
        .await
        .unwrap();
    db::table("role_has_permissions")
        .insert(values! { permission_id: 1, role_id: 1 })
        .await
        .unwrap();
    db::table("model_has_roles")
        .insert([
            values! { role_id: 1, model_type: "App\\Models\\User", model_id: 1 },
            values! { role_id: 1, model_type: "App\\Models\\User", model_id: 2 },
        ])
        .await
        .unwrap();
}

#[laravel::test(app = create)]
async fn revoke_answers_guests_and_forged_tokens_with_401(app: Application) {
    seed_revocation().await;

    for token in [None, Some("Bearer 1|futago-2")] {
        let mut request = app.delete("/api/invitations").header("Host", HOST);
        if let Some(token) = token {
            request = request.header("Authorization", token);
        }
        let response = request
            .json(serde_json::json!({ "email": PROSPECT_EMAIL }))
            .await;

        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert_eq!(select_strings!("SELECT name FROM users").len(), 3);
}

#[laravel::test(app = create)]
async fn revoke_validates_the_email_before_checking_the_permission(app: Application) {
    seed_revocation().await;
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000001", name: "Other" })
        .await
        .unwrap();
    db::table("users")
        .insert(values! {
            id: 4,
            name: "",
            email: "outsider@koel.test",
            organization_id: "01jf0000000000000000000001",
            invitation_token: "other",
        })
        .await
        .unwrap();

    const REQUIRED: &str = "The email field is required.";
    const INVALID: &str = "The email must be a valid email address.";
    for (body, message) in [
        (serde_json::json!({}), REQUIRED),
        (serde_json::json!({ "email": "  " }), REQUIRED),
        (serde_json::json!({ "email": "foo" }), INVALID),
        (serde_json::json!({ "email": 12 }), INVALID),
        (serde_json::json!({ "email": [PROSPECT_EMAIL] }), INVALID),
        (
            serde_json::json!({ "email": "outsider@koel.test" }),
            "The email has already been taken.",
        ),
    ] {
        for token in [ADMIN_TOKEN, "Bearer 3|futago-3"] {
            let response = app
                .delete("/api/invitations")
                .header("Host", HOST)
                .header("Authorization", token)
                .json(&body)
                .await;

            response
                .assert_status(422)
                .assert_header("content-type", "application/json");
            assert_eq!(
                response.text(),
                format!(r#"{{"message":"{message}","errors":{{"email":["{message}"]}}}}"#),
                "{body}",
            );
        }
    }
    assert_eq!(select_strings!("SELECT name FROM users").len(), 4);
}

#[laravel::test(app = create)]
async fn revoke_refuses_a_user_who_cannot_manage_users(app: Application) {
    seed_revocation().await;

    for email in [PROSPECT_EMAIL, "nobody@koel.test"] {
        let response = app
            .delete("/api/invitations")
            .header("Host", HOST)
            .header("Authorization", "Bearer 3|futago-3")
            .json(serde_json::json!({ "email": email }))
            .await;

        response
            .assert_status(403)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), FORBIDDEN);
    }
    assert_eq!(select_strings!("SELECT name FROM users").len(), 3);
}

#[laravel::test(app = create)]
async fn revoke_answers_404_unless_the_email_is_a_prospects(app: Application) {
    seed_revocation().await;

    for email in ["nobody@koel.test", "member@koel.test"] {
        let response = app
            .delete("/api/invitations")
            .header("Host", HOST)
            .header("Authorization", ADMIN_TOKEN)
            .json(serde_json::json!({ "email": email }))
            .await;

        response
            .assert_status(404)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), NOT_FOUND, "{email}");
    }
    assert_eq!(select_strings!("SELECT name FROM users").len(), 3);
    assert!(select_strings!("SELECT event FROM audits").is_empty());
}

#[laravel::test(app = create)]
async fn revoke_deletes_the_prospect_with_its_roles_and_audits_it(app: Application) {
    seed_revocation().await;
    db::query!(
        "UPDATE users SET invited_at = '2026-01-02 03:04:05', invited_by_id = 1 WHERE id = 2"
    )
    .update()
    .await
    .unwrap();

    let response = app
        .delete("/api/invitations")
        .header("Host", HOST)
        .header("User-Agent", "Futago")
        .header("Authorization", ADMIN_TOKEN)
        .json(serde_json::json!({ "email": format!(" {PROSPECT_EMAIL} ") }))
        .await;

    response.assert_status(204);
    assert_eq!(response.text(), "");
    assert_eq!(
        select_strings!("SELECT id::text FROM users ORDER BY id"),
        ["1", "3"],
    );
    assert_eq!(
        select_strings!("SELECT model_id::text FROM model_has_roles"),
        ["1"],
    );
    assert_eq!(
        select_strings!(
            "SELECT concat_ws(' ', event, auditable_type, auditable_id, user_type, user_id, url, \
             user_agent, old_values, new_values) FROM audits"
        ),
        [concat!(
            r"deleted App\Models\User 2 App\Models\User 1 http://127.0.0.1:8001/api/invitations ",
            r#"Futago {"id":2,"name":"","email":"invitee@koel.test","preferences":null,"#,
            r#""invited_at":"2026-01-02 03:04:05","invitation_accepted_at":null,"#,
            r#""invited_by_id":1,"avatar":"https:\/\/cdn.koel.test\/avatars\/invitee.png","#,
            r#""sso_provider":null,"sso_id":null,"#,
            r#""public_id":"0b6c7e43-2f1a-4b8e-9d55-1a2b3c4d5e6f","#,
            r#""organization_id":"01jf0000000000000000000000","subsonic_api_key":null,"#,
            r#""subsonic_api_key_hash":null,"two_factor_secret":null,"#,
            r#""two_factor_recovery_codes":null,"two_factor_confirmed_at":null,"#,
            r#""deletion_requested_at":null} []"#,
        )],
    );
}

#[laravel::test(app = create_with_images_dir)]
async fn revoke_removes_the_prospects_files(app: Application) {
    let images_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("public")
        .join(IMAGES_DIR);
    let uploads_dir = images_dir.join("__KOEL_UPLOADS_$2__");
    std::fs::create_dir_all(&uploads_dir).unwrap();
    let avatar = images_dir.join("avatar.webp");
    let upload = uploads_dir.join("song.mp3");
    let transcode = uploads_dir.join("song.m4a");
    for file in [&avatar, &upload, &transcode] {
        std::fs::write(file, "content").unwrap();
    }

    seed_revocation().await;
    db::query!("UPDATE users SET avatar = 'avatar.webp' WHERE id = 2")
        .update()
        .await
        .unwrap();
    db::table("artists")
        .insert(values! { id: "artist", name: "Artist", user_id: 2 })
        .await
        .unwrap();
    db::table("albums")
        .insert(values! { id: "album", name: "Album", artist_id: "artist", user_id: 2 })
        .await
        .unwrap();
    db::table("songs")
        .insert(values! {
            id: "song",
            title: "Song",
            length: 1.0,
            lyrics: "",
            path: upload.to_str().unwrap(),
            mtime: 1,
            owner_id: 2,
            album_id: "album",
            artist_id: "artist",
        })
        .await
        .unwrap();
    db::table("transcodes")
        .insert(values! {
            id: "0c000000-0000-4000-8000-000000000001",
            song_id: "song",
            bit_rate: 128,
            location: transcode.to_str().unwrap(),
            hash: "hash",
        })
        .await
        .unwrap();

    // The email comes from the query string, which `input()` reads on a DELETE too.
    let response = app
        .delete(format!("/api/invitations?email={PROSPECT_EMAIL}"))
        .header("Host", HOST)
        .header("Authorization", ADMIN_TOKEN)
        .await;

    let backed_up = uploads_dir.join("song.mp3.bak").exists();
    let remaining = [&avatar, &upload, &transcode].map(|file| file.exists());
    std::fs::remove_dir_all(&images_dir).unwrap();

    response.assert_status(204);
    assert!(backed_up);
    assert_eq!(remaining, [false; 3]);
    assert!(select_strings!("SELECT id FROM songs").is_empty());
}
