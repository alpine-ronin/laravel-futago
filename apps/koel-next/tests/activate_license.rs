use futago_laravel::legacy_rate_limiter::sha1_hex;
use laravel::db::{self, values};
use laravel::http::client;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const APP_KEY: &str = "base64:NObpYeJPZGYzFbO6ACVLDgnCiyMjW6xEnE2PpoezaOg=";
const KEY: &str = "38b1460a-5104-4067-a91d-77b872934d51";
const ACTIVATE: &str = "licenses.koel.dev/v1/licenses/activate";
const VALIDATE: &str = "licenses.koel.dev/v1/licenses/validate";
const FORBIDDEN: &str = "{\n    \"message\": \"This action is unauthorized.\"\n}";
const SERVER_ERROR: &str = "{\n    \"message\": \"Server Error\"\n}";

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("APP_KEY", APP_KEY)])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

/// User 1 is an admin who can manage settings, user 2 has no role.
async fn seed_users() {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    for (id, email) in [(1, "admin@koel.test"), (2, "user@koel.test")] {
        db::table("users")
            .insert(values! {
                id: id,
                name: "Koel",
                email: email,
                password: "",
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
        .insert(values! { id: 1, name: "manage settings", guard_name: "web" })
        .await
        .unwrap();
    db::table("role_has_permissions")
        .insert(values! { permission_id: 1, role_id: 1 })
        .await
        .unwrap();
    db::table("model_has_roles")
        .insert(values! { role_id: 1, model_type: "App\\Models\\User", model_id: 1 })
        .await
        .unwrap();
}

/// A license as PHP stores it, its key encrypted by `Crypt::encrypt()`.
async fn seed_license() {
    let key = laravel::crypt::encrypt_string(&format!("s:36:\"{KEY}\";")).unwrap();
    db::table("licenses")
        .insert(values! {
            id: 100,
            key: key,
            hash: sha1_hex(&format!("{KEY}{APP_KEY}")),
            instance: r#"{"id":"old-instance","name":"Koel Plus","created_at":"2021-04-06 14:08:46"}"#,
            meta: "{}",
        })
        .await
        .unwrap();
}

/// The license API's answer, from the PHP app's `license-activated-successful.json` fixture.
fn api_license(store_id: Value) -> Value {
    json!({
        "activated": true,
        "error": null,
        "license_key": {
            "id": 1,
            "status": "active",
            "key": KEY,
            "created_at": "2021-03-25 11:10:18",
            "expires_at": null,
        },
        "instance": {
            "id": "47596ad9-a811-4ebf-ac8a-03fc7b6d2a17",
            "name": "Test",
            "created_at": "2021-04-06 14:08:46",
        },
        "meta": {
            "store_id": store_id,
            "customer_id": 6,
            "customer_name": "Luke Skywalker",
            "customer_email": "luke@skywalker.com",
        },
    })
}

#[derive(db::FromRow)]
struct License {
    id: i64,
    key: String,
    hash: String,
    instance: String,
    meta: String,
    created_at: String,
    expires_at: Option<String>,
    is_updated_now: bool,
}

async fn licenses() -> Vec<License> {
    db::query!(
        "SELECT id, key, hash, instance, meta, created_at::text AS created_at, \
         expires_at::text AS expires_at, \
         abs(extract(epoch FROM (now() AT TIME ZONE 'UTC') - updated_at)) < 60 AS is_updated_now \
         FROM licenses ORDER BY id"
    )
    .select_as::<License>()
    .await
    .unwrap()
}

async fn activate(app: &Application) -> laravel::testing::TestResponse {
    app.post("/api/licenses/activate")
        .header("Authorization", "Bearer 1|futago-1")
        .json(json!({ "key": format!(" {KEY} ") }))
        .await
}

#[laravel::test(app = create)]
async fn an_admin_activates_a_license_phps_way(app: Application) {
    seed_users().await;
    let http = client::fake().with(ACTIVATE, api_license(json!(62_685)));

    let response = activate(&app).await;

    response.assert_status(204);
    assert_eq!(response.text(), "");
    http.assert_sent_count(1);
    http.assert_sent(|request| {
        request.url() == "https://licenses.koel.dev/v1/licenses/activate"
            && request.has_header("accept", "application/json")
            && request.body() == format!("license_key={KEY}&instance_name=Koel+Plus").as_bytes()
    });

    let licenses = licenses().await;
    assert_eq!(licenses.len(), 1);
    let license = &licenses[0];
    assert_eq!(
        laravel::crypt::decrypt_string(&license.key).unwrap(),
        format!("s:36:\"{KEY}\";")
    );
    assert_eq!(license.hash, sha1_hex(&format!("{KEY}{APP_KEY}")));
    assert_eq!(
        license.instance,
        r#"{"id":"47596ad9-a811-4ebf-ac8a-03fc7b6d2a17","name":"Test","created_at":"2021-04-06 14:08:46"}"#
    );
    assert_eq!(
        license.meta,
        r#"{"customer_id":"6","customer_name":"Luke Skywalker","customer_email":"luke@skywalker.com"}"#
    );
    assert_eq!(license.created_at, "2021-03-25 11:10:18");
    assert_eq!(license.expires_at, None);
    assert!(license.is_updated_now);
}

#[laravel::test(app = create)]
async fn iso_dates_keep_their_time_and_drop_their_fraction(app: Application) {
    seed_users().await;
    let mut body = api_license(json!(62_685));
    body["license_key"]["created_at"] = json!("2026-11-29T10:12:45.923456Z");
    body["license_key"]["expires_at"] = json!("2027-11-29T10:12:45+02:00");
    body["instance"]["created_at"] = json!("2026-11-29T10:15:02.654321Z");
    let _http = client::fake().with(ACTIVATE, body);

    activate(&app).await.assert_status(204);

    let license = &licenses().await[0];
    assert_eq!(license.created_at, "2026-11-29 10:12:45");
    assert_eq!(license.expires_at.as_deref(), Some("2027-11-29 10:12:45"));
    assert!(
        license
            .instance
            .ends_with(r#""created_at":"2026-11-29 10:15:02"}"#)
    );
}

#[laravel::test(app = create)]
async fn an_active_license_refuses_another_activation(app: Application) {
    seed_users().await;
    let http = client::fake().with(ACTIVATE, api_license(json!(62_685)));
    activate(&app).await.assert_status(204);

    let response = activate(&app).await;

    response.assert_status(403);
    assert_eq!(response.text(), FORBIDDEN);
    http.assert_sent_count(1);
}

#[laravel::test(app = create)]
async fn a_stored_license_is_validated_once_before_refusing(app: Application) {
    seed_users().await;
    seed_license().await;
    let http = client::fake().with(VALIDATE, api_license(json!(1)));

    for _ in 0..2 {
        activate(&app).await.assert_status(403);
    }

    http.assert_sent_count(1);
    http.assert_sent(|request| {
        request.body() == format!("license_key={KEY}&instance_id=old-instance").as_bytes()
    });
    let licenses = licenses().await;
    assert_eq!(licenses.len(), 1);
    assert_eq!(licenses[0].id, 100);
    assert!(licenses[0].instance.contains("47596ad9"));
}

#[laravel::test(app = create)]
async fn an_invalid_or_unverifiable_license_is_replaced(app: Application) {
    seed_users().await;

    for validation in [
        client::response().status(404),
        client::response().status(503),
    ] {
        db::table("licenses").delete().await.unwrap();
        laravel::cache::forget("license_status").await.unwrap();
        seed_license().await;
        let _http = client::fake()
            .with(VALIDATE, validation)
            .with(ACTIVATE, api_license(json!(62_685)));

        activate(&app).await.assert_status(204);

        let licenses = licenses().await;
        assert_eq!(licenses.len(), 1);
        assert_eq!(licenses[0].id, 100);
        assert!(licenses[0].instance.contains("47596ad9"));
    }
}

#[laravel::test(app = create)]
async fn a_failed_activation_is_a_server_error_and_stores_nothing(app: Application) {
    seed_users().await;
    let mut without_customer = api_license(json!(62_685));
    without_customer["meta"]["customer_name"] = Value::Null;

    for answer in [
        client::response()
            .status(404)
            .json(json!({ "activated": false, "error": "license_key not found." })),
        client::response().json(api_license(json!(42))),
        client::response().json(api_license(json!("62685"))),
        client::response().json(without_customer),
        client::response().body("not json"),
    ] {
        let _http = client::fake().with(ACTIVATE, answer);

        let response = activate(&app).await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), SERVER_ERROR);
    }

    let _http = client::fake().with(ACTIVATE, client::failed_connection());
    activate(&app).await.assert_status(500);
    assert!(licenses().await.is_empty());
}

#[laravel::test(app = create)]
async fn a_missing_or_invalid_key_answers_phps_validation_error(app: Application) {
    seed_users().await;
    let http = client::fake();
    let required = r#"{"message":"The key field is required.","errors":{"key":["The key field is required."]}}"#;
    let string =
        r#"{"message":"The key must be a string.","errors":{"key":["The key must be a string."]}}"#;

    for (body, expected) in [
        (json!({}), required),
        (json!({ "key": "  " }), required),
        (json!({ "key": [] }), required),
        (json!({ "key": 12 }), string),
        (json!({ "key": [KEY] }), string),
        (json!({ "key": { "0": KEY } }), string),
    ] {
        // User 2 can't activate a license: validation comes before the policy.
        let response = app
            .post("/api/licenses/activate")
            .header("Authorization", "Bearer 2|futago-2")
            .json(&body)
            .await;

        response
            .assert_status(422)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), expected, "{body}");
    }

    let response = app
        .post("/api/licenses/activate")
        .header("Authorization", "Bearer 1|futago-1")
        .form([("key[]", KEY)])
        .await;
    response.assert_status(422);
    assert_eq!(response.text(), string);
    http.assert_nothing_sent();
}

#[laravel::test(app = create)]
async fn a_user_who_cannot_manage_settings_is_refused(app: Application) {
    seed_users().await;
    let http = client::fake();

    let response = app
        .post("/api/licenses/activate")
        .header("Authorization", "Bearer 2|futago-2")
        .json(json!({ "key": KEY }))
        .await;

    response
        .assert_status(403)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), FORBIDDEN);
    http.assert_nothing_sent();
}

#[laravel::test(app = create)]
async fn guests_and_forged_tokens_are_unauthenticated(app: Application) {
    seed_users().await;
    let http = client::fake();

    for authorization in ["", "Bearer 1|futago-2"] {
        let response = app
            .post("/api/licenses/activate")
            .header("Authorization", authorization)
            .json(json!({}))
            .await;

        response.assert_status(401);
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    http.assert_nothing_sent();
}
