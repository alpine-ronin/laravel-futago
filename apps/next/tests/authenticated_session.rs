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

/// The starter migrations lack Ping CRM's `accounts` table and user columns, which the shared
/// `auth.user` prop reads for every signed-in request.
async fn create_ping_crm_user() -> laravel::Result<i64> {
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
    db::query!("INSERT INTO accounts (id, name) VALUES (1, 'Acme Corporation')")
        .insert()
        .await?;
    db::query!(
        "INSERT INTO users (id, account_id, name, first_name, last_name, email, password, owner)
         VALUES (1, 1, 'John Doe', 'John', 'Doe', 'johndoe@example.com', 'secret', TRUE)"
    )
    .insert()
    .await?;
    Ok(1)
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_signed_in_user_is_redirected_home(app: Application) -> laravel::Result<()> {
    let user_id = create_ping_crm_user().await?;

    app.get("/login")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_status(302)
        .assert_redirect_to("/");

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_guest_sees_the_login_page(app: Application) {
    app.get("/login")
        .await
        .assert_status(200)
        .assert_inertia()
        .component("Auth/Login")
        .equals("auth.user", Value::Null)
        .equals("errors", json!({}))
        .equals("flash", json!({"success": null, "error": null}));
}

#[laravel::test(app = app_with_identity_secret)]
async fn an_unsigned_or_forged_identity_is_treated_as_a_guest(app: Application) {
    app.get("/login")
        .header("X-Futago-Identity", "1")
        .await
        .assert_inertia()
        .component("Auth/Login");
    app.get("/login")
        .header(
            "X-Futago-Identity",
            "v1.1.9999999999.23c666bffe3fc56aa87e33775011c98f64a7c8d838292c02ad9d3c8c39852bd9",
        )
        .await
        .assert_inertia()
        .component("Auth/Login");
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_redirect_to_a_path_gets_an_absolute_location(app: Application) -> laravel::Result<()> {
    let user_id = create_ping_crm_user().await?;
    let response = app
        .get("/login")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await;

    response.assert_status(302);
    let location = response.header("location").unwrap();
    assert!(location.starts_with("http"), "absolute location, got {location}");
    assert!(!location.ends_with('/'), "Laravel trims the root path, got {location}");

    Ok(())
}
