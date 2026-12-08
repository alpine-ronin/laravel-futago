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

async fn seed_organization_with_contacts() -> laravel::Result<i64> {
    let user_id = seed_ping_crm().await?;
    let connection = db::default_connection()?;
    connection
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
        "INSERT INTO organizations (id, account_id, name, email, phone, address, city, region, country,
                                    postal_code, deleted_at) VALUES
         (10, 1, 'Globex', 'info@globex.test', '555-0100', '1 Main St', 'Springfield', 'IL', 'US',
          '62701', NULL),
         (11, 1, 'Gone Corp', NULL, NULL, NULL, NULL, NULL, NULL, NULL, '2024-01-02 03:04:05.123456'),
         (12, 2, 'Elsewhere Inc', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL)"
    )
    .insert()
    .await?;
    db::query!(
        "INSERT INTO contacts (id, account_id, organization_id, first_name, last_name, phone, city, deleted_at)
         VALUES
         (20, 1, 10, 'Zoe', 'Abbott', '555-0001', 'Chicago', NULL),
         (21, 1, 10, 'Adam', 'Abbott', NULL, NULL, NULL),
         (22, 1, 10, 'Bea', 'Young', '555-0002', 'Peoria', NULL),
         (23, 1, 10, 'Deleted', 'Contact', NULL, NULL, CURRENT_TIMESTAMP),
         (24, 1, NULL, 'No', 'Organization', NULL, NULL, NULL),
         (25, 2, 12, 'Other', 'Account', NULL, NULL, NULL)"
    )
    .insert()
    .await?;
    Ok(user_id)
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_organization_edit_page_requires_a_signed_identity(app: Application) {
    app.get("/organizations/10/edit").await.assert_redirect_to("/login");
    app.get("/organizations/abc/edit")
        .header("X-Futago-Identity", "1")
        .await
        .assert_redirect_to("/login");
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_organization_edit_page_shows_the_organization_and_its_live_contacts_by_name(
    app: Application,
) -> laravel::Result<()> {
    let user_id = seed_organization_with_contacts().await?;

    app.get("/organizations/10/edit")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_status(200)
        .assert_inertia()
        .component("Organizations/Edit")
        .equals(
            "organization",
            json!({
                "id": 10,
                "name": "Globex",
                "email": "info@globex.test",
                "phone": "555-0100",
                "address": "1 Main St",
                "city": "Springfield",
                "region": "IL",
                "country": "US",
                "postal_code": "62701",
                "deleted_at": null,
                "contacts": [
                    {"id": 21, "name": "Adam Abbott", "city": null, "phone": null},
                    {"id": 20, "name": "Zoe Abbott", "city": "Chicago", "phone": "555-0001"},
                    {"id": 22, "name": "Bea Young", "city": "Peoria", "phone": "555-0002"},
                ],
            }),
        );

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_organization_edit_page_binds_trashed_organizations(app: Application) -> laravel::Result<()> {
    let user_id = seed_organization_with_contacts().await?;

    app.get("/organizations/11/edit")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_status(200)
        .assert_inertia()
        .component("Organizations/Edit")
        .equals("organization.deleted_at", json!("2024-01-02T03:04:05.123456Z"))
        .equals("organization.contacts", json!([]));

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_organization_edit_page_binds_any_organization_by_id_like_the_php_route(
    app: Application,
) -> laravel::Result<()> {
    let user_id = seed_organization_with_contacts().await?;

    app.get("/organizations/12/edit")
        .header("X-Futago-Identity", signed_identity(user_id))
        .await
        .assert_status(200)
        .assert_inertia()
        .equals("organization.name", json!("Elsewhere Inc"))
        .equals(
            "organization.contacts",
            json!([{"id": 25, "name": "Other Account", "city": null, "phone": null}]),
        );

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_organization_edit_page_is_not_found_for_a_missing_or_malformed_organization(
    app: Application,
) -> laravel::Result<()> {
    let user_id = seed_organization_with_contacts().await?;

    for uri in ["/organizations/999/edit", "/organizations/abc/edit"] {
        app.get(uri)
            .header("X-Futago-Identity", signed_identity(user_id))
            .await
            .assert_status(404);
    }

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_organizations_index_requires_a_signed_identity(app: Application) {
    app.get("/organizations").await.assert_redirect_to("/login");
    app.get("/organizations?search=Apple&trashed=with")
        .header("X-Futago-Identity", "1")
        .await
        .assert_redirect_to("/login");
}

#[laravel::test(app = app_with_identity_secret)]
async fn the_organization_create_page_requires_a_signed_identity(app: Application) {
    app.get("/organizations/create").await.assert_redirect_to("/login");
    app.get("/organizations/create")
        .header("X-Futago-Identity", "1")
        .await
        .assert_redirect_to("/login");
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
async fn organization_submission_requires_a_signed_identity(app: Application) {
    app.post("/organizations")
        .header("Sec-Fetch-Site", "same-origin")
        .form([("name", "Globex")])
        .await
        .assert_redirect_to("/login");
    app.post("/organizations")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", "1")
        .form([("name", "Globex")])
        .await
        .assert_redirect_to("/login");
}

#[laravel::test(app = app_with_identity_secret)]
async fn organization_submission_rejects_a_cross_site_request_without_a_csrf_token(app: Application) {
    app.post("/organizations")
        .header("Sec-Fetch-Site", "cross-site")
        .await
        .assert_status(419);
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_can_create_an_organization_in_their_account(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;

    app.post("/organizations")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/organizations/create")
        .form([
            ("name", "  Globex  "),
            ("email", ""),
            ("phone", "555-0100"),
            ("address", "1 Main St"),
            ("city", "Springfield"),
            ("region", "OR"),
            ("country", "US"),
            ("postal_code", "97403"),
        ])
        .await
        .assert_redirect_to("/organizations")
        .assert_session_has("success", "Organization created.");

    app.assert_database_has(
        "organizations",
        json!({
            "account_id": 1,
            "name": "Globex",
            "email": null,
            "phone": "555-0100",
            "address": "1 Main St",
            "city": "Springfield",
            "region": "OR",
            "country": "US",
            "postal_code": "97403",
            "deleted_at": null,
        }),
    )
    .await;
    app.assert_database_missing("organizations", json!({"name": "Globex", "created_at": null}))
        .await;
    app.assert_database_missing("organizations", json!({"name": "Globex", "updated_at": null}))
        .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn an_invalid_organization_is_sent_back_with_errors(app: Application) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;
    let long_name = "a".repeat(101);

    app.post("/organizations")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/organizations/create")
        .form([
            ("name", ""),
            ("email", "not-an-email"),
            ("country", "USA"),
            ("city", "Springfield"),
        ])
        .await
        .assert_redirect_back_with_errors(&["name", "email", "country"])
        .assert_valid(&["city"]);

    app.post("/organizations")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/organizations/create")
        .form([("name", long_name.as_str())])
        .await
        .assert_redirect_back_with_errors(&["name"]);

    app.assert_database_count("organizations", 3).await;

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

#[laravel::test(app = app_with_identity_secret)]
async fn an_invalid_organization_without_referer_goes_back_to_the_root_like_laravel(
    app: Application,
) -> laravel::Result<()> {
    let user_id = seed_ping_crm().await?;
    let response = app
        .post("/organizations")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .form([("futago_probe", "invalid")])
        .await;

    response
        .assert_status(302)
        .assert_header("content-type", "text/html; charset=utf-8");
    let location = response.header("location").unwrap().to_owned();
    assert!(location.starts_with("http"), "absolute location, got {location}");
    assert!(
        !location.ends_with('/'),
        "url('/') has no trailing slash, got {location}"
    );
    response
        .assert_see_html(&format!("<title>Redirecting to {location}</title>"))
        .assert_see_html(&format!("Redirecting to <a href=\"{location}\">{location}</a>."));

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn an_organization_update_requires_a_signed_identity(app: Application) {
    app.put("/organizations/10")
        .header("Sec-Fetch-Site", "same-origin")
        .await
        .assert_redirect_to("/login");
    app.put("/organizations/10")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", "1")
        .await
        .assert_redirect_to("/login");
}

#[laravel::test(app = app_with_identity_secret)]
async fn an_organization_update_rejects_a_cross_site_request_without_a_csrf_token(app: Application) {
    app.put("/organizations/10")
        .header("Sec-Fetch-Site", "cross-site")
        .await
        .assert_status(419);
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_can_update_an_organization_and_is_sent_back(app: Application) -> laravel::Result<()> {
    let user_id = seed_organization_with_contacts().await?;

    app.put("/organizations/10")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/organizations/10/edit")
        .form([
            ("name", "  Globex Corp  "),
            ("email", ""),
            ("phone", "555-0199"),
            ("address", ""),
            ("city", "Chicago"),
            ("region", "IL"),
            ("country", "US"),
            ("postal_code", "60601"),
        ])
        .await
        .assert_redirect_to("/organizations/10/edit")
        .assert_session_has("success", "Organization updated.");

    app.assert_database_has(
        "organizations",
        json!({
            "id": 10,
            "account_id": 1,
            "name": "Globex Corp",
            "email": null,
            "phone": "555-0199",
            "address": null,
            "city": "Chicago",
            "region": "IL",
            "country": "US",
            "postal_code": "60601",
            "deleted_at": null,
        }),
    )
    .await;
    app.assert_database_missing("organizations", json!({"id": 10, "updated_at": null}))
        .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn an_organization_update_keeps_the_fields_the_request_leaves_out(app: Application) -> laravel::Result<()> {
    let user_id = seed_organization_with_contacts().await?;

    app.put("/organizations/10")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/organizations/10/edit")
        .form([("name", "Futago")])
        .await
        .assert_redirect_to("/organizations/10/edit");

    app.assert_database_has(
        "organizations",
        json!({
            "id": 10,
            "name": "Futago",
            "email": "info@globex.test",
            "phone": "555-0100",
            "address": "1 Main St",
            "city": "Springfield",
            "region": "IL",
            "country": "US",
            "postal_code": "62701",
        }),
    )
    .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn trashed_and_other_account_organizations_are_updated_like_the_php_route(
    app: Application,
) -> laravel::Result<()> {
    let user_id = seed_organization_with_contacts().await?;

    for id in [11, 12] {
        app.put(format!("/organizations/{id}"))
            .header("Sec-Fetch-Site", "same-origin")
            .header("X-Futago-Identity", signed_identity(user_id))
            .from(&format!("/organizations/{id}/edit"))
            .form([("name", "Renamed")])
            .await
            .assert_redirect_to(format!("/organizations/{id}/edit"));
    }

    app.assert_database_has(
        "organizations",
        json!({"id": 11, "name": "Renamed", "deleted_at": "2024-01-02 03:04:05.123456"}),
    )
    .await;
    app.assert_database_has("organizations", json!({"id": 12, "account_id": 2, "name": "Renamed"}))
        .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn an_invalid_organization_update_is_sent_back_with_errors(app: Application) -> laravel::Result<()> {
    let user_id = seed_organization_with_contacts().await?;

    app.put("/organizations/10")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/organizations/10/edit")
        .form([
            ("name", ""),
            ("email", "not-an-email"),
            ("country", "USA"),
            ("city", "Chicago"),
        ])
        .await
        .assert_redirect_back_with_errors(&["name", "email", "country"])
        .assert_valid(&["city"]);

    app.assert_database_has(
        "organizations",
        json!({"id": 10, "name": "Globex", "city": "Springfield"}),
    )
    .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn an_organization_update_is_not_found_for_a_missing_or_malformed_organization(
    app: Application,
) -> laravel::Result<()> {
    let user_id = seed_organization_with_contacts().await?;

    for uri in ["/organizations/999", "/organizations/abc"] {
        app.put(uri)
            .header("Sec-Fetch-Site", "same-origin")
            .header("X-Futago-Identity", signed_identity(user_id))
            .form([("name", "Futago")])
            .await
            .assert_status(404);
    }

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn an_organization_deletion_requires_a_signed_identity(app: Application) {
    app.delete("/organizations/10")
        .header("Sec-Fetch-Site", "same-origin")
        .await
        .assert_redirect_to("/login");
    app.delete("/organizations/10")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", "1")
        .await
        .assert_redirect_to("/login");
}

#[laravel::test(app = app_with_identity_secret)]
async fn an_organization_deletion_rejects_a_cross_site_request_without_a_csrf_token(app: Application) {
    app.delete("/organizations/10")
        .header("Sec-Fetch-Site", "cross-site")
        .await
        .assert_status(419);
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_can_soft_delete_an_organization_and_is_sent_back(app: Application) -> laravel::Result<()> {
    let user_id = seed_organization_with_contacts().await?;

    app.delete("/organizations/10")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/organizations/10/edit")
        .await
        .assert_redirect_to("/organizations/10/edit")
        .assert_session_has("success", "Organization deleted.");

    app.assert_database_has("organizations", json!({"id": 10, "name": "Globex"}))
        .await;
    app.assert_database_missing("organizations", json!({"id": 10, "deleted_at": null}))
        .await;
    app.assert_database_missing("organizations", json!({"id": 10, "updated_at": null}))
        .await;
    app.assert_database_has("contacts", json!({"id": 20, "organization_id": 10, "deleted_at": null}))
        .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn deleting_a_trashed_or_another_accounts_organization_stamps_it_like_the_php_route(
    app: Application,
) -> laravel::Result<()> {
    let user_id = seed_organization_with_contacts().await?;

    for id in [11, 12] {
        app.delete(format!("/organizations/{id}"))
            .header("Sec-Fetch-Site", "same-origin")
            .header("X-Futago-Identity", signed_identity(user_id))
            .from("/organizations")
            .await
            .assert_redirect_to("/organizations")
            .assert_session_has("success", "Organization deleted.");
    }

    app.assert_database_missing(
        "organizations",
        json!({"id": 11, "deleted_at": "2024-01-02 03:04:05.123456"}),
    )
    .await;
    app.assert_database_missing("organizations", json!({"id": 12, "deleted_at": null}))
        .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn an_organization_deletion_is_not_found_for_a_missing_or_malformed_organization(
    app: Application,
) -> laravel::Result<()> {
    let user_id = seed_organization_with_contacts().await?;

    for uri in ["/organizations/999", "/organizations/abc"] {
        app.delete(uri)
            .header("Sec-Fetch-Site", "same-origin")
            .header("X-Futago-Identity", signed_identity(user_id))
            .await
            .assert_status(404);
    }

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn an_organization_restore_requires_a_signed_identity(app: Application) {
    app.put("/organizations/11/restore")
        .header("Sec-Fetch-Site", "same-origin")
        .await
        .assert_redirect_to("/login");
    app.put("/organizations/11/restore")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", "1")
        .await
        .assert_redirect_to("/login");
}

#[laravel::test(app = app_with_identity_secret)]
async fn an_organization_restore_rejects_a_cross_site_request_without_a_csrf_token(app: Application) {
    app.put("/organizations/11/restore")
        .header("Sec-Fetch-Site", "cross-site")
        .await
        .assert_status(419);
}

#[laravel::test(app = app_with_identity_secret)]
async fn a_user_can_restore_a_trashed_organization_and_is_sent_back(app: Application) -> laravel::Result<()> {
    let user_id = seed_organization_with_contacts().await?;

    app.put("/organizations/11/restore")
        .header("Sec-Fetch-Site", "same-origin")
        .header("X-Futago-Identity", signed_identity(user_id))
        .from("/organizations/11/edit")
        .await
        .assert_redirect_to("/organizations/11/edit")
        .assert_session_has("success", "Organization restored.");

    app.assert_database_has(
        "organizations",
        json!({"id": 11, "name": "Gone Corp", "deleted_at": null}),
    )
    .await;
    app.assert_database_missing("organizations", json!({"id": 11, "updated_at": null}))
        .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn restoring_a_live_or_another_accounts_organization_behaves_like_the_php_route(
    app: Application,
) -> laravel::Result<()> {
    let user_id = seed_organization_with_contacts().await?;
    db::query!("UPDATE organizations SET deleted_at = '2024-01-02 03:04:05.123456' WHERE id = 12")
        .update()
        .await?;

    for id in [10, 12] {
        app.put(format!("/organizations/{id}/restore"))
            .header("Sec-Fetch-Site", "same-origin")
            .header("X-Futago-Identity", signed_identity(user_id))
            .from("/organizations")
            .await
            .assert_redirect_to("/organizations")
            .assert_session_has("success", "Organization restored.");
    }

    app.assert_database_has(
        "organizations",
        json!({"id": 10, "deleted_at": null, "updated_at": null}),
    )
    .await;
    app.assert_database_has("organizations", json!({"id": 12, "deleted_at": null}))
        .await;

    Ok(())
}

#[laravel::test(app = app_with_identity_secret)]
async fn an_organization_restore_is_not_found_for_a_missing_or_malformed_organization(
    app: Application,
) -> laravel::Result<()> {
    let user_id = seed_organization_with_contacts().await?;

    for uri in ["/organizations/999/restore", "/organizations/abc/restore"] {
        app.put(uri)
            .header("Sec-Fetch-Site", "same-origin")
            .header("X-Futago-Identity", signed_identity(user_id))
            .await
            .assert_status(404);
    }

    Ok(())
}
