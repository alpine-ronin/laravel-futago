use std::collections::BTreeMap;

use futago_laravel::php_page::assert_same;
use laravel::db::{self, values};
use laravel::http::client;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";
const HOST: &str = "127.0.0.1:8001";
const TARGET: &str = "/api/listenbrainz/token";

const PHP_ANSWER: &str =
    include_str!("php/delete-api-listenbrainz-token/req-294bee6624a521fa.json");
const PHP_BODY: &str = include_str!("php/delete-api-listenbrainz-token/req-294bee6624a521fa.txt");
const PHP_GUEST_BODY: &str =
    include_str!("php/delete-api-listenbrainz-token/req-2af3590353b9e7d0.json.body");

/// How every ciphertext `Crypt` makes starts: the base64 of `{"iv":"`.
const CIPHERTEXT_START: &str = "eyJpdiI6";

/// Cells keyed `rows/<table>/<id>/<column>`, as in PHP's stored answers.
type Cells = BTreeMap<String, Value>;

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            (
                "APP_KEY",
                "base64:NObpYeJPZGYzFbO6ACVLDgnCiyMjW6xEnE2PpoezaOg=",
            ),
            ("TRANSCODE_BIT_RATE", ""),
            ("OUTPUT_BIT_RATE", "128"),
        ])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

/// Users 1 and 2 with these stored preferences and an unreadable Subsonic API key.
async fn seed_users(preferences: Option<&str>) {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    for (id, email) in [(1, "admin@koel.test"), (2, "other@koel.test")] {
        db::table("users")
            .insert(values! {
                id: id,
                name: "Flavio Raynor",
                email: email,
                preferences: preferences,
                subsonic_api_key: "not-a-ciphertext",
                organization_id: "01jf0000000000000000000000",
            })
            .await
            .unwrap();
    }
    app::testing::seed_sanctum_token(1).await.unwrap();
}

async fn delete_token(app: &Application) -> TestResponse {
    app.delete(TARGET)
        .header("Host", HOST)
        .header("Authorization", TOKEN_USER_1)
        .await
}

/// Audits are numbered from 1, since their sequence goes on from one test to the next. The tokens
/// are left out, as in replay: signing in refreshes `last_used_at`.
async fn cells() -> Cells {
    db::query!(
        "SELECT json_build_array('rows/' || rows.name || '/' || (rows.cells->>'id') || '/' || \
         cell.key, cell.value)::text \
         FROM (SELECT 'users' AS name, to_jsonb(users) AS cells FROM users \
         UNION ALL SELECT 'audits', to_jsonb(audits) \
         || jsonb_build_object('id', row_number() OVER (ORDER BY id)) FROM audits \
         UNION ALL SELECT 'organizations', to_jsonb(organizations) FROM organizations) AS rows, \
         jsonb_each(rows.cells) AS cell"
    )
    .select_as::<String>()
    .await
    .unwrap()
    .iter()
    .map(|cell| serde_json::from_str::<(String, Value)>(cell).unwrap())
    .collect()
}

/// The cells of `after` that `before` lacks or has with another value; no row may be deleted.
fn changed(before: &Cells, after: Cells) -> Cells {
    assert!(before.keys().all(|key| after.contains_key(key)));
    after
        .into_iter()
        .filter(|(key, value)| before.get(key) != Some(value))
        .collect()
}

/// `text` with its ciphertexts decrypted, since each encryption has its own IV.
fn decrypted(text: &str) -> String {
    let mut parts = text.split(CIPHERTEXT_START);
    let mut shown = parts.next().unwrap().to_owned();
    for part in parts {
        let end = part.find(['"', '\\']).unwrap_or(part.len());
        let (ciphertext, rest) = part.split_at(end);
        let secret =
            laravel::crypt::decrypt_string(&format!("{CIPHERTEXT_START}{ciphertext}")).unwrap();
        shown.push_str(&format!("<encrypted {secret}>{rest}"));
    }
    shown
}

fn stored_preferences(cells: &Cells, user_id: i64) -> Value {
    let stored = cells[&format!("rows/users/{user_id}/preferences")].as_str();
    serde_json::from_str(stored.unwrap()).unwrap()
}

#[laravel::test(app = create)]
async fn destroy_answers_and_changes_the_same_cells_as_php(app: Application) {
    let answer: Value = serde_json::from_str(PHP_ANSWER).unwrap();
    let mut expected: Cells = serde_json::from_value(answer["rows"].clone()).unwrap();
    let old_values: Value =
        serde_json::from_str(expected["rows/audits/1/old_values"].as_str().unwrap()).unwrap();
    seed_users(old_values["preferences"].as_str()).await;
    let before = cells().await;

    let response = delete_token(&app).await;

    response
        .assert_status(204)
        .assert_header_missing("content-type");
    assert_same(&response.text(), PHP_BODY);

    let mut actual = changed(&before, cells().await);
    // The address of whoever sends the request: the container's gateway for PHP's answer.
    expected.insert("rows/audits/1/ip_address".to_owned(), "127.0.0.1".into());
    for (key, value) in &mut expected {
        if value == "<changed>" {
            let changed = actual.get_mut(key).unwrap();
            assert!(changed.is_string(), "{key} is {changed}");
            *changed = value.clone();
        }
    }
    for cells in [&mut expected, &mut actual] {
        for value in cells.values_mut() {
            if let Value::String(text) = value {
                *text = decrypted(text);
            }
        }
    }
    assert_eq!(actual, expected);
}

#[laravel::test(app = create)]
async fn destroy_clears_the_token_and_keeps_the_other_preferences(app: Application) {
    let token = laravel::crypt::encrypt_string("my_token").unwrap();
    seed_users(Some(&format!(
        r#"{{"listenbrainz_token":"{token}","theme":"café/noir"}}"#
    )))
    .await;
    let before = cells().await;

    delete_token(&app).await.assert_status(204);

    let after = cells().await;
    let preferences = stored_preferences(&after, 1);
    assert!(preferences["listenbrainz_token"].is_null());
    assert_eq!(preferences["theme"], "café/noir");
    assert_eq!(
        after["rows/users/2/preferences"],
        before["rows/users/2/preferences"]
    );
}

#[laravel::test(app = create)]
async fn destroy_writes_nothing_when_the_preferences_do_not_change(app: Application) {
    seed_users(None).await;
    delete_token(&app).await.assert_status(204);
    let before = cells().await;
    assert_eq!(stored_preferences(&before, 1)["theme"], "classic");

    delete_token(&app).await.assert_status(204);

    assert_eq!(cells().await, before);
}

#[laravel::test(app = create)]
async fn destroy_fails_on_invalid_stored_preferences_without_saving(app: Application) {
    seed_users(Some(r#"{"repeat_mode":"SHUFFLE"}"#)).await;
    let before = cells().await;

    let response = delete_token(&app).await;

    response
        .assert_status(500)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
    assert_eq!(cells().await, before);
}

const VALIDATE_TOKEN: &str = "https://api.listenbrainz.org/1/validate-token";
const TOKEN_REQUIRED: &str =
    include_str!("php/post-api-listenbrainz-token/req-e2bb8a8422ff57a3.json.body");
const INVALID_TOKEN: &str =
    include_str!("php/post-api-listenbrainz-token/req-68fce189a927efe9.json.body");
const TOKEN_NOT_A_STRING: &str = r#"{"message":"The token must be a string.","errors":{"token":["The token must be a string."]}}"#;

async fn post_token(app: &Application, body: Value) -> TestResponse {
    app.post(TARGET)
        .header("Host", HOST)
        .header("User-Agent", "")
        .header("Authorization", TOKEN_USER_1)
        .json(body)
        .await
}

fn assert_unprocessable(response: &TestResponse, body: &str) {
    response
        .assert_status(422)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), body);
}

/// PHP's probes hold no accepted token, so the cells are those its `DELETE` answer changes.
#[laravel::test(app = create)]
async fn store_saves_a_token_that_listenbrainz_accepts(app: Application) {
    let answer: Value = serde_json::from_str(PHP_ANSWER).unwrap();
    let php_cells: Cells = serde_json::from_value(answer["rows"].clone()).unwrap();
    let old_values: Value =
        serde_json::from_str(php_cells["rows/audits/1/old_values"].as_str().unwrap()).unwrap();
    let stored = old_values["preferences"].as_str().unwrap();
    seed_users(Some(stored)).await;
    let before = cells().await;
    let http = client::fake().with(VALIDATE_TOKEN, json!({ "valid": true }));

    let response = post_token(&app, json!({ "token": " my_token " })).await;

    response
        .assert_status(204)
        .assert_header_missing("content-type");
    assert_eq!(response.text(), "");
    http.assert_sent_count(1);
    http.assert_sent(|request| {
        request.method() == "GET"
            && request.url() == VALIDATE_TOKEN
            && request.has_header("accept", "application/json")
            && request.has_header("authorization", "Token my_token")
    });

    let actual = changed(&before, cells().await);
    assert_eq!(
        actual.keys().collect::<Vec<_>>(),
        php_cells.keys().collect::<Vec<_>>()
    );

    let encoded = actual["rows/users/1/preferences"].as_str().unwrap();
    let php_encoded = php_cells["rows/users/1/preferences"].as_str().unwrap();
    let mut expected: Value = serde_json::from_str(&decrypted(php_encoded)).unwrap();
    expected["listenbrainz_token"] = "<encrypted my_token>".into();
    let saved: Value = serde_json::from_str(&decrypted(encoded)).unwrap();
    assert_eq!(saved, expected);

    let audited = |column: &str| -> Value {
        let cell = &actual[&format!("rows/audits/1/{column}")];
        serde_json::from_str(cell.as_str().unwrap()).unwrap()
    };
    assert_eq!(audited("old_values"), json!({ "preferences": stored }));
    assert_eq!(audited("new_values"), json!({ "preferences": encoded }));
    for column in [
        "auditable_id",
        "auditable_type",
        "event",
        "tags",
        "url",
        "user_agent",
        "user_id",
        "user_type",
    ] {
        let key = format!("rows/audits/1/{column}");
        assert_eq!(actual[&key], php_cells[&key], "{column}");
    }
}

#[laravel::test(app = create)]
async fn store_casts_the_answer_of_listenbrainz_as_php_does(app: Application) {
    seed_users(Some("{}")).await;

    for valid in [json!(1), json!("yes"), json!([0]), json!({})] {
        let _http = client::fake().with(
            VALIDATE_TOKEN,
            client::response()
                .status(401)
                .json(json!({ "valid": valid })),
        );
        post_token(&app, json!({ "token": "my_token" }))
            .await
            .assert_status(204);
    }
}

#[laravel::test(app = create)]
async fn store_refuses_a_token_that_listenbrainz_does_not_accept(app: Application) {
    seed_users(Some("{}")).await;
    let before = cells().await;

    for answer in [
        client::response().json(json!({ "valid": false })),
        client::response().json(json!({ "valid": "0" })),
        client::response().json(json!({ "valid": 0.0 })),
        client::response().json(json!({ "valid": [] })),
        client::response().json(json!({ "code": 200 })),
        client::response().json(json!([true])),
        client::response().status(500).body("<html>"),
        client::response().body(""),
    ] {
        let _http = client::fake().with(VALIDATE_TOKEN, answer);
        let response = post_token(&app, json!({ "token": "bad_token" })).await;
        assert_unprocessable(&response, INVALID_TOKEN);
    }

    let _http = client::fake().with(VALIDATE_TOKEN, client::failed_connection());
    let response = post_token(&app, json!({ "token": "bad_token" })).await;
    assert_unprocessable(&response, INVALID_TOKEN);

    assert_eq!(cells().await, before);
}

#[laravel::test(app = create)]
async fn store_refuses_a_token_that_fits_no_header(app: Application) {
    seed_users(Some("{}")).await;
    let _http = client::fake().with(VALIDATE_TOKEN, json!({ "valid": true }));

    let response = post_token(&app, json!({ "token": "my\ntoken" })).await;

    assert_unprocessable(&response, INVALID_TOKEN);
}

#[laravel::test(app = create)]
async fn store_requires_a_string_token_before_asking_listenbrainz(app: Application) {
    seed_users(Some("{}")).await;
    let before = cells().await;
    let http = client::fake().with(VALIDATE_TOKEN, json!({ "valid": true }));

    for (body, expected) in [
        (json!({}), TOKEN_REQUIRED),
        (json!({ "token": null }), TOKEN_REQUIRED),
        (json!({ "token": "  " }), TOKEN_REQUIRED),
        (json!({ "token": [] }), TOKEN_REQUIRED),
        (json!({ "token": ["a"] }), TOKEN_NOT_A_STRING),
        (json!({ "token": ["a", "b"] }), TOKEN_NOT_A_STRING),
        (json!({ "token": { "0": "a" } }), TOKEN_NOT_A_STRING),
        (json!({ "token": 12 }), TOKEN_NOT_A_STRING),
        (json!({ "token": false }), TOKEN_NOT_A_STRING),
    ] {
        assert_unprocessable(&post_token(&app, body).await, expected);
    }

    let form = app
        .post(TARGET)
        .header("Authorization", TOKEN_USER_1)
        .form([("token[]", "a")])
        .await;
    assert_unprocessable(&form, TOKEN_NOT_A_STRING);

    let variant = app
        .post(format!("{TARGET}?futago_corpus_variant=1"))
        .header("Host", HOST)
        .header("Authorization", TOKEN_USER_1)
        .await;
    assert_unprocessable(
        &variant,
        include_str!("php/post-api-listenbrainz-token/req-b2dcf004c34f6b56.json.body"),
    );

    http.assert_nothing_sent();
    assert_eq!(cells().await, before);
}

#[laravel::test(app = create)]
async fn store_reads_the_token_of_a_form_or_the_query_string(app: Application) {
    seed_users(Some("{}")).await;
    let http = client::fake().with(VALIDATE_TOKEN, json!({ "valid": true }));

    app.post(TARGET)
        .header("Authorization", TOKEN_USER_1)
        .form([("token", "form-token")])
        .await
        .assert_status(204);
    app.post(format!("{TARGET}?token=query-token"))
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(204);

    http.assert_sent(|request| request.has_header("authorization", "Token form-token"));
    http.assert_sent(|request| request.has_header("authorization", "Token query-token"));
}

#[laravel::test(app = create)]
async fn store_fails_on_invalid_stored_preferences_without_saving(app: Application) {
    seed_users(Some(r#"{"repeat_mode":"SHUFFLE"}"#)).await;
    let before = cells().await;
    let _http = client::fake().with(VALIDATE_TOKEN, json!({ "valid": true }));

    let response = post_token(&app, json!({ "token": "my_token" })).await;

    response.assert_status(500);
    assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
    assert_eq!(cells().await, before);
}

#[laravel::test(app = create)]
async fn store_answers_a_guest_or_a_forged_token_with_401(app: Application) {
    seed_users(Some("{}")).await;
    let before = cells().await;
    let http = client::fake();

    let guest = app
        .post(TARGET)
        .header("Host", HOST)
        .json(json!({ "token": "my_token" }))
        .await;
    let forged = app
        .post(TARGET)
        .header("Host", HOST)
        .header("Authorization", "Bearer 1|futago-2")
        .json(json!({}))
        .await;

    for response in [guest, forged] {
        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(
            response.text(),
            include_str!("php/post-api-listenbrainz-token/req-4a4f5e320bd9cacb.json.body")
        );
    }
    http.assert_nothing_sent();
    assert_eq!(cells().await, before);
}

#[laravel::test(app = create)]
async fn destroy_answers_a_guest_or_a_forged_token_with_401(app: Application) {
    seed_users(Some(r#"{"theme":"classic"}"#)).await;
    let before = cells().await;

    let guest = app.delete(TARGET).header("Host", HOST).await;
    let forged = app
        .delete(TARGET)
        .header("Host", HOST)
        .header("Authorization", "Bearer 1|futago-2")
        .await;

    for response in [guest, forged] {
        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_same(&response.text(), PHP_GUEST_BODY);
    }
    assert_eq!(cells().await, before);
}
