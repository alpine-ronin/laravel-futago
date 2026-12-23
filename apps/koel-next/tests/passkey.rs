use std::path::PathBuf;
use std::sync::Once;
use std::time::Duration;

use futago_laravel::legacy_rate_limiter::sha1_hex;
use futago_laravel::legacy_session;
use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them. Tests share
/// this storage: only `store_reads_the_options_the_php_app_issued` puts something in it.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("passkey");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("storage")).unwrap();
        std::fs::write(
            root.join(".env"),
            "APP_KEY=base64:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=\n",
        )
        .unwrap();
        // SAFETY: every test creates its app through this `Once` first, and only Rust code, which
        // locks the environment, reads it here.
        unsafe {
            std::env::set_var("FUTAGO_LEGACY_ENV", root.join(".env"));
            std::env::set_var("FUTAGO_LEGACY_STORAGE", root.join("storage"));
        }
    });
}

fn create() -> Application {
    create_with_demo("false")
}

fn create_demo() -> Application {
    create_with_demo("true")
}

fn create_with_demo(demo: &str) -> Application {
    use_test_php_storage();
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("APP_URL", "http://localhost"), ("KOEL_DEMO", demo)])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

async fn seed_users() {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    db::table("users")
        .insert([
            values! {
                id: 1,
                name: "Flavio Raynor",
                email: "admin@koel.test",
                password: "$2y$12$2s1oJ0j7mEJbYcUtl3ZQnuqXvUnVf1GXXl7b0kF0CTGh2Y8hHd9vK",
                public_id: "81c923bc-f3c1-4bf3-b0d4-85d5b015a22a",
                organization_id: "01jf0000000000000000000000",
            },
            values! {
                id: 2,
                name: "Other",
                email: "other@koel.test",
                password: "$2y$12$2s1oJ0j7mEJbYcUtl3ZQnuqXvUnVf1GXXl7b0kF0CTGh2Y8hHd9vK",
                public_id: "f2b0e9a4-5a0c-4b1e-9d4c-1c0f6b8a7e21",
                organization_id: "01jf0000000000000000000000",
            },
        ])
        .await
        .unwrap();
    app::testing::seed_sanctum_token(1).await.unwrap();
}

async fn seed_passkey(id: i64, user_id: i64, name: &str, credential: &str, used: bool) {
    let credential_id = format!("credential-{id}");
    let created_at: laravel::time::Timestamp = "2024-05-06T07:08:09Z".parse().unwrap();
    let last_used_at = used.then(|| {
        "2024-06-07T08:09:10Z"
            .parse::<laravel::time::Timestamp>()
            .unwrap()
    });
    db::query!(
        "INSERT INTO passkeys (id, user_id, name, credential_id, credential, last_used_at, created_at, updated_at) \
         VALUES ({id}, {user_id}, {name}, {credential_id}, CAST({credential} AS json), {last_used_at}, {created_at}, {created_at})"
    )
    .insert()
    .await
    .unwrap();
}

#[laravel::test(app = create)]
async fn index_answers_a_guest_with_koels_unauthenticated_body(app: Application) {
    let response = app
        .get("/api/me/passkeys")
        .header("Host", "127.0.0.1:8001")
        .await;

    response
        .assert_status(401)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        include_str!("php/get-api-me-passkeys/req-6771362f3378bb06.json.body"),
    );
}

#[laravel::test(app = create)]
async fn index_answers_a_forged_token_as_a_guest(app: Application) {
    seed_users().await;

    app.get("/api/me/passkeys")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", "Bearer 1|futago-2")
        .await
        .assert_status(401);
}

#[laravel::test(app = create)]
async fn index_answers_a_user_without_passkeys_with_phps_empty_collection(app: Application) {
    seed_users().await;

    let response = app
        .get("/api/me/passkeys")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_ok()
        .assert_header("content-type", "application/json");
    futago_laravel::php_page::assert_same(
        &response.text(),
        include_str!("php/get-api-me-passkeys/req-cd5786d14117bf00.json.body"),
    );
}

#[laravel::test(app = create)]
async fn index_lists_only_the_users_passkeys_as_passkey_resources(app: Application) {
    seed_users().await;
    seed_passkey(
        1,
        1,
        "Mac/Book é",
        r#"{"aaguid":"891494da-2c90-4d31-a9cd-4eab0aed1309"}"#,
        true,
    )
    .await;
    seed_passkey(
        2,
        2,
        "Other's",
        r#"{"aaguid":"bada5566-a7aa-401f-bd96-45619a55120d"}"#,
        false,
    )
    .await;
    seed_passkey(
        3,
        1,
        "Unknown",
        r#"{"aaguid":"00000000-0000-0000-0000-000000000000"}"#,
        false,
    )
    .await;
    seed_passkey(4, 1, "Not a string", r#"{"aaguid":42}"#, false).await;

    let response = app
        .get("/api/me/passkeys")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response.assert_ok();
    assert_eq!(
        response.text(),
        concat!(
            r#"[{"type":"passkeys","id":1,"name":"Mac\/Book \u00e9","authenticator":"S\u00e9same","#,
            r#""last_used_at":"2024-06-07T08:09:10.000000Z","created_at":"2024-05-06T07:08:09.000000Z"},"#,
            r#"{"type":"passkeys","id":3,"name":"Unknown","authenticator":null,"#,
            r#""last_used_at":null,"created_at":"2024-05-06T07:08:09.000000Z"},"#,
            r#"{"type":"passkeys","id":4,"name":"Not a string","authenticator":null,"#,
            r#""last_used_at":null,"created_at":"2024-05-06T07:08:09.000000Z"}]"#,
        ),
    );
}

/// Passkeys 1 and 3 belong to user 1, passkey 2 to user 2.
async fn seed_passkeys() {
    for (id, user_id) in [(1, 1), (2, 2), (3, 1)] {
        seed_passkey(id, user_id, "MacBook", "{}", false).await;
    }
}

async fn passkey_ids() -> Vec<i64> {
    db::query!("SELECT id FROM passkeys ORDER BY id")
        .select_as::<i64>()
        .await
        .unwrap()
}

#[laravel::test(app = create)]
async fn destroy_answers_a_guest_or_a_forged_token_with_koels_unauthenticated_body(
    app: Application,
) {
    seed_users().await;
    seed_passkeys().await;

    for request in [
        app.delete("/api/me/passkeys/1"),
        app.delete("/api/me/passkeys/1")
            .header("Authorization", "Bearer 1|futago-2"),
        app.delete("/api/me/passkeys/99999999"),
        app.delete("/api/me/passkeys/abc"),
    ] {
        let response = request.header("Host", "127.0.0.1:8001").await;

        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert_eq!(passkey_ids().await, [1, 2, 3]);
}

#[laravel::test(app = create)]
async fn destroy_deletes_only_the_users_own_passkey(app: Application) {
    seed_users().await;
    seed_passkeys().await;

    let response = app
        .delete("/api/me/passkeys/1")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response.assert_status(204);
    assert_eq!(response.text(), "");
    assert_eq!(passkey_ids().await, [2, 3]);
}

#[laravel::test(app = create)]
async fn destroy_refuses_another_users_passkey(app: Application) {
    seed_users().await;
    seed_passkeys().await;

    let response = app
        .delete("/api/me/passkeys/2")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_status(403)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        "{\n    \"message\": \"This action is unauthorized.\"\n}",
    );
    assert_eq!(passkey_ids().await, [1, 2, 3]);
}

#[laravel::test(app = create)]
async fn destroy_answers_a_missing_passkey_with_the_model_not_found_404(app: Application) {
    seed_users().await;
    seed_passkeys().await;

    let response = app
        .delete("/api/me/passkeys/99999999")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_status(404)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        "{\n    \"message\": \"No query results for model [App\\\\Models\\\\Passkey] 99999999\"\n}",
    );
    assert_eq!(passkey_ids().await, [1, 2, 3]);
}

#[laravel::test(app = create)]
async fn destroy_answers_an_id_postgresql_refuses_with_a_server_error(app: Application) {
    seed_users().await;

    let response = app
        .delete("/api/me/passkeys/abc")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .await;

    response
        .assert_status(500)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
}

const OPTIONS_KEY_USER_1: &str = "passkey registration options.1";
/// An ES256 COSE key: `{1: 2, 3: -7, -1: 1, -2: h'0101', -3: h'0202'}`.
const ES256_KEY: &[u8] = b"\xa5\x01\x02\x03\x26\x20\x01\x21\x42\x01\x01\x22\x42\x02\x02";
/// User present, user verified, backup eligible, backed up, attested credential data.
const FLAGS: u8 = 0b0101_1101;

/// What an authenticator answers with, valid for `registration_options()` by default.
struct Attestation {
    origin: &'static str,
    client_data_type: &'static str,
    challenge: &'static str,
    relying_party_id: &'static str,
    flags: u8,
    credential_id: Vec<u8>,
    public_key: &'static [u8],
}

impl Default for Attestation {
    fn default() -> Self {
        Self {
            origin: "http://localhost",
            client_data_type: "webauthn.create",
            challenge: "challenge",
            relying_party_id: "localhost",
            flags: FLAGS,
            credential_id: b"credential".to_vec(),
            public_key: ES256_KEY,
        }
    }
}

impl Attestation {
    fn client_data(&self) -> String {
        let data = json!({
            "type": self.client_data_type,
            "challenge": base64_url(self.challenge.as_bytes()),
            "origin": self.origin,
        });
        base64_url(data.to_string().as_bytes())
    }

    fn authenticator_data(&self) -> Vec<u8> {
        let mut data = Sha256::digest(self.relying_party_id.as_bytes()).to_vec();
        data.push(self.flags);
        data.extend(7u32.to_be_bytes());
        if self.flags & 0b0100_0000 != 0 {
            data.extend(hex::decode("bada5566a7aa401fbd9645619a55120d").unwrap());
            data.extend(
                u16::try_from(self.credential_id.len())
                    .unwrap()
                    .to_be_bytes(),
            );
            data.extend(&self.credential_id);
            data.extend(self.public_key);
        }
        data
    }

    fn credential(&self) -> Value {
        let data = self.authenticator_data();
        let mut object = b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData\x59".to_vec();
        object.extend(u16::try_from(data.len()).unwrap().to_be_bytes());
        object.extend(data);

        json!({
            "id": base64_url(&self.credential_id),
            "rawId": base64_url(&self.credential_id),
            "type": "public-key",
            "response": {
                "clientDataJSON": self.client_data(),
                "attestationObject": base64_url(&object),
                "transports": ["internal", "hybrid"],
            },
        })
    }
}

fn base64_url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let bits: Vec<u8> = bytes
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |shift| (byte >> shift) & 1))
        .collect();
    bits.chunks(6)
        .map(|chunk| {
            let sextet = chunk.iter().fold(0, |sextet, bit| (sextet << 1) | bit);
            char::from(ALPHABET[usize::from(sextet << (6 - chunk.len()))])
        })
        .collect()
}

/// `GenerateRegistrationOptions` for `APP_URL=http://localhost`, as `WebAuthn::toJson()` gives them.
fn registration_options() -> Value {
    json!({
        "challenge": base64_url(b"challenge"),
        "timeout": 60000,
        "rp": { "id": "localhost", "name": "localhost" },
        "user": { "id": base64_url(b"handle"), "name": "admin@koel.test", "displayName": "Flavio" },
        "pubKeyCredParams": [{ "type": "public-key", "alg": -7 }, { "type": "public-key", "alg": -257 }],
        "authenticatorSelection": { "requireResidentKey": true, "userVerification": "required", "residentKey": "required" },
        "attestation": "none",
        "excludeCredentials": [],
    })
}

async fn issue_options() {
    laravel::cache::put(
        OPTIONS_KEY_USER_1,
        registration_options(),
        Duration::from_secs(60),
    )
    .await
    .unwrap();
}

async fn store(app: &Application, host: &str, body: Value) -> TestResponse {
    app.post("/api/me/passkeys")
        .header("Host", host)
        .header("Authorization", TOKEN_USER_1)
        .json(body)
        .await
}

async fn store_attestation(app: &Application, attestation: &Attestation) -> TestResponse {
    let body = json!({ "name": "MacBook", "credential": attestation.credential() });
    store(app, "localhost", body).await
}

fn assert_credential_error(response: &TestResponse, message: &str) {
    response
        .assert_status(422)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        format!(r#"{{"message":"{message}","errors":{{"credential":["{message}"]}}}}"#),
    );
}

#[laravel::test(app = create)]
async fn store_answers_a_guest_or_a_forged_token_with_koels_unauthenticated_body(app: Application) {
    seed_users().await;

    for request in [
        app.post("/api/me/passkeys"),
        app.post("/api/me/passkeys")
            .header("Authorization", "Bearer 1|futago-2"),
    ] {
        let response = request.header("Host", "localhost").await;

        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
}

#[laravel::test(app = create)]
async fn store_registers_the_passkey_and_spends_the_options(app: Application) {
    seed_users().await;
    issue_options().await;

    let body = json!({ "name": " Mac/Book é ", "credential": Attestation::default().credential() });
    let response = store(&app, "localhost", body.clone()).await;

    response
        .assert_status(201)
        .assert_header("content-type", "application/json");
    let created_at = db::query!(
        "SELECT to_char(created_at, 'YYYY-MM-DD\"T\"HH24:MI:SS') FROM passkeys \
         WHERE created_at = updated_at AND last_used_at IS NULL AND user_id = 1"
    )
    .select_one_as::<String>()
    .await
    .unwrap()
    .unwrap();
    let id = passkey_ids().await[0];
    assert_eq!(
        response.text(),
        format!(
            r#"{{"type":"passkeys","id":{id},"name":"Mac\/Book \u00e9","authenticator":"1Password","last_used_at":null,"created_at":"{created_at}.000000Z"}}"#
        ),
    );

    let stored = db::query!("SELECT credential_id || ' ' || credential::text FROM passkeys")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        stored,
        format!(
            concat!(
                r#"{id} {{"publicKeyCredentialId":"{id}","type":"public-key","#,
                r#""transports":["internal","hybrid"],"attestationType":"none","trustPath":[],"#,
                r#""aaguid":"bada5566-a7aa-401f-bd96-45619a55120d","credentialPublicKey":"{key}","#,
                r#""userHandle":"{handle}","counter":7,"backupEligible":true,"backupStatus":true,"#,
                r#""uvInitialized":true}}"#,
            ),
            id = base64_url(b"credential"),
            key = base64_url(ES256_KEY),
            handle = base64_url(b"handle"),
        ),
    );

    let again = store(&app, "localhost", body).await;
    assert_credential_error(&again, "Passkey setup timed out. Please try again.");
}

#[laravel::test(app = create)]
async fn store_reads_the_options_the_php_app_issued(app: Application) {
    seed_users().await;
    app::testing::seed_sanctum_token(2).await.unwrap();
    let key = db::query!("SELECT md5('koel-hash:passkey registration options.2')")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap();
    let hash = sha1_hex(&key);
    let cache = legacy_session::config().unwrap().cache();
    let file = cache.join(&hash[..2]).join(&hash[2..4]).join(&hash);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let options = registration_options().to_string();
    let request = || {
        app.post("/api/me/passkeys")
            .header("Host", "localhost")
            .header("Authorization", "Bearer 2|futago-2")
            .json(json!({ "name": "MacBook", "credential": Attestation::default().credential() }))
    };

    let expired = format!("0000000001s:{}:\"{options}\";", options.len());
    std::fs::write(&file, expired).unwrap();
    assert_credential_error(
        &request().await,
        "Passkey setup timed out. Please try again.",
    );

    let fresh = format!("9000000000s:{}:\"{options}\";", options.len());
    std::fs::write(&file, fresh).unwrap();
    request().await.assert_status(201);
    assert!(!file.exists());
}

#[laravel::test(app = create)]
async fn store_validates_the_input_like_store_passkey_request(app: Application) {
    seed_users().await;

    let missing = store(&app, "localhost", json!({ "name": "  " })).await;
    missing
        .assert_status(422)
        .assert_header("content-type", "application/json");
    assert_eq!(
        missing.text(),
        concat!(
            r#"{"message":"The name field is required. (and 5 more errors)","errors":{"#,
            r#""name":["The name field is required."],"#,
            r#""credential":["The credential field is required."],"#,
            r#""credential.id":["The credential.id field is required."],"#,
            r#""credential.rawId":["The credential.raw id field is required."],"#,
            r#""credential.type":["The credential.type field is required."],"#,
            r#""credential.response":["The credential.response field is required."]}}"#,
        ),
    );

    let body = json!({
        "name": ["MacBook"],
        "credential": { "id": 1, "rawId": ["a"], "type": 2, "response": "b" },
    });
    let mistyped = store(&app, "localhost", body).await;
    mistyped.assert_status(422);
    assert_eq!(
        mistyped.text(),
        concat!(
            r#"{"message":"The name must be a string. (and 5 more errors)","errors":{"#,
            r#""name":["The name must be a string."],"#,
            r#""credential.id":["The credential.id must be a string."],"#,
            r#""credential.rawId":["The credential.raw id must be a string."],"#,
            r#""credential.type":["The credential.type must be a string.","The selected credential.type is invalid."],"#,
            r#""credential.response":["The credential.response must be an array."]}}"#,
        ),
    );

    let mut credential = Attestation::default().credential();
    credential["type"] = json!("password");
    let body = json!({ "name": "é".repeat(256), "credential": credential });
    let refused = store(&app, "localhost", body).await;
    refused.assert_status(422);
    assert_eq!(
        refused.text(),
        concat!(
            r#"{"message":"The name may not be greater than 255 characters. (and 1 more error)","errors":{"#,
            r#""name":["The name may not be greater than 255 characters."],"#,
            r#""credential.type":["The selected credential.type is invalid."]}}"#,
        ),
    );
}

#[laravel::test(app = create)]
async fn store_refuses_an_unreadable_credential_without_spending_the_options(app: Application) {
    seed_users().await;
    issue_options().await;

    let valid = Attestation::default().credential();
    for (pointer, value) in [
        ("/rawId", json!(base64_url(b"other"))),
        ("/id", json!("Y3JlZGVudGlhbA==")),
        ("/response", json!({ "clientDataJSON": "e30" })),
        ("/response/clientDataJSON", json!("e30")),
        ("/response/clientDataJSON", json!(null)),
        ("/response/attestationObject", json!("oA")),
        ("/response/attestationObject", json!("not base64!")),
        ("/response/transports", json!("internal")),
    ] {
        let mut credential = valid.clone();
        *credential.pointer_mut(pointer).unwrap() = value;
        let body = json!({ "name": "MacBook", "credential": credential });

        let response = store(&app, "localhost", body).await;

        assert_credential_error(&response, "Invalid passkey credential.");
    }

    store_attestation(&app, &Attestation::default())
        .await
        .assert_status(201);
}

#[laravel::test(app = create)]
async fn store_accepts_the_app_url_and_the_requests_address_under_the_relying_party_id(
    app: Application,
) {
    seed_users().await;

    for (index, (host, origin)) in [
        ("localhost:8001", "http://localhost:8001"),
        ("music.localhost", "http://music.localhost"),
        ("localhost:8001", "http://localhost"),
        ("localhost", "http://localhost:80"),
    ]
    .into_iter()
    .enumerate()
    {
        issue_options().await;
        let attestation = Attestation {
            origin,
            credential_id: format!("credential-{index}").into_bytes(),
            ..Attestation::default()
        };
        let body = json!({ "name": "MacBook", "credential": attestation.credential() });

        store(&app, host, body).await.assert_status(201);
    }
}

#[laravel::test(app = create)]
async fn store_refuses_a_mismatched_address(app: Application) {
    seed_users().await;

    for (host, origin) in [
        ("localhost", "http://localhost:8001"),
        ("music.localhost", "http://admin.localhost"),
        ("localhost:8001", "https://localhost:8001"),
        ("example.com", "http://example.com"),
        ("localhost", "android:apk-key-hash:abc"),
    ] {
        issue_options().await;
        let attestation = Attestation {
            origin,
            ..Attestation::default()
        };
        let body = json!({ "name": "MacBook", "credential": attestation.credential() });

        let response = store(&app, host, body).await;

        assert_credential_error(&response, "Passkeys can't be added from this address.");
    }
    assert_eq!(passkey_ids().await, [0i64; 0]);
}

#[laravel::test(app = create)]
async fn store_refuses_an_attestation_the_ceremony_rejects(app: Application) {
    seed_users().await;
    let valid = Attestation::default;

    for attestation in [
        Attestation {
            challenge: "another challenge",
            ..valid()
        },
        Attestation {
            client_data_type: "payment.get",
            ..valid()
        },
        Attestation {
            relying_party_id: "example.com",
            ..valid()
        },
        // The user was not present, was not verified, a backup without eligibility, no credential.
        Attestation {
            flags: FLAGS & !0b0000_0001,
            ..valid()
        },
        Attestation {
            flags: FLAGS & !0b0000_0100,
            ..valid()
        },
        Attestation {
            flags: FLAGS & !0b0000_1000,
            ..valid()
        },
        Attestation {
            flags: FLAGS & !0b0100_0000,
            ..valid()
        },
        // `{1: 1, 3: -8}`: EdDSA is not among the options.
        Attestation {
            public_key: b"\xa2\x01\x01\x03\x27",
            ..valid()
        },
        Attestation {
            credential_id: vec![1; 1024],
            ..valid()
        },
        Attestation {
            origin: "HTTP://localhost",
            ..valid()
        },
    ] {
        issue_options().await;

        let response = store_attestation(&app, &attestation).await;

        assert_credential_error(&response, "Unable to register this passkey.");
    }
    assert_eq!(passkey_ids().await, [0i64; 0]);
}

#[laravel::test(app = create)]
async fn store_refuses_a_credential_that_is_already_registered(app: Application) {
    seed_users().await;
    seed_passkey(9, 2, "Other's", "{}", false).await;
    let credential_id = base64_url(b"credential");
    db::query!("UPDATE passkeys SET credential_id = {credential_id}")
        .update()
        .await
        .unwrap();
    issue_options().await;

    let response = store_attestation(&app, &Attestation::default()).await;

    assert_credential_error(&response, "Unable to register this passkey.");
    assert_eq!(passkey_ids().await, [9]);
}

#[laravel::test(app = create)]
async fn store_refuses_a_sign_in_assertion(app: Application) {
    seed_users().await;
    issue_options().await;
    let attestation = Attestation::default();
    let mut credential = attestation.credential();
    credential["response"] = json!({
        "clientDataJSON": attestation.client_data(),
        "authenticatorData": base64_url(&attestation.authenticator_data()),
        "signature": base64_url(b"signature"),
        "userHandle": null,
    });

    let body = json!({ "name": "MacBook", "credential": credential });
    let response = store(&app, "localhost", body).await;

    assert_credential_error(&response, "Unable to register passkey. Please try again.");
}

#[laravel::test(app = create)]
async fn store_fails_like_php_on_a_key_without_algorithm_or_a_name_the_column_refuses(
    app: Application,
) {
    seed_users().await;
    let without_algorithm = Attestation {
        public_key: b"\xa1\x01\x02",
        ..Attestation::default()
    };

    for (name, attestation) in [
        ("MacBook".to_owned(), without_algorithm),
        ("a".repeat(192), Attestation::default()),
    ] {
        issue_options().await;
        let body = json!({ "name": name, "credential": attestation.credential() });

        let response = store(&app, "localhost", body).await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
    }
}

#[laravel::test(app = create_demo)]
async fn store_is_disabled_in_demo_mode_before_validation(app: Application) {
    seed_users().await;

    let response = store(&app, "localhost", json!({ "name": "MacBook" })).await;

    response
        .assert_status(403)
        .assert_header("content-type", "application/json");
    assert_eq!(
        response.text(),
        "{\n    \"message\": \"This action is disabled in demo mode.\"\n}",
    );
}
