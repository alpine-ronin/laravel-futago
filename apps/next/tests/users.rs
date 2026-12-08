use std::time::{SystemTime, UNIX_EPOCH};

use hmac::{Hmac, KeyInit, Mac};
use laravel::db;
use laravel::http::client::Attachment;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use sha2::Sha256;

fn app_with_identity_secret() -> Application {
    app::testing::configure()
        .with_env("FUTAGO_IDENTITY_SECRET", "secret")
        .create()
}

fn signed_identity(user_id: i64) -> String {
    let issued_at = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let payload = format!("v1.{user_id}.{issued_at}");
    let mut mac = Hmac::<Sha256>::new_from_slice(b"secret").unwrap();
    mac.update(payload.as_bytes());
    format!("{payload}.{}", hex::encode(mac.finalize().into_bytes()))
}

/// The starter migrations lack Ping CRM's `accounts` table and user columns.
async fn seed_ping_crm() -> laravel::Result<i64> {
    let connection = db::default_connection()?;
    connection
        .schema()
        .create("accounts", |table| {
            table.id();
            table.string("name");
        })
        .await?;
    connection
        .schema()
        .alter("users", |table| {
            table.drop_column("name");
            table.big_integer("account_id").nullable();
            table.string("first_name").nullable();
            table.string("last_name").nullable();
            table.boolean("owner").nullable();
            table.string("photo_path").nullable();
            table.soft_deletes();
        })
        .await?;
    db::query!("INSERT INTO accounts (id, name) VALUES (1, 'Acme Corporation'), (2, 'Other')")
        .insert()
        .await?;
    db::query!(
        "INSERT INTO users (id, account_id, first_name, last_name, email, password, owner, photo_path) VALUES
         (1, 1, 'John', 'Doe', 'johndoe@example.com', 'secret', TRUE, NULL),
         (2, 1, 'Jane', 'Adams', 'jane@example.com', 'secret', FALSE, 'users/jane.jpg'),
         (3, 1, 'Zed', 'Adams', 'zed@example.com', 'secret', FALSE, NULL),
         (4, 2, 'Other', 'Person', 'other@example.com', 'secret', TRUE, NULL)"
    )
    .insert()
    .await?;
    db::query!("SELECT setval(pg_get_serial_sequence('users', 'id'), 4)")
        .scalar::<i64>()
        .await?;
    Ok(1)
}

async fn delete_zed() -> laravel::Result<()> {
    db::query!("UPDATE users SET deleted_at = CURRENT_TIMESTAMP WHERE id = 3")
        .update()
        .await?;
    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_users_index_requires_a_signed_identity(app: Application) {
    app.get("/users").await.assert_redirect_to("/login");
    app.get("/users?role=owner")
        .header("X-Futago-Identity", "1")
        .await
        .assert_redirect_to("/login");
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_user_create_page_requires_a_signed_identity(app: Application) {
    app.get("/users/create").await.assert_redirect_to("/login");
    app.get("/users/create")
        .header("X-Futago-Identity", "1")
        .await
        .assert_redirect_to("/login");
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_sees_the_user_create_page(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;

    app.get("/users/create")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_status(200)
        .assert_inertia()
        .component("Users/Create");

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_user_edit_page_requires_a_signed_identity(app: Application) {
    app.get("/users/2/edit").await.assert_redirect_to("/login");
    app.get("/users/abc/edit")
        .header("X-Futago-Identity", "1")
        .await
        .assert_redirect_to("/login");
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_user_edit_page_shows_the_user_with_a_60px_photo(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;

    app.get("/users/2/edit")
        .header("Host", "crm.test")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_status(200)
        .assert_inertia()
        .component("Users/Edit")
        .equals(
            "user",
            json!({
                "id": 2,
                "first_name": "Jane",
                "last_name": "Adams",
                "email": "jane@example.com",
                "owner": false,
                "photo": "http://crm.test/img/users/jane.jpg?w=60&h=60&fit=crop",
                "deleted_at": null,
            }),
        );

    app.get("/users/1/edit")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_status(200)
        .assert_inertia()
        .equals("user.owner", json!(true))
        .equals("user.photo", json!(null));

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_user_edit_page_binds_trashed_users_from_any_account(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;
    db::query!("UPDATE users SET deleted_at = '2024-01-02 03:04:05.123456' WHERE id = 3")
        .update()
        .await?;

    app.get("/users/3/edit")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_status(200)
        .assert_inertia()
        .component("Users/Edit")
        .equals("user.deleted_at", json!("2024-01-02T03:04:05.123456Z"));

    app.get("/users/4/edit")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_status(200)
        .assert_inertia()
        .equals("user.first_name", json!("Other"));

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_user_edit_page_is_not_found_for_a_missing_or_malformed_user(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;

    for uri in ["/users/999/edit", "/users/abc/edit"] {
        app.get(uri)
            .header("X-Futago-Identity", signed_identity(user_id))
            .await
            .assert_status(404);
    }

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_sees_their_accounts_users_ordered_by_name(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;

    app.get("/users")
        .header("Host", "crm.test")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_status(200)
        .assert_inertia()
        .component("Users/Index")
        .equals("filters", json!({"search": null, "role": null, "trashed": null}))
        .has_count("users", 3)
        .equals(
            "users.0",
            json!({
                "id": 2,
                "name": "Jane Adams",
                "email": "jane@example.com",
                "owner": false,
                "photo": "http://crm.test/img/users/jane.jpg?w=40&h=40&fit=crop",
                "deleted_at": null,
            }),
        )
        .equals("users.1.name", "Zed Adams")
        .equals("users.2.name", "John Doe")
        .equals("users.2.owner", true)
        .equals("users.2.photo", Value::Null);

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_can_search_and_filter_users_by_role(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;

    app.get("/users?search=jane")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_inertia()
        .equals("filters.search", "jane")
        .has_count("users", 1)
        .equals("users.0.name", "Jane Adams");

    app.get("/users?role=owner")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_inertia()
        .equals("filters.role", "owner")
        .has_count("users", 1)
        .equals("users.0.name", "John Doe");

    app.get("/users?role=user")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_inertia()
        .has_count("users", 2);

    app.get("/users?role=admin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_inertia()
        .has_count("users", 3);

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn deleted_users_are_hidden_unless_trashed_is_requested(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;
    delete_zed().await?;

    app.get("/users")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_inertia()
        .has_count("users", 2);

    app.get("/users?trashed=with")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_inertia()
        .equals("filters.trashed", "with")
        .has_count("users", 3)
        .has("users.1.deleted_at");

    app.get("/users?trashed=only")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_inertia()
        .has_count("users", 1)
        .equals("users.0.name", "Zed Adams");

    Ok(())
}

async fn stored_password(email: &str) -> laravel::Result<String> {
    let password = db::query!("SELECT password FROM users WHERE email = {email}")
        .scalar::<String>()
        .await?;
    Ok(password.expect("the user exists"))
}

async fn stored_photo_path(email: &str) -> laravel::Result<String> {
    let photo_path = db::query!("SELECT photo_path FROM users WHERE email = {email}")
        .scalar::<String>()
        .await?;
    Ok(photo_path.expect("the user has a photo"))
}

#[laravel::test(app = app_with_identity_secret)]
async fn user_submission_requires_a_signed_identity(app: Application) {
    app.post("/users")
        .header("Sec-Fetch-Site", "same-origin")
        .form([("first_name", "Ada")])
        .await
        .assert_redirect_to("/login");
    app.post("/users")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", "1")
        .form([("first_name", "Ada")])
        .await
        .assert_redirect_to("/login");
}

#[laravel::test(app = app_with_identity_secret)]
async fn user_submission_rejects_a_cross_site_request_without_a_csrf_token(app: Application) {
    app.post("/users")
        .header("Sec-Fetch-Site", "cross-site")
        .await
        .assert_status(419);
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_can_create_a_user_in_their_account(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;

    app.post("/users")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/users/create")
        .form([
            ("first_name", "  Ada  "),
            ("last_name", "Lovelace"),
            ("email", "ada@example.com"),
            ("password", " secret "),
            ("owner", "1"),
            ("photo", ""),
        ])
        .await
        .assert_redirect_to("/users")
        .assert_session_has("success", "User created.");

    app.assert_database_has(
        "users",
        json!({
            "account_id": 1,
            "first_name": "Ada",
            "last_name": "Lovelace",
            "email": "ada@example.com",
            "owner": true,
            "photo_path": null,
            "deleted_at": null,
        }),
    )
    .await;
    app.assert_database_missing("users", json!({"email": "ada@example.com", "created_at": null}))
        .await;
    app.assert_database_missing("users", json!({"email": "ada@example.com", "updated_at": null}))
        .await;
    let password = stored_password("ada@example.com").await?;
    assert!(password.starts_with("$2y$04$"), "a bcrypt hash");
    assert!(
        laravel::hash::check(" secret ", &password).await,
        "passwords are not trimmed"
    );

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_missing_password_is_stored_as_the_hash_of_an_empty_string_like_php(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;

    app.post("/users")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/users/create")
        .json(json!({
            "first_name": "Ada",
            "last_name": "Lovelace",
            "email": "ada@example.com",
            "password": null,
            "owner": false,
            "photo": null,
        }))
        .await
        .assert_redirect_to("/users");

    app.assert_database_has("users", json!({"email": "ada@example.com", "owner": false}))
        .await;
    let password = stored_password("ada@example.com").await?;
    assert!(laravel::hash::check("", &password).await);

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_current_bcrypt_hash_is_stored_as_is_like_php(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;
    let hash = laravel::hash::make("secret").await?.into_string();

    app.post("/users")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/users/create")
        .json(json!({
            "first_name": "Ada",
            "last_name": "Lovelace",
            "email": "ada@example.com",
            "password": hash,
            "owner": 0,
        }))
        .await
        .assert_redirect_to("/users");

    assert_eq!(stored_password("ada@example.com").await?, hash);

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_photo_is_stored_under_users(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;
    let disk = laravel::storage::fake("local")?;

    app.post("/users")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/users/create")
        .form([
            ("first_name", "Ada"),
            ("last_name", "Lovelace"),
            ("email", "ada@example.com"),
            ("owner", "0"),
        ])
        .attach("photo", Attachment::fake_image("ada.png", 40, 40))
        .await
        .assert_redirect_to("/users");

    let photo_path = stored_photo_path("ada@example.com").await?;
    assert!(
        photo_path.starts_with("users/") && photo_path.ends_with(".png"),
        "got {photo_path}"
    );
    disk.assert_exists(&photo_path).await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn an_invalid_user_is_sent_back_with_errors(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;
    delete_zed().await?;
    let long_name = "a".repeat(51);

    app.post("/users")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/users/create")
        .form([
            ("first_name", ""),
            ("last_name", long_name.as_str()),
            ("email", "not-an-email"),
            ("owner", "on"),
            ("password", "secret"),
        ])
        .await
        .assert_redirect_back_with_errors(&["first_name", "last_name", "email", "owner"])
        .assert_valid(&["password", "photo"]);

    // Laravel's `unique` also counts soft-deleted users, and its `boolean` refuses "true" and "yes".
    for (email, owner) in [
        ("jane@example.com", "true"),
        ("zed@example.com", "yes"),
        ("other@example.com", "2"),
    ] {
        app.post("/users")
            .header("Sec-Fetch-Site", "same-origin")
            .header("X-Futago-Identity", signed_identity(user_id))
            .from("/users/create")
            .form([
                ("first_name", "Ada"),
                ("last_name", "Lovelace"),
                ("email", email),
                ("owner", owner),
            ])
            .await
            .assert_redirect_back_with_errors(&["email", "owner"]);
    }

    app.post("/users")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/users/create")
        .form([
            ("first_name", "Ada"),
            ("last_name", "Lovelace"),
            ("email", "ada@example.com"),
        ])
        .attach("photo", Attachment::fake("ada.pdf", 1))
        .await
        .assert_redirect_back_with_errors(&["owner", "photo"]);

    app.assert_database_count("users", 4).await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_update_requires_a_signed_identity(app: Application) {
    app.put("/users/2")
        .header("Sec-Fetch-Site", "same-origin")
        .await
        .assert_redirect_to("/login");
    app.put("/users/2")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", "1")
        .await
        .assert_redirect_to("/login");
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_update_rejects_a_cross_site_request_without_a_csrf_token(app: Application) {
    app.put("/users/2")
        .header("Sec-Fetch-Site", "cross-site")
        .await
        .assert_status(419);
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_can_update_a_user_and_is_sent_back(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;
    let original_password = stored_password("jane@example.com").await?;

    app.put("/users/2")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/users/2/edit")
        .form([
            ("first_name", "  Janet  "),
            ("last_name", "Adams-Smith"),
            ("email", "jane@example.com"),
            ("password", ""),
            ("owner", "1"),
            ("photo", ""),
        ])
        .await
        .assert_redirect_to("/users/2/edit")
        .assert_session_has("success", "User updated.");

    app.assert_database_has(
        "users",
        json!({
            "id": 2,
            "account_id": 1,
            "first_name": "Janet",
            "last_name": "Adams-Smith",
            "email": "jane@example.com",
            "owner": true,
            "photo_path": "users/jane.jpg",
        }),
    )
    .await;
    assert_eq!(stored_password("jane@example.com").await?, original_password);

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_update_sets_a_truthy_password_and_a_new_photo(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;
    let disk = laravel::storage::fake("local")?;

    app.put("/users/3")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/users/3/edit")
        .form([
            ("first_name", "Zed"),
            ("last_name", "Adams"),
            ("email", "zed@example.com"),
            ("password", " new secret "),
            ("owner", "0"),
        ])
        .attach("photo", Attachment::fake_image("zed.png", 40, 40))
        .await
        .assert_redirect_to("/users/3/edit");

    let password = stored_password("zed@example.com").await?;
    assert!(laravel::hash::check(" new secret ", &password).await);
    let photo_path = stored_photo_path("zed@example.com").await?;
    assert!(
        photo_path.starts_with("users/") && photo_path.ends_with(".png"),
        "got {photo_path}"
    );
    disk.assert_exists(&photo_path).await;

    // PHP skips a falsy password, and "0" is falsy.
    app.put("/users/3")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/users/3/edit")
        .json(json!({
            "first_name": "Zed",
            "last_name": "Adams",
            "email": "zed@example.com",
            "password": "0",
            "owner": false,
        }))
        .await
        .assert_redirect_to("/users/3/edit");
    assert_eq!(stored_password("zed@example.com").await?, password);

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_update_binds_trashed_users_from_any_account(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;
    delete_zed().await?;

    for (id, email) in [(3, "zed@example.com"), (4, "other@example.com")] {
        app.put(format!("/users/{id}"))
            .header("Sec-Fetch-Site", "same-origin")
            .header("X-Futago-Identity", signed_identity(user_id))
            .from(&format!("/users/{id}/edit"))
            .form([
                ("first_name", "Renamed"),
                ("last_name", "User"),
                ("email", email),
                ("owner", "0"),
            ])
            .await
            .assert_redirect_to(format!("/users/{id}/edit"))
            .assert_session_has("success", "User updated.");

        app.assert_database_has("users", json!({"id": id, "first_name": "Renamed"}))
            .await;
    }

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_update_is_not_found_for_a_missing_or_malformed_user(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;

    for uri in ["/users/999", "/users/abc"] {
        app.put(uri)
            .header("Sec-Fetch-Site", "same-origin")
            .header("X-Futago-Identity", signed_identity(user_id))
            .await
            .assert_status(404);
    }

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn an_invalid_user_update_is_sent_back_with_errors(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;
    delete_zed().await?;
    let long_name = "a".repeat(51);

    app.put("/users/2")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/users/2/edit")
        .form([
            ("first_name", ""),
            ("last_name", long_name.as_str()),
            ("email", "not-an-email"),
            ("owner", "on"),
        ])
        .await
        .assert_redirect_back_with_errors(&["first_name", "last_name", "email", "owner"])
        .assert_valid(&["password", "photo"]);

    // The unique rule ignores the user being updated but counts soft-deleted users.
    app.put("/users/2")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/users/2/edit")
        .form([
            ("first_name", "Jane"),
            ("last_name", "Adams"),
            ("email", "zed@example.com"),
            ("owner", "0"),
        ])
        .attach("photo", Attachment::fake("jane.pdf", 1))
        .await
        .assert_redirect_back_with_errors(&["email", "photo"]);

    app.assert_database_has(
        "users",
        json!({"id": 2, "first_name": "Jane", "email": "jane@example.com"}),
    )
    .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_demo_user_can_be_updated_outside_the_demo_environment(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;

    app.put("/users/1")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/users/1/edit")
        .form([
            ("first_name", "Johnny"),
            ("last_name", "Doe"),
            ("email", "johndoe@example.com"),
            ("owner", "1"),
        ])
        .await
        .assert_session_has("success", "User updated.");

    app.assert_database_has("users", json!({"id": 1, "first_name": "Johnny"}))
        .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_deletion_requires_a_signed_identity(app: Application) {
    app.delete("/users/2")
        .header("Sec-Fetch-Site", "same-origin")
        .await
        .assert_redirect_to("/login");
    app.delete("/users/2")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", "1")
        .await
        .assert_redirect_to("/login");
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_deletion_rejects_a_cross_site_request_without_a_csrf_token(app: Application) {
    app.delete("/users/2")
        .header("Sec-Fetch-Site", "cross-site")
        .await
        .assert_status(419);
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_can_soft_delete_a_user_and_is_sent_back(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;

    app.delete("/users/2")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/users/2/edit")
        .await
        .assert_redirect_to("/users/2/edit")
        .assert_session_has("success", "User deleted.");

    app.assert_database_has("users", json!({"id": 2, "email": "jane@example.com"}))
        .await;
    app.assert_database_missing("users", json!({"id": 2, "deleted_at": null}))
        .await;
    app.assert_database_missing("users", json!({"id": 2, "updated_at": null}))
        .await;
    app.assert_database_has("users", json!({"id": 3, "deleted_at": null}))
        .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn deleting_a_trashed_or_another_accounts_user_stamps_it_like_the_php_route(
    app: Application,
) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;
    db::query!("UPDATE users SET deleted_at = '2024-01-02 03:04:05.123456' WHERE id = 3")
        .update()
        .await?;

    for id in [3, 4] {
        app.delete(format!("/users/{id}"))
            .header("Sec-Fetch-Site", "same-origin")
            .header("X-Futago-Identity", signed_identity(user_id))
            .from("/users")
            .await
            .assert_redirect_to("/users")
            .assert_session_has("success", "User deleted.");
    }

    app.assert_database_missing("users", json!({"id": 3, "deleted_at": "2024-01-02 03:04:05.123456"}))
        .await;
    app.assert_database_missing("users", json!({"id": 4, "deleted_at": null}))
        .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_deletion_is_not_found_for_a_missing_or_malformed_user(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;

    for uri in ["/users/999", "/users/abc"] {
        app.delete(uri)
            .header("Sec-Fetch-Site", "same-origin")
            .header("X-Futago-Identity", signed_identity(user_id))
            .await
            .assert_status(404);
    }

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_demo_user_can_be_deleted_outside_the_demo_environment(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;

    app.delete("/users/1")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/users/1/edit")
        .await
        .assert_session_has("success", "User deleted.");

    app.assert_database_missing("users", json!({"id": 1, "deleted_at": null}))
        .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_restore_requires_a_signed_identity(app: Application) {
    app.put("/users/2/restore")
        .header("Sec-Fetch-Site", "same-origin")
        .await
        .assert_redirect_to("/login");
    app.put("/users/2/restore")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", "1")
        .await
        .assert_redirect_to("/login");
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_restore_rejects_a_cross_site_request_without_a_csrf_token(app: Application) {
    app.put("/users/2/restore")
        .header("Sec-Fetch-Site", "cross-site")
        .await
        .assert_status(419);
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_can_restore_a_trashed_user_and_is_sent_back(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;
    db::query!("UPDATE users SET deleted_at = '2024-01-02 03:04:05.123456' WHERE id = 2")
        .update()
        .await?;

    app.put("/users/2/restore")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/users/2/edit")
        .await
        .assert_redirect_to("/users/2/edit")
        .assert_session_has("success", "User restored.");

    app.assert_database_has(
        "users",
        json!({"id": 2, "email": "jane@example.com", "deleted_at": null}),
    )
    .await;
    app.assert_database_missing("users", json!({"id": 2, "updated_at": null}))
        .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn restoring_a_live_or_another_accounts_user_behaves_like_the_php_route(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;
    db::query!("UPDATE users SET deleted_at = '2024-01-02 03:04:05.123456' WHERE id = 4")
        .update()
        .await?;

    for id in [3, 4] {
        app.put(format!("/users/{id}/restore"))
            .header("Sec-Fetch-Site", "same-origin")
            .header("X-Futago-Identity", signed_identity(user_id))
            .from("/users")
            .await
            .assert_redirect_to("/users")
            .assert_session_has("success", "User restored.");
    }

    app.assert_database_has("users", json!({"id": 3, "deleted_at": null, "updated_at": null}))
        .await;
    app.assert_database_has("users", json!({"id": 4, "deleted_at": null}))
        .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_restore_is_not_found_for_a_missing_or_malformed_user(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;

    for uri in ["/users/999/restore", "/users/abc/restore"] {
        app.put(uri)
            .header("Sec-Fetch-Site", "same-origin")
            .header("X-Futago-Identity", signed_identity(user_id))
            .await
            .assert_status(404);
    }

    Ok(())
}
