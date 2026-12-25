use std::collections::BTreeMap;

use futago_laravel::php_page::assert_same;
use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::Value;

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
