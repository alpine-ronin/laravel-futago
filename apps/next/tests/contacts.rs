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
            table.string("email").nullable();
            table.string("phone").nullable();
            table.string("address").nullable();
            table.string("city").nullable();
            table.string("region").nullable();
            table.string("country").nullable();
            table.string("postal_code").nullable();
            table.timestamps();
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

/// Adds Ping CRM's `contacts` table with a live contact (20), a trashed one (21) and another account's (22).
async fn seed_contacts() -> laravel::Result<i64> {
    let user_id = seed_organizations().await?;
    db::default_connection()?
        .schema()
        .create("contacts", |table| {
            table.id();
            table.big_integer("account_id");
            table.big_integer("organization_id").nullable();
            table.string("first_name");
            table.string("last_name");
            table.string("email").nullable();
            table.string("phone").nullable();
            table.string("address").nullable();
            table.string("city").nullable();
            table.string("region").nullable();
            table.string("country").nullable();
            table.string("postal_code").nullable();
            table.timestamps();
            table.soft_deletes();
        })
        .await?;
    db::query!(
        "INSERT INTO contacts (id, account_id, organization_id, first_name, last_name, email, phone,
                               address, city, region, country, postal_code, deleted_at) VALUES
         (20, 1, 10, 'Martin', 'Abbott', 'martin@example.com', '555-1234',
          '1 Main St', 'Toronto', 'ON', 'CA', 'M5V 1A1', NULL),
         (21, 1, NULL, 'Gone', 'Away', NULL, NULL, NULL, NULL, NULL, NULL, NULL,
          '2024-01-02 03:04:05.123456'),
         (22, 2, 13, 'Other', 'Person', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL)"
    )
    .insert()
    .await?;
    Ok(user_id)
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_contact_edit_page_requires_a_signed_identity(app: Application) {
    app.get("/contacts/20/edit").await.assert_redirect_to("/login");
    app.get("/contacts/abc/edit")
        .header("X-Futago-Identity", "1")
        .await
        .assert_redirect_to("/login");
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_contact_edit_page_shows_the_contact_and_the_accounts_live_organizations(
    app: Application,
) -> laravel::Result<()> {
    let user_id = seed_contacts().await?;

    app.get("/contacts/20/edit")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_status(200)
        .assert_inertia()
        .component("Contacts/Edit")
        .equals(
            "contact",
            json!({
                "id": 20,
                "first_name": "Martin",
                "last_name": "Abbott",
                "organization_id": 10,
                "email": "martin@example.com",
                "phone": "555-1234",
                "address": "1 Main St",
                "city": "Toronto",
                "region": "ON",
                "country": "CA",
                "postal_code": "M5V 1A1",
                "deleted_at": null,
            }),
        )
        .equals(
            "organizations",
            json!([{"id": 11, "name": "Apple"}, {"id": 10, "name": "Microsoft"}]),
        );

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_contact_edit_page_binds_trashed_contacts(app: Application) -> laravel::Result<()> {
    let user_id = seed_contacts().await?;

    app.get("/contacts/21/edit")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_status(200)
        .assert_inertia()
        .component("Contacts/Edit")
        .equals("contact.organization_id", json!(null))
        .equals("contact.deleted_at", json!("2024-01-02T03:04:05.123456Z"));

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_contact_edit_page_binds_any_contact_by_id_like_the_php_route(app: Application) -> laravel::Result<()> {
    let user_id = seed_contacts().await?;

    app.get("/contacts/22/edit")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_status(200)
        .assert_inertia()
        .equals("contact.first_name", json!("Other"))
        .equals(
            "organizations",
            json!([{"id": 11, "name": "Apple"}, {"id": 10, "name": "Microsoft"}]),
        );

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_contact_edit_page_is_not_found_for_a_missing_or_malformed_contact(
    app: Application,
) -> laravel::Result<()> {
    let user_id = seed_contacts().await?;

    for uri in ["/contacts/999/edit", "/contacts/abc/edit"] {
        app.get(uri)
            .header("X-Futago-Identity", signed_identity(user_id))
            .await
            .assert_status(404);
    }

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_contact_create_page_requires_a_signed_identity(app: Application) {
    app.get("/contacts/create").await.assert_redirect_to("/login");
    app.get("/contacts/create")
        .header("X-Futago-Identity", "1")
        .await
        .assert_redirect_to("/login");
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
    app.get("/contacts").await.assert_redirect_to("/login");
    app.get("/contacts?search=Martin&trashed=with")
        .header("X-Futago-Identity", "1")
        .await
        .assert_redirect_to("/login");
}

#[laravel::test(app = test_app)]
async fn contact_submission_requires_a_signed_identity(app: Application) {
    app.post("/contacts")
        .header("Sec-Fetch-Site", "same-origin")
        .await
        .assert_redirect_to("/login");
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_contact_update_requires_a_signed_identity(app: Application) {
    app.put("/contacts/20")
        .header("Sec-Fetch-Site", "same-origin")
        .await
        .assert_redirect_to("/login");
    app.put("/contacts/20")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", "1")
        .await
        .assert_redirect_to("/login");
}

#[laravel::test(app = test_app)]
async fn a_contact_update_rejects_a_cross_site_request_without_a_csrf_token(app: Application) {
    app.put("/contacts/20")
        .header("Sec-Fetch-Site", "cross-site")
        .await
        .assert_status(419);
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_can_update_a_contact_and_is_sent_back(app: Application) -> laravel::Result<()> {
    let user_id = seed_contacts().await?;

    app.put("/contacts/20")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/contacts/20/edit")
        .form([
            ("first_name", "  Marty  "),
            ("last_name", "Abbot"),
            ("organization_id", "11"),
            ("email", ""),
            ("phone", "555-0100"),
            ("address", ""),
            ("city", "Ottawa"),
            ("region", "ON"),
            ("country", "CA"),
            ("postal_code", "K1A 0A1"),
        ])
        .await
        .assert_redirect_to("/contacts/20/edit")
        .assert_session_has("success", "Contact updated.");

    app.assert_database_has(
        "contacts",
        json!({
            "id": 20,
            "account_id": 1,
            "organization_id": 11,
            "first_name": "Marty",
            "last_name": "Abbot",
            "email": null,
            "phone": "555-0100",
            "address": null,
            "city": "Ottawa",
            "region": "ON",
            "country": "CA",
            "postal_code": "K1A 0A1",
            "deleted_at": null,
        }),
    )
    .await;
    app.assert_database_missing("contacts", json!({"id": 20, "updated_at": null}))
        .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_contact_update_keeps_the_fields_the_request_leaves_out(app: Application) -> laravel::Result<()> {
    let user_id = seed_contacts().await?;

    app.put("/contacts/20")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/contacts/20/edit")
        .form([("first_name", "Futago"), ("last_name", "Futago")])
        .await
        .assert_redirect_to("/contacts/20/edit");

    app.assert_database_has(
        "contacts",
        json!({
            "id": 20,
            "organization_id": 10,
            "first_name": "Futago",
            "last_name": "Futago",
            "email": "martin@example.com",
            "phone": "555-1234",
            "address": "1 Main St",
            "city": "Toronto",
            "region": "ON",
            "country": "CA",
            "postal_code": "M5V 1A1",
        }),
    )
    .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_trashed_contact_can_be_updated_like_the_php_route(app: Application) -> laravel::Result<()> {
    let user_id = seed_contacts().await?;

    app.put("/contacts/21")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/contacts/21/edit")
        .form([("first_name", "Back"), ("last_name", "Again")])
        .await
        .assert_redirect_to("/contacts/21/edit");

    app.assert_database_has(
        "contacts",
        json!({"id": 21, "first_name": "Back", "last_name": "Again", "deleted_at": "2024-01-02 03:04:05.123456"}),
    )
    .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn an_invalid_contact_update_is_sent_back_with_errors(app: Application) -> laravel::Result<()> {
    let user_id = seed_contacts().await?;

    app.put("/contacts/20")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/contacts/20/edit")
        .form([
            ("first_name", ""),
            ("last_name", "Abbott"),
            ("organization_id", "13"),
            ("email", "not-an-email"),
            ("country", "CAN"),
        ])
        .await
        .assert_redirect_back_with_errors(&["first_name", "organization_id", "email", "country"])
        .assert_valid(&["last_name"]);

    app.assert_database_has(
        "contacts",
        json!({"id": 20, "first_name": "Martin", "organization_id": 10}),
    )
    .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_contact_update_is_not_found_for_a_missing_or_malformed_contact(app: Application) -> laravel::Result<()> {
    let user_id = seed_contacts().await?;

    for uri in ["/contacts/999", "/contacts/abc"] {
        app.put(uri)
            .header("Sec-Fetch-Site", "same-origin")
            .header("X-Futago-Identity", signed_identity(user_id))
            .form([("first_name", "Jane"), ("last_name", "Doe")])
            .await
            .assert_status(404);
    }

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_contact_deletion_requires_a_signed_identity(app: Application) {
    app.delete("/contacts/20")
        .header("Sec-Fetch-Site", "same-origin")
        .await
        .assert_redirect_to("/login");
    app.delete("/contacts/20")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", "1")
        .await
        .assert_redirect_to("/login");
}

#[laravel::test(app = test_app)]
async fn a_contact_deletion_rejects_a_cross_site_request_without_a_csrf_token(app: Application) {
    app.delete("/contacts/20")
        .header("Sec-Fetch-Site", "cross-site")
        .await
        .assert_status(419);
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_can_soft_delete_a_contact_and_is_sent_back(app: Application) -> laravel::Result<()> {
    let user_id = seed_contacts().await?;

    app.delete("/contacts/20")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/contacts/20/edit")
        .await
        .assert_redirect_to("/contacts/20/edit")
        .assert_session_has("success", "Contact deleted.");

    app.assert_database_has("contacts", json!({"id": 20, "first_name": "Martin"}))
        .await;
    app.assert_database_missing("contacts", json!({"id": 20, "deleted_at": null}))
        .await;
    app.assert_database_missing("contacts", json!({"id": 20, "updated_at": null}))
        .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn deleting_a_trashed_or_another_accounts_contact_stamps_it_like_the_php_route(
    app: Application,
) -> laravel::Result<()> {
    let user_id = seed_contacts().await?;

    for id in [21, 22] {
        app.delete(format!("/contacts/{id}"))
            .header("Sec-Fetch-Site", "same-origin")
            .header("X-Futago-Identity", signed_identity(user_id))
            .from("/contacts")
            .await
            .assert_redirect_to("/contacts")
            .assert_session_has("success", "Contact deleted.");
    }

    app.assert_database_missing(
        "contacts",
        json!({"id": 21, "deleted_at": "2024-01-02 03:04:05.123456"}),
    )
    .await;
    app.assert_database_missing("contacts", json!({"id": 22, "deleted_at": null}))
        .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_contact_deletion_is_not_found_for_a_missing_or_malformed_contact(app: Application) -> laravel::Result<()> {
    let user_id = seed_contacts().await?;

    for uri in ["/contacts/999", "/contacts/abc"] {
        app.delete(uri)
            .header("Sec-Fetch-Site", "same-origin")
            .header("X-Futago-Identity", signed_identity(user_id))
            .await
            .assert_status(404);
    }

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_contact_restore_requires_a_signed_identity(app: Application) {
    app.put("/contacts/21/restore")
        .header("Sec-Fetch-Site", "same-origin")
        .await
        .assert_redirect_to("/login");
    app.put("/contacts/21/restore")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", "1")
        .await
        .assert_redirect_to("/login");
}

#[laravel::test(app = test_app)]
async fn a_contact_restore_rejects_a_cross_site_request_without_a_csrf_token(app: Application) {
    app.put("/contacts/21/restore")
        .header("Sec-Fetch-Site", "cross-site")
        .await
        .assert_status(419);
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_can_restore_a_trashed_contact_and_is_sent_back(app: Application) -> laravel::Result<()> {
    let user_id = seed_contacts().await?;

    app.put("/contacts/21/restore")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/contacts/21/edit")
        .await
        .assert_redirect_to("/contacts/21/edit")
        .assert_session_has("success", "Contact restored.");

    app.assert_database_has("contacts", json!({"id": 21, "first_name": "Gone", "deleted_at": null}))
        .await;
    app.assert_database_missing("contacts", json!({"id": 21, "updated_at": null}))
        .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn restoring_a_live_or_another_accounts_contact_behaves_like_the_php_route(
    app: Application,
) -> laravel::Result<()> {
    let user_id = seed_contacts().await?;
    db::query!("UPDATE contacts SET deleted_at = '2024-01-02 03:04:05.123456' WHERE id = 22")
        .update()
        .await?;

    for id in [20, 22] {
        app.put(format!("/contacts/{id}/restore"))
            .header("Sec-Fetch-Site", "same-origin")
            .header("X-Futago-Identity", signed_identity(user_id))
            .from("/contacts")
            .await
            .assert_redirect_to("/contacts")
            .assert_session_has("success", "Contact restored.");
    }

    app.assert_database_has("contacts", json!({"id": 20, "deleted_at": null, "updated_at": null}))
        .await;
    app.assert_database_has("contacts", json!({"id": 22, "deleted_at": null}))
        .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_contact_restore_is_not_found_for_a_missing_or_malformed_contact(app: Application) -> laravel::Result<()> {
    let user_id = seed_contacts().await?;

    for uri in ["/contacts/999/restore", "/contacts/abc/restore"] {
        app.put(uri)
            .header("Sec-Fetch-Site", "same-origin")
            .header("X-Futago-Identity", signed_identity(user_id))
            .await
            .assert_status(404);
    }

    Ok(())
}

#[laravel::test(app = test_app)]
async fn contact_submission_rejects_a_cross_site_request_without_a_csrf_token(app: Application) {
    app.post("/contacts")
        .header("Sec-Fetch-Site", "cross-site")
        .await
        .assert_status(419);
}
