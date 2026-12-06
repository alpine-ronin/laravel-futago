use std::time::{SystemTime, UNIX_EPOCH};

use hmac::{Hmac, KeyInit, Mac};
use laravel::db;
use laravel::testing::prelude::*;
use serde_json::json;
use sha2::Sha256;

fn test_app() -> Application {
    app::testing::create()
}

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

/// The starter migrations lack Ping CRM's `accounts` and `organizations` tables and user columns.
async fn seed_organizations() -> laravel::Result<i64> {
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
        })
        .await?;
    connection
        .schema()
        .create("organizations", |table| {
            table.id();
            table.big_integer("account_id");
            table.string("name");
            table.string("phone").nullable();
            table.string("city").nullable();
            table.soft_deletes();
        })
        .await?;
    db::query!("INSERT INTO accounts (id, name) VALUES (1, 'Acme Corporation'), (2, 'Other')")
        .insert()
        .await?;
    db::query!(
        "INSERT INTO users (id, account_id, name, first_name, last_name, email, password, owner)
         VALUES (1, 1, 'John Doe', 'John', 'Doe', 'johndoe@example.com', 'secret', TRUE)"
    )
    .insert()
    .await?;
    db::query!(
        "INSERT INTO organizations (id, account_id, name, deleted_at) VALUES
         (10, 1, 'Microsoft', NULL),
         (11, 1, 'Apple', NULL),
         (12, 1, 'Deleted Org', CURRENT_TIMESTAMP),
         (13, 2, 'Another Account Org', NULL)"
    )
    .insert()
    .await?;
    Ok(1)
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_contact_create_page_requires_a_signed_identity(app: Application) {
    app.get("/contacts/create").await.assert_status(401);
    app.get("/contacts/create")
        .header("X-Futago-Identity", "1")
        .await
        .assert_status(401);
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_contact_create_page_lists_the_accounts_live_organizations_by_name(
    app: Application,
) -> laravel::Result<()> {
    let user_id = seed_organizations().await?;

    app.get("/contacts/create")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_status(200)
        .assert_inertia()
        .component("Contacts/Create")
        .equals(
            "organizations",
            json!([{"id": 11, "name": "Apple"}, {"id": 10, "name": "Microsoft"}]),
        );

    Ok(())
}

#[laravel::test(app = test_app)]
async fn the_contacts_index_requires_a_signed_identity(app: Application) {
    app.get("/contacts").await.assert_status(401);
    app.get("/contacts?search=Martin&trashed=with")
        .header("X-Futago-Identity", "1")
        .await
        .assert_status(401);
}

#[laravel::test(app = test_app)]
async fn contact_submission_requires_a_signed_identity(app: Application) {
    app.post("/contacts")
        .header("Sec-Fetch-Site", "same-origin")
        .await
        .assert_status(401);
}

#[laravel::test(app = test_app)]
async fn contact_submission_rejects_a_cross_site_request_without_a_csrf_token(app: Application) {
    app.post("/contacts")
        .header("Sec-Fetch-Site", "cross-site")
        .await
        .assert_status(419);
}
