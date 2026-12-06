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

/// The starter migrations lack Ping CRM's `accounts` and `organizations` tables and user columns.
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
        "INSERT INTO organizations (account_id, name, phone, city) VALUES
         (1, 'Microsoft', '877-568-2495', 'Redmond'),
         (1, 'Apple', '647-943-4400', 'Toronto'),
         (2, 'Another Account Org', NULL, NULL)"
    )
    .insert()
    .await?;
    Ok(1)
}

async fn delete_microsoft() -> laravel::Result<()> {
    db::query!("UPDATE organizations SET deleted_at = CURRENT_TIMESTAMP WHERE name = 'Microsoft'")
        .update()
        .await?;
    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_organizations_index_requires_a_signed_identity(app: Application) {
    app.get("/organizations").await.assert_status(401);
    app.get("/organizations?search=Apple&trashed=with")
        .header("X-Futago-Identity", "1")
        .await
        .assert_status(401);
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_organization_create_page_requires_a_signed_identity(app: Application) {
    app.get("/organizations/create").await.assert_status(401);
    app.get("/organizations/create")
        .header("X-Futago-Identity", "1")
        .await
        .assert_status(401);
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_sees_the_organization_create_page(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;

    app.get("/organizations/create")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_status(200)
        .assert_inertia()
        .component("Organizations/Create");

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_sees_their_accounts_organizations_ordered_by_name(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;

    app.get("/organizations")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_status(200)
        .assert_inertia()
        .component("Organizations/Index")
        .equals("filters", json!({"search": null, "trashed": null}))
        .has_count("organizations.data", 2)
        .has("organizations.data.0.id")
        .equals("organizations.data.0.name", "Apple")
        .equals("organizations.data.0.phone", "647-943-4400")
        .equals("organizations.data.0.city", "Toronto")
        .equals("organizations.data.0.deleted_at", Value::Null)
        .equals("organizations.data.1.name", "Microsoft")
        .equals("organizations.data.1.phone", "877-568-2495")
        .equals("organizations.data.1.city", "Redmond")
        .equals("organizations.data.1.deleted_at", Value::Null);

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_can_search_organizations(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;

    app.get("/organizations?search=Apple")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_inertia()
        .component("Organizations/Index")
        .equals("filters.search", "Apple")
        .has_count("organizations.data", 1)
        .equals("organizations.data.0.name", "Apple");

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn deleted_organizations_are_hidden_unless_trashed_is_requested(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;
    delete_microsoft().await?;

    app.get("/organizations")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_inertia()
        .has_count("organizations.data", 1)
        .equals("organizations.data.0.name", "Apple");

    app.get("/organizations?trashed=with")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_inertia()
        .equals("filters.trashed", "with")
        .has_count("organizations.data", 2)
        .equals("organizations.data.0.name", "Apple")
        .equals("organizations.data.1.name", "Microsoft");

    app.get("/organizations?trashed=only")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_inertia()
        .has_count("organizations.data", 1)
        .equals("organizations.data.0.name", "Microsoft");

    Ok(())
}
