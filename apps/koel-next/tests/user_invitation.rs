use std::time::Duration;

use app::http::handlers::user_invitation::UserInvite;
use laravel::db::{self, values};
use laravel::http::client;
use laravel::mail;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde_json::{Value, json};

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

const APP_KEY: &str = "base64:NObpYeJPZGYzFbO6ACVLDgnCiyMjW6xEnE2PpoezaOg=";
const MEMBER_TOKEN: &str = "Bearer 3|futago-3";
const SERVER_ERROR: &str = "{\n    \"message\": \"Server Error\"\n}";

/// 2026-01-02 03:04:05 UTC.
const NOW: i64 = 1_767_323_045;

fn create_with_app_key() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_KEY", APP_KEY),
            ("APP_URL", "http://koel.test"),
            ("CLEAN_URLS_ENABLED", "false"),
        ])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

/// Without its API key, the mailer fails before it sends any request.
fn create_with_failing_mailer() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_KEY", APP_KEY),
            ("MAIL_MAILER", "resend"),
            ("RESEND_API_KEY", ""),
        ])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

/// `seed_revocation()`, the admin named with HTML, every role, and new users from id 10.
async fn seed_invitor() {
    seed_revocation().await;
    db::table("roles")
        .insert([
            values! { id: 2, name: "manager", guard_name: "web" },
            values! { id: 3, name: "user", guard_name: "web" },
            values! { id: 4, name: "guest", guard_name: "web" },
        ])
        .await
        .unwrap();
    db::query!("UPDATE users SET name = 'Flavio <b>' WHERE id = 1")
        .update()
        .await
        .unwrap();
    select_strings!("SELECT setval('users_id_seq', 9)::text");
}

/// Makes the admin, user 1, a manager who can still manage users.
async fn demote_admin_to_manager() {
    db::query!("UPDATE model_has_roles SET role_id = 2 WHERE model_id = 1")
        .update()
        .await
        .unwrap();
    db::table("role_has_permissions")
        .insert(values! { permission_id: 1, role_id: 2 })
        .await
        .unwrap();
}

async fn activate_plus() {
    db::table("licenses")
        .insert(values! { id: 100, key: "unread", hash: "hash", instance: "{}", meta: "{}" })
        .await
        .unwrap();
    app::models::license::cache_status(100, true, Duration::from_secs(60))
        .await
        .unwrap();
}

async fn invite(app: &Application, token: &str, body: Value) -> TestResponse {
    app.post("/api/invitations")
        .header("Host", HOST)
        .header("User-Agent", "Futago")
        .header("Authorization", token)
        .json(&body)
        .await
}

/// Only the seeded users, and no audit.
async fn assert_nobody_invited() {
    assert_eq!(
        select_strings!("SELECT id::text FROM users ORDER BY id"),
        ["1", "2", "3"],
    );
    assert!(select_strings!("SELECT event FROM audits").is_empty());
}

#[laravel::test(app = create_with_app_key)]
async fn invite_creates_the_prospects_with_their_role_audits_and_mails_them(app: Application) {
    seed_invitor().await;
    app.travel_to(Timestamp::from_second(NOW).unwrap());
    let mails = mail::fake();

    let response = invite(
        &app,
        ADMIN_TOKEN,
        json!({ "emails": [" foo@bar.io ", "bar@baz.ai"], "role": "admin" }),
    )
    .await;

    response
        .assert_status(200)
        .assert_header("content-type", "application/json");
    let public_ids = select_strings!("SELECT public_id FROM users WHERE id >= 10 ORDER BY id");
    let tokens = select_strings!("SELECT invitation_token FROM users WHERE id >= 10 ORDER BY id");
    let [foo, bar] = public_ids.as_slice() else {
        panic!("two users were created: {public_ids:?}");
    };
    let resource = |id: &str, email: &str, hash: &str| {
        format!(
            r#"{{"type":"users","id":"{id}","name":"","email":"{email}","avatar":"https:\/\/www.gravatar.com\/avatar\/{hash}?s=192&d=robohash","role":"admin","is_prospect":true}}"#
        )
    };
    let hashes = select_strings!(
        "SELECT encode(sha256(convert_to(email, 'UTF8')), 'hex') FROM users \
         WHERE id >= 10 ORDER BY id"
    );
    assert_eq!(
        response.text(),
        format!(
            "[{},{}]",
            resource(foo, "foo@bar.io", &hashes[0]),
            resource(bar, "bar@baz.ai", &hashes[1]),
        ),
    );

    assert_eq!(
        select_strings!(
            "SELECT concat_ws('|', id, name, email, organization_id, invited_by_id, invited_at, \
             created_at, updated_at) FROM users WHERE id >= 10 ORDER BY id"
        ),
        ["10||foo@bar.io", "11||bar@baz.ai"].map(|user| format!(
            "{user}|01jf0000000000000000000000|1|2026-01-02 03:04:05|2026-01-02 03:04:05|\
             2026-01-02 03:04:05"
        )),
    );
    assert_eq!(
        select_strings!(
            "SELECT concat_ws(' ', role_id, model_type, model_id) FROM model_has_roles \
             WHERE model_id >= 10 ORDER BY model_id"
        ),
        ["1 App\\Models\\User 10", "1 App\\Models\\User 11"],
    );
    let password = select_strings!("SELECT password FROM users WHERE id = 10").remove(0);
    assert!(laravel::hash::check("", &password).await);

    assert_eq!(
        select_strings!(
            "SELECT concat_ws(' ', event, auditable_type, auditable_id, user_type, user_id, url, \
             user_agent, old_values) FROM audits ORDER BY id"
        ),
        ["10", "11"].map(|id| format!(
            "created App\\Models\\User {id} App\\Models\\User 1 http://{HOST}/api/invitations \
             Futago []"
        )),
    );
    let api_key = select_strings!("SELECT subsonic_api_key FROM users WHERE id = 10").remove(0);
    let api_key_hash =
        select_strings!("SELECT subsonic_api_key_hash FROM users WHERE id = 10").remove(0);
    assert_eq!(laravel::crypt::decrypt_string(&api_key).unwrap().len(), 36);
    assert_eq!(
        select_strings!("SELECT new_values FROM audits ORDER BY id")[0],
        format!(
            r#"{{"name":"","email":"foo@bar.io","invited_by_id":1,"invited_at":"2026-01-02T03:04:05.000000Z","organization_id":"01jf0000000000000000000000","public_id":"{foo}","subsonic_api_key":"{}","subsonic_api_key_hash":"{api_key_hash}","id":10}}"#,
            api_key.replace('/', "\\/"),
        ),
    );

    let sent = mails.sent::<UserInvite>();
    assert_eq!(sent.len(), 2);
    for ((mail, email), token) in sent.iter().zip(["foo@bar.io", "bar@baz.ai"]).zip(&tokens) {
        assert!(mail.has_to(email));
        assert_eq!(mail.subject(), "Invitation to join Koel");
        assert_eq!(
            mail.mailable().url,
            format!("http://koel.test/#/invitation/accept/{token}"),
        );
        let html = mail.html().unwrap();
        assert!(html.contains("Flavio &lt;b&gt; has invited you to join them on Koel."));
    }
}

#[laravel::test(app = create_with_app_key)]
async fn invite_keeps_the_keys_of_an_emails_object_and_accepts_an_empty_list(app: Application) {
    seed_invitor().await;
    let mails = mail::fake();

    let response = invite(&app, ADMIN_TOKEN, json!({ "emails": [], "role": "user" })).await;
    response.assert_status(200);
    assert_eq!(response.text(), "[]");
    mails.assert_nothing_sent();
    assert_nobody_invited().await;

    let response = invite(
        &app,
        ADMIN_TOKEN,
        json!({ "emails": { "first": "foo@bar.io" }, "role": "user" }),
    )
    .await;
    response.assert_status(200);
    let body: Value = serde_json::from_str(&response.text()).unwrap();
    assert_eq!(body["first"]["email"], "foo@bar.io");
    assert_eq!(body["first"]["role"], "user");
}

#[laravel::test(app = create_with_app_key)]
async fn invite_answers_guests_and_forged_tokens_with_401(app: Application) {
    seed_invitor().await;
    let body = json!({ "emails": ["foo@bar.io"], "role": "user" });

    for request in [
        app.post("/api/invitations"),
        app.post("/api/invitations")
            .header("Authorization", "Bearer 1|futago-2"),
    ] {
        let response = request.header("Host", HOST).json(&body).await;

        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert_nobody_invited().await;
}

#[laravel::test(app = create_with_app_key)]
async fn invite_refuses_a_user_who_cannot_manage_users(app: Application) {
    seed_invitor().await;
    let mails = mail::fake();

    for body in [
        json!({ "emails": ["foo@bar.io"], "role": "user" }),
        json!({ "role": "user" }),
    ] {
        let response = invite(&app, MEMBER_TOKEN, body).await;

        response
            .assert_status(403)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), FORBIDDEN);
    }
    mails.assert_nothing_sent();
    assert_nobody_invited().await;
}

#[laravel::test(app = create_with_app_key)]
async fn invite_validates_the_role_then_each_email(app: Application) {
    seed_invitor().await;

    for (token, body, expected) in [
        (
            ADMIN_TOKEN,
            json!({}),
            r#"{"message":"The role field is required.","errors":{"role":["The role field is required."]}}"#,
        ),
        (
            ADMIN_TOKEN,
            json!({ "emails": ["foo@bar.io"], "role": "manager" }),
            r#"{"message":"Invalid role manager.","errors":{"role":["Invalid role manager."]}}"#,
        ),
        (
            MEMBER_TOKEN,
            json!({ "emails": ["foo@bar.io"], "role": "manager" }),
            r#"{"message":"Invalid role manager. (and 1 more error)","errors":{"role":["Invalid role manager.","The role manager is not manageable by the current user's role user."]}}"#,
        ),
        (
            ADMIN_TOKEN,
            json!({ "emails": ["foo@bar.io", " ", [], 12, "foo", PROSPECT_EMAIL], "role": " " }),
            r#"{"message":"The role field is required. (and 5 more errors)","errors":{"role":["The role field is required."],"emails.1":["The emails.1 field is required."],"emails.2":["The emails.2 field is required."],"emails.3":["The emails.3 must be a valid email address."],"emails.4":["The emails.4 must be a valid email address."],"emails.5":["The email invitee@koel.test is already registered."]}}"#,
        ),
    ] {
        let response = invite(&app, token, body.clone()).await;

        response
            .assert_status(422)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), expected, "{body}");
    }
    assert_nobody_invited().await;
}

#[laravel::test(app = create_with_app_key)]
async fn invite_prevents_a_role_escalation(app: Application) {
    seed_invitor().await;
    demote_admin_to_manager().await;

    let response = invite(
        &app,
        ADMIN_TOKEN,
        json!({ "emails": ["foo@bar.io"], "role": "admin" }),
    )
    .await;

    response.assert_status(422);
    assert_eq!(
        response.text(),
        r#"{"message":"The role admin is not manageable by the current user's role manager.","errors":{"role":["The role admin is not manageable by the current user's role manager."]}}"#,
    );
    assert_nobody_invited().await;
}

#[laravel::test(app = create_with_app_key)]
async fn invite_fails_like_php_on_input_its_rules_let_through(app: Application) {
    seed_invitor().await;
    let mails = mail::fake();

    for body in [
        json!({ "emails": ["foo@bar.io"], "role": "owner" }),
        json!({ "emails": ["foo@bar.io"], "role": ["admin"] }),
        json!({ "role": "user" }),
        json!({ "emails": "foo@bar.io", "role": "user" }),
        json!({ "emails": ["foo@bar.io", "foo@bar.io"], "role": "user" }),
    ] {
        let response = invite(&app, ADMIN_TOKEN, body.clone()).await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), SERVER_ERROR, "{body}");
    }
    mails.assert_nothing_sent();
    assert_nobody_invited().await;
}

#[laravel::test(app = create_with_failing_mailer)]
async fn invite_cancels_every_invitation_when_a_mail_fails(app: Application) {
    seed_invitor().await;

    let response = invite(
        &app,
        ADMIN_TOKEN,
        json!({ "emails": ["foo@bar.io"], "role": "user" }),
    )
    .await;

    response.assert_status(500);
    assert_eq!(response.text(), SERVER_ERROR);
    assert_nobody_invited().await;
}

#[laravel::test(app = create_with_app_key)]
async fn invite_accepts_every_role_and_uses_the_organizations_branding_on_plus(app: Application) {
    seed_invitor().await;
    activate_plus().await;
    db::table("settings")
        .insert(values! {
            organization_id: "01jf0000000000000000000000",
            key: "branding",
            value: r#"{"name":"Flavio FM","logo":null,"cover":null}"#,
        })
        .await
        .unwrap();
    let mails = mail::fake();

    let response = invite(
        &app,
        ADMIN_TOKEN,
        json!({ "emails": ["foo@bar.io"], "role": "manager" }),
    )
    .await;

    response.assert_status(200);
    let body: Value = serde_json::from_str(&response.text()).unwrap();
    assert_eq!(body[0]["role"], "manager");
    assert_eq!(
        mails.sent::<UserInvite>()[0].subject(),
        "Invitation to join Flavio FM",
    );
}

const PASSWORD: &str = " SuperSecretPassword ";

/// Without a database, which can't be refreshed in production.
fn create_production() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("APP_ENV", "production"), ("APP_URL", "http://koel.test")])
        .create()
}

fn acceptance() -> Value {
    json!({ "token": TOKEN, "name": " Bruce Dickinson ", "password": PASSWORD })
}

async fn accept(app: &Application, body: &Value) -> TestResponse {
    app.post("/api/invitations/accept")
        .header("Host", "koel.test")
        .header("User-Agent", "Futago")
        .json(body)
        .await
}

async fn is_still_prospect() -> bool {
    db::query!(
        "SELECT invitation_token IS NOT NULL AND name = '' AND password = '' \
         AND invitation_accepted_at IS NULL FROM users WHERE id = 2"
    )
    .select_one_as::<bool>()
    .await
    .unwrap()
    .unwrap()
}

#[laravel::test(app = create)]
async fn accept_names_the_prospect_and_logs_it_in_once(app: Application) {
    seed_prospect(days_ago(6)).await;

    let response = accept(&app, &acceptance()).await;

    response
        .assert_status(200)
        .assert_header("content-type", "application/json");
    let body: Value = serde_json::from_str(&response.text()).unwrap();
    let (api_token, audio_token) = (
        body["token"].as_str().unwrap(),
        body["audio-token"].as_str().unwrap(),
    );
    assert_eq!(
        response.text(),
        format!(r#"{{"token":"{api_token}","audio-token":"{audio_token}"}}"#),
    );
    assert_eq!(
        select_strings!(
            "SELECT concat_ws(' ', id, tokenable_type, tokenable_id, abilities) \
             FROM personal_access_tokens ORDER BY id"
        ),
        [
            format!(
                r#"{} App\Models\User 2 ["*"]"#,
                api_token.split('|').next().unwrap()
            ),
            format!(
                r#"{} App\Models\User 2 ["audio"]"#,
                audio_token.split('|').next().unwrap()
            ),
        ],
    );
    app.get("/api/me")
        .header("Authorization", format!("Bearer {api_token}"))
        .await
        .assert_status(200);

    assert_eq!(
        select_strings!(
            "SELECT name FROM users WHERE id = 2 AND invitation_token IS NULL \
             AND updated_at = invitation_accepted_at \
             AND abs(extract(epoch FROM (now() AT TIME ZONE 'UTC') - invitation_accepted_at)) < 60"
        ),
        ["Bruce Dickinson"],
    );
    let hash = select_strings!("SELECT password FROM users WHERE id = 2").remove(0);
    assert!(laravel::hash::check(PASSWORD, &hash).await);

    let accepted_at = select_strings!(
        "SELECT to_char(invitation_accepted_at, 'YYYY-MM-DD\"T\"HH24:MI:SS') FROM users WHERE id = 2"
    )
    .remove(0);
    let audits = select_strings!(
        "SELECT concat_ws(' ', event, auditable_id, coalesce(user_id::text, '-'), url, user_agent, \
         old_values, new_values) FROM audits"
    );
    assert_eq!(audits.len(), 1);
    assert!(
        audits[0].starts_with(&format!(
            r#"updated 2 - http://koel.test/api/invitations/accept Futago {{"name":"","invitation_accepted_at":null}} {{"name":"Bruce Dickinson","invitation_accepted_at":"{accepted_at}."#
        )),
        "{}",
        audits[0],
    );

    let again = accept(&app, &acceptance()).await;
    again.assert_status(404);
    assert_eq!(again.text(), NOT_FOUND);
}

#[laravel::test(app = create)]
async fn accept_answers_404_to_an_expired_or_unknown_token(app: Application) {
    seed_prospect(days_ago(8)).await;
    let mut unknown = acceptance();
    unknown["token"] = json!(12);

    for body in [acceptance(), unknown] {
        let response = accept(&app, &body).await;

        response
            .assert_status(404)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), NOT_FOUND, "{body}");
    }
    assert!(is_still_prospect().await);
}

#[laravel::test(app = create)]
async fn accept_validates_the_name_the_token_then_the_password(app: Application) {
    for (body, expected) in [
        (
            json!({}),
            r#"{"message":"The name field is required. (and 2 more errors)","errors":{"name":["The name field is required."],"token":["The token field is required."],"password":["The password field is required."]}}"#,
        ),
        (
            json!({ "name": " ", "token": [], "password": "       " }),
            r#"{"message":"The name field is required. (and 2 more errors)","errors":{"name":["The name field is required."],"token":["The token field is required."],"password":["The password field is required."]}}"#,
        ),
        (
            json!({ "name": "Bruce", "token": TOKEN, "password": "éàüöï" }),
            r#"{"message":"The password must be at least 6 characters.","errors":{"password":["The password must be at least 6 characters."]}}"#,
        ),
        (
            json!({ "name": "Bruce", "token": TOKEN, "password": 123 }),
            r#"{"message":"The password must be a string. (and 1 more error)","errors":{"password":["The password must be a string.","The password must be at least 6 characters."]}}"#,
        ),
    ] {
        let response = accept(&app, &body).await;

        response
            .assert_status(422)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), expected, "{body}");
    }
}

#[laravel::test(app = create)]
async fn accept_fails_like_php_on_input_its_rules_let_through(app: Application) {
    seed_prospect(days_ago(1)).await;

    for (field, value) in [
        ("token", json!([TOKEN])),
        ("name", json!(["Bruce"])),
        ("name", json!("a".repeat(192))),
    ] {
        let mut body = acceptance();
        body[field] = value;
        let response = accept(&app, &body).await;

        response.assert_status(500);
        assert_eq!(response.text(), SERVER_ERROR, "{body}");
    }
    assert!(is_still_prospect().await);
}

#[laravel::test(app = create)]
async fn accept_takes_a_form_and_only_72_bytes_of_the_password(app: Application) {
    seed_prospect(days_ago(1)).await;
    let password = "a".repeat(80);

    app.post("/api/invitations/accept")
        .form([("token", TOKEN), ("name", "Bruce"), ("password", &password)])
        .await
        .assert_status(200);

    let hash = select_strings!("SELECT password FROM users WHERE id = 2").remove(0);
    assert!(laravel::hash::check(&password, &hash).await);
}

#[laravel::test(app = create)]
async fn accept_issues_no_token_to_a_user_who_cannot_log_in(app: Application) {
    seed_prospect(days_ago(1)).await;

    db::query!("UPDATE users SET deletion_requested_at = now()")
        .update()
        .await
        .unwrap();
    let pending_deletion = accept(&app, &acceptance()).await;
    pending_deletion.assert_status(401);
    assert_eq!(pending_deletion.text(), r#"{"error":"Unauthenticated."}"#);

    db::query!("UPDATE users SET invitation_token = {TOKEN}, two_factor_confirmed_at = now()")
        .update()
        .await
        .unwrap();
    let two_factor = accept(&app, &acceptance()).await;
    two_factor.assert_status(500);
    assert_eq!(two_factor.text(), SERVER_ERROR);

    assert!(select_strings!("SELECT token FROM personal_access_tokens").is_empty());
}

#[laravel::test(app = create_production)]
async fn accept_requires_a_strong_password_that_never_leaked_in_production(app: Application) {
    let hash = futago_laravel::legacy_rate_limiter::sha1_hex("password-1").to_uppercase();
    let http = client::fake().with(
        "api.pwnedpasswords.com/*",
        client::response().body(format!("{}:3\r\n", &hash[5..])),
    );
    let mut body = acceptance();

    body["password"] = json!("été");
    let weak = accept(&app, &body).await;
    weak.assert_status(422);
    assert_eq!(
        weak.text(),
        r#"{"message":"The password must be at least 10 characters. (and 2 more errors)","errors":{"password":["The password must be at least 10 characters.","The password field must contain at least one symbol.","The password field must contain at least one number."]}}"#,
    );
    http.assert_nothing_sent();

    body["password"] = json!("password-1");
    let leaked = accept(&app, &body).await;
    leaked.assert_status(422);
    assert_eq!(
        leaked.text(),
        r#"{"message":"The given password has appeared in a data leak. Please choose a different password.","errors":{"password":["The given password has appeared in a data leak. Please choose a different password."]}}"#,
    );
}

#[laravel::test(app = create)]
async fn accept_throttles_the_eleventh_request_in_a_minute(app: Application) {
    for _ in 0..10 {
        accept(&app, &json!({})).await.assert_status(422);
    }

    accept(&app, &json!({})).await.assert_status(429);
}
