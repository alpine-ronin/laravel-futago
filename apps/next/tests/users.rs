use std::time::{SystemTime, UNIX_EPOCH};

use hmac::{Hmac, KeyInit, Mac};
use laravel::db;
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
        "INSERT INTO users (id, account_id, name, first_name, last_name, email, password, owner, photo_path) VALUES
         (1, 1, 'John Doe', 'John', 'Doe', 'johndoe@example.com', 'secret', TRUE, NULL),
         (2, 1, 'Jane Adams', 'Jane', 'Adams', 'jane@example.com', 'secret', FALSE, 'users/jane.jpg'),
         (3, 1, 'Zed Adams', 'Zed', 'Adams', 'zed@example.com', 'secret', FALSE, NULL),
         (4, 2, 'Other Person', 'Other', 'Person', 'other@example.com', 'secret', TRUE, NULL)"
    )
    .insert()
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
    app.get("/users").await.assert_status(401);
    app.get("/users?role=owner")
        .header("X-Futago-Identity", "1")
        .await
        .assert_status(401);
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_user_create_page_requires_a_signed_identity(app: Application) {
    app.get("/users/create").await.assert_status(401);
    app.get("/users/create")
        .header("X-Futago-Identity", "1")
        .await
        .assert_status(401);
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
    app.get("/users/2/edit").await.assert_status(401);
    app.get("/users/abc/edit")
        .header("X-Futago-Identity", "1")
        .await
        .assert_status(401);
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
