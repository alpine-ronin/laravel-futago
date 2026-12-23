use std::path::PathBuf;
use std::sync::Once;
use std::time::Duration;

use futago_laravel::legacy_rate_limiter::sha1_hex;
use futago_laravel::legacy_session;
use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const PATH: &str = "/api/me/passkey-login";
const NOW: i64 = 1_234_567_890;
const FAR_FUTURE: i64 = 9_000_000_000;
const INVALID_CREDENTIALS: &str = "{\n    \"message\": \"Invalid credentials\"\n}";
const SERVER_ERROR: &str = "{\n    \"message\": \"Server Error\"\n}";
const REJECTED: &str = "Unable to verify this passkey.";

const CHALLENGE: &[u8] = b"challenge";
const CREDENTIAL_ID: &[u8] = b"credential";
const HANDLE: &[u8] = b"handle";
/// User present, user verified, backup eligible, backed up.
const FLAGS: u8 = 0b0001_1101;

/// P-256's generator, the public key of the private key 1.
const GENERATOR_X: &str = "6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296";
const GENERATOR_Y: &str = "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5";
const P256_ORDER: &str = "ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551";

/// Points the app at a disposable PHP `.env` and `storage`, before anything reads them. Tests share
/// this storage, so each one uses its own login tokens.
fn use_test_php_storage() {
    static STORAGE: Once = Once::new();
    STORAGE.call_once(|| {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("login");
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
    use_test_php_storage();
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("APP_URL", "http://localhost")])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

/// User 1, with two-factor enabled, which a passkey login skips.
async fn seed_user() {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    db::table("users")
        .insert(values! {
            id: 1,
            name: "Flavio",
            email: "flavio@koel.test",
            organization_id: "01jf0000000000000000000000",
        })
        .await
        .unwrap();
    db::query!("UPDATE users SET two_factor_confirmed_at = now()")
        .update()
        .await
        .unwrap();
}

async fn seed_passkey(public_key: &[u8]) {
    let credential_id = base64_url(CREDENTIAL_ID);
    let credential = json!({
        "publicKeyCredentialId": credential_id,
        "type": "public-key",
        "transports": ["internal"],
        "attestationType": "none",
        "trustPath": [],
        "aaguid": "bada5566-a7aa-401f-bd96-45619a55120d",
        "credentialPublicKey": base64_url(public_key),
        "userHandle": base64_url(HANDLE),
        "counter": 5,
        "backupEligible": false,
        "backupStatus": false,
        "uvInitialized": false,
    })
    .to_string();
    db::query!(
        "INSERT INTO passkeys (user_id, name, credential_id, credential, created_at, updated_at) \
         VALUES (1, 'MacBook', {credential_id}, CAST({credential} AS json), \
         '2024-05-06 07:08:09', '2024-05-06 07:08:09')"
    )
    .insert()
    .await
    .unwrap();
}

async fn stored_passkey() -> String {
    db::query!(
        "SELECT concat_ws(' ', coalesce(last_used_at::text, 'never'), updated_at, credential::text) \
         FROM passkeys"
    )
    .select_one_as::<String>()
    .await
    .unwrap()
    .unwrap()
}

/// `cache_key('passkey login options', $loginToken)`.
async fn cache_key(login_token: &str) -> String {
    let plain_key = format!("koel-hash:passkey login options.{login_token}");
    db::query!("SELECT md5({plain_key})")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap()
}

fn cache_file(key: &str) -> PathBuf {
    let hash = sha1_hex(key);
    let cache = legacy_session::config().unwrap().cache();
    cache.join(&hash[..2]).join(&hash[2..4]).join(hash)
}

fn login_options() -> Value {
    json!({
        "challenge": base64_url(CHALLENGE),
        "timeout": 60000,
        "rpId": "localhost",
        "allowCredentials": [],
        "userVerification": "required",
    })
}

/// What PHP's `PasskeyService::generateLoginOptions()` caches.
async fn issue_options_until(login_token: &str, expiry: i64) {
    let file = cache_file(&cache_key(login_token).await);
    let options = login_options().to_string();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        file,
        format!("{expiry:010}s:{}:\"{options}\";", options.len()),
    )
    .unwrap();
}

async fn issue_options(login_token: &str) {
    issue_options_until(login_token, FAR_FUTURE).await;
}

async fn stored_tokens() -> Vec<String> {
    db::query!(
        "SELECT concat_ws(' ', id, name, abilities, tokenable_type, tokenable_id, token) \
         FROM personal_access_tokens ORDER BY id"
    )
    .select_as::<String>()
    .await
    .unwrap()
}

/// How the database keeps the plain text token of user 1.
fn stored(token: &str, abilities: &str) -> String {
    let (id, plain_text) = token.split_once('|').unwrap();
    let hash = hex::encode(Sha256::digest(plain_text.as_bytes()));
    format!("{id} Koel [\"{abilities}\"] App\\Models\\User 1 {hash}")
}

async fn login_from(
    app: &Application,
    host: &str,
    login_token: &str,
    credential: Value,
) -> TestResponse {
    app.post(PATH)
        .header("Host", host)
        .json(json!({ "login_token": login_token, "credential": credential }))
        .await
}

async fn login(app: &Application, login_token: &str, credential: Value) -> TestResponse {
    login_from(app, "localhost", login_token, credential).await
}

fn assert_exact(response: &TestResponse, status: u16, body: &str) {
    assert_eq!(response.text(), body);
    response
        .assert_status(status)
        .assert_header("content-type", "application/json");
}

fn assert_credential_error(response: &TestResponse, message: &str) {
    assert_exact(
        response,
        422,
        &format!(r#"{{"message":"{message}","errors":{{"credential":["{message}"]}}}}"#),
    );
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

fn es256_key() -> Vec<u8> {
    let (x, y) = (
        hex::decode(GENERATOR_X).unwrap(),
        hex::decode(GENERATOR_Y).unwrap(),
    );
    [
        b"\xa5\x01\x02\x03\x26\x20\x01\x21\x58\x20",
        &x[..],
        b"\x22\x58\x20",
        &y,
    ]
    .concat()
}

/// `left - right`, or `None` below zero, for big-endian numbers of the same length.
fn subtract(left: &[u8], right: &[u8]) -> Option<Vec<u8>> {
    let mut borrow = 0;
    let mut difference: Vec<u8> = left
        .iter()
        .zip(right)
        .rev()
        .map(|(left, right)| {
            let digit = i16::from(*left) - i16::from(*right) - borrow;
            borrow = i16::from(digit < 0);
            digit.rem_euclid(256) as u8
        })
        .collect();
    difference.reverse();
    (borrow == 0).then_some(difference)
}

/// The raw signature of the private key 1 with the nonce 1: `r` is the generator's x and
/// `s = digest + r` modulo the order.
fn es256_signature(message: &[u8]) -> Vec<u8> {
    let r = hex::decode(GENERATOR_X).unwrap();
    let order = [vec![0], hex::decode(P256_ORDER).unwrap()].concat();
    let mut carry = 0;
    let mut s: Vec<u8> = Sha256::digest(message)
        .iter()
        .zip(&r)
        .rev()
        .map(|(digest, r)| {
            let digit = u16::from(*digest) + u16::from(*r) + carry;
            carry = digit >> 8;
            digit as u8
        })
        .collect();
    s.push(carry as u8);
    s.reverse();
    while let Some(reduced) = subtract(&s, &order) {
        s = reduced;
    }
    [&r[..], &s[1..]].concat()
}

/// A key made for one message whose digest is odd, and its signature: 2⁶⁸³ is the cube root of
/// the encoded message modulo `2²⁰⁴⁹ - encoded message`.
fn rs256_key_and_signature(message: &[u8]) -> (Vec<u8>, Vec<u8>) {
    const SIZE: usize = 257;
    let digest_info = hex::decode("3031300d060960864801650304020105000420").unwrap();
    let mut encoded = vec![0, 1];
    encoded.resize(SIZE - 32 - digest_info.len() - 1, 0xff);
    encoded.push(0);
    encoded.extend(digest_info);
    encoded.extend(Sha256::digest(message));

    let mut power = vec![0; SIZE];
    power[0] = 2;
    let modulus = subtract(&power, &encoded).unwrap();
    let mut signature = vec![0; SIZE];
    signature[SIZE - 1 - 683 / 8] = 1 << (683 % 8);
    let key = [
        b"\xa4\x01\x03\x03\x39\x01\x00\x20\x59\x01\x01",
        &modulus[..],
        b"\x21\x41\x03",
    ]
    .concat();
    (key, signature)
}

/// What an authenticator answers with, valid by default for `login_options()` and the passkey of
/// `seed_passkey(&es256_key())`.
struct Assertion {
    kind: &'static str,
    challenge: &'static [u8],
    origin: &'static str,
    extra: Value,
    relying_party_id: &'static str,
    flags: u8,
    counter: u32,
    credential_id: &'static [u8],
    user_handle: Value,
}

impl Default for Assertion {
    fn default() -> Self {
        Self {
            kind: "webauthn.get",
            challenge: CHALLENGE,
            origin: "http://localhost",
            extra: json!({}),
            relying_party_id: "localhost",
            flags: FLAGS,
            counter: 6,
            credential_id: CREDENTIAL_ID,
            user_handle: json!(base64_url(HANDLE)),
        }
    }
}

impl Assertion {
    fn client_data(&self) -> String {
        let mut data = json!({
            "type": self.kind,
            "challenge": base64_url(self.challenge),
            "origin": self.origin,
        });
        for (key, value) in self.extra.as_object().unwrap() {
            data[key] = value.clone();
        }
        data.to_string()
    }

    fn data(&self) -> Vec<u8> {
        let mut data = Sha256::digest(self.relying_party_id).to_vec();
        data.push(self.flags);
        data.extend(self.counter.to_be_bytes());
        data
    }

    fn signed_message(&self) -> Vec<u8> {
        let mut message = self.data();
        message.extend(Sha256::digest(self.client_data()));
        message
    }

    fn credential(&self) -> Value {
        self.credential_signed(&es256_signature(&self.signed_message()))
    }

    fn credential_signed(&self, signature: &[u8]) -> Value {
        json!({
            "id": base64_url(self.credential_id),
            "rawId": base64_url(self.credential_id),
            "type": "public-key",
            "response": {
                "clientDataJSON": base64_url(self.client_data().as_bytes()),
                "authenticatorData": base64_url(&self.data()),
                "signature": base64_url(signature),
                "userHandle": self.user_handle,
            },
        })
    }
}

#[laravel::test(app = create)]
async fn a_passkey_logs_in_once_without_a_two_factor_challenge_and_is_updated(app: Application) {
    seed_user().await;
    seed_passkey(&es256_key()).await;
    app.travel_to(Timestamp::from_second(NOW).unwrap());
    issue_options("valid").await;
    let credential = Assertion::default().credential();

    let response = login(&app, " valid ", credential.clone()).await;

    let body: Value = serde_json::from_str(&response.text()).unwrap();
    let (api, audio) = (
        body["token"].as_str().unwrap(),
        body["audio-token"].as_str().unwrap(),
    );
    assert_exact(
        &response,
        200,
        &format!(r#"{{"token":"{api}","audio-token":"{audio}"}}"#),
    );
    assert_eq!(
        stored_tokens().await,
        [stored(api, "*"), stored(audio, "audio")]
    );
    assert_eq!(
        std::fs::read_to_string(cache_file(&format!("app.composite-tokens.{api}"))).unwrap(),
        format!("9999999999s:{}:\"{audio}\";", audio.len())
    );
    assert_eq!(
        stored_passkey().await,
        format!(
            concat!(
                "2009-02-13 23:31:30 2009-02-13 23:31:30 ",
                r#"{{"publicKeyCredentialId":"{}","type":"public-key","transports":["internal"],"#,
                r#""attestationType":"none","trustPath":[],"aaguid":"bada5566-a7aa-401f-bd96-45619a55120d","#,
                r#""credentialPublicKey":"{}","userHandle":"{}","counter":6,"#,
                r#""backupEligible":true,"backupStatus":true,"uvInitialized":true}}"#,
            ),
            base64_url(CREDENTIAL_ID),
            base64_url(&es256_key()),
            base64_url(HANDLE),
        ),
    );

    assert!(!cache_file(&cache_key("valid").await).exists());
    assert_exact(
        &login(&app, "valid", credential).await,
        401,
        INVALID_CREDENTIALS,
    );

    let bearer = format!("Bearer {api}");
    app.get("/api/me/passkeys")
        .header("Authorization", &bearer)
        .await
        .assert_status(200);
}

#[laravel::test(app = create)]
async fn options_in_this_apps_cache_log_in_once_too(app: Application) {
    seed_user().await;
    seed_passkey(&es256_key()).await;
    let key = cache_key("own").await;
    laravel::cache::put(&key, login_options(), Duration::from_secs(60))
        .await
        .unwrap();
    let mut assertion = Assertion {
        user_handle: json!(null),
        ..Assertion::default()
    };

    login(&app, "own", assertion.credential())
        .await
        .assert_status(200);

    assertion.counter = 7;
    assert_exact(
        &login(&app, "own", assertion.credential()).await,
        401,
        INVALID_CREDENTIALS,
    );
}

#[laravel::test(app = create)]
async fn an_unknown_or_expired_login_token_is_refused(app: Application) {
    seed_user().await;
    seed_passkey(&es256_key()).await;
    issue_options_until("expired", 1_700_000_000).await;

    for login_token in ["unknown", "expired", "nul\u{0}byte"] {
        let response = login(&app, login_token, Assertion::default().credential()).await;
        assert_exact(&response, 401, INVALID_CREDENTIALS);
    }
    assert!(stored_tokens().await.is_empty());
}

#[laravel::test(app = create)]
async fn invalid_fields_answer_phps_validation_errors(app: Application) {
    let required = app.post(PATH).json(json!({ "login_token": " " })).await;
    assert_exact(
        &required,
        422,
        concat!(
            r#"{"message":"The login token field is required. (and 5 more errors)","errors":{"#,
            r#""login_token":["The login token field is required."],"#,
            r#""credential":["The credential field is required."],"#,
            r#""credential.id":["The credential.id field is required."],"#,
            r#""credential.rawId":["The credential.raw id field is required."],"#,
            r#""credential.type":["The credential.type field is required."],"#,
            r#""credential.response":["The credential.response field is required."]}}"#,
        ),
    );

    let mistyped = app
        .post(PATH)
        .json(json!({
            "login_token": ["a"],
            "credential": { "id": 1, "rawId": ["a"], "type": 2, "response": "b" },
        }))
        .await;
    assert_exact(
        &mistyped,
        422,
        concat!(
            r#"{"message":"The login token must be a string. (and 5 more errors)","errors":{"#,
            r#""login_token":["The login token must be a string."],"#,
            r#""credential.id":["The credential.id must be a string."],"#,
            r#""credential.rawId":["The credential.raw id must be a string."],"#,
            r#""credential.type":["The credential.type must be a string.","The selected credential.type is invalid."],"#,
            r#""credential.response":["The credential.response must be an array."]}}"#,
        ),
    );
}

#[laravel::test(app = create)]
async fn an_unreadable_credential_does_not_spend_the_login_token(app: Application) {
    seed_user().await;
    seed_passkey(&es256_key()).await;
    issue_options("unreadable").await;
    let valid = Assertion::default().credential();

    for (pointer, value) in [
        ("/rawId", json!(base64_url(b"other"))),
        ("/response/clientDataJSON", json!("e30")),
        ("/response/authenticatorData", json!("AAAA")),
        ("/response/signature", json!(null)),
        ("/response/userHandle", json!(1)),
    ] {
        let mut credential = valid.clone();
        *credential.pointer_mut(pointer).unwrap() = value;
        assert_credential_error(
            &login(&app, "unreadable", credential).await,
            "Invalid passkey credential.",
        );
    }

    login(&app, "unreadable", valid).await.assert_status(200);
}

#[laravel::test(app = create)]
async fn a_passkey_works_only_from_the_app_url_or_the_requests_own_address(app: Application) {
    seed_user().await;
    seed_passkey(&es256_key()).await;

    for (host, origin) in [
        ("localhost", "http://localhost:8001"),
        ("music.localhost", "http://admin.localhost"),
        ("koel.test", "http://koel.test"),
    ] {
        issue_options("address").await;
        let assertion = Assertion {
            origin,
            ..Assertion::default()
        };
        assert_credential_error(
            &login_from(&app, host, "address", assertion.credential()).await,
            "Passkeys can't be used from this address.",
        );
        assert!(!cache_file(&cache_key("address").await).exists());
    }

    issue_options("address").await;
    let assertion = Assertion {
        origin: "http://music.localhost:8001",
        ..Assertion::default()
    };
    login_from(
        &app,
        "music.localhost:8001",
        "address",
        assertion.credential(),
    )
    .await
    .assert_status(200);
}

#[laravel::test(app = create)]
async fn an_unknown_passkey_or_an_attestation_is_refused(app: Application) {
    seed_user().await;
    seed_passkey(&es256_key()).await;

    issue_options("other").await;
    let unknown = Assertion {
        credential_id: b"unknown",
        ..Assertion::default()
    };
    assert_credential_error(
        &login(&app, "other", unknown.credential()).await,
        "Passkey not recognized. It may have been removed from your account.",
    );

    issue_options("other").await;
    let assertion = Assertion::default();
    let object = [
        b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData\x58\x25",
        &assertion.data()[..],
    ]
    .concat();
    let mut attestation = assertion.credential();
    attestation["response"]["attestationObject"] = json!(base64_url(&object));
    assert_credential_error(
        &login(&app, "other", attestation).await,
        "Unable to verify passkey. Please try again.",
    );
}

// Two tests, for the route answers ten requests a minute.
type Change = fn(&mut Assertion);

async fn assert_rejected(app: &Application, cases: &[(&str, Change)]) {
    seed_user().await;
    seed_passkey(&es256_key()).await;
    let before = stored_passkey().await;

    for (name, change) in cases {
        let login_token = format!("ceremony {name}");
        issue_options(&login_token).await;
        let mut assertion = Assertion::default();
        change(&mut assertion);
        let response = login(app, &login_token, assertion.credential()).await;
        assert_eq!(response.status(), 422, "{name}");
        assert_credential_error(&response, REJECTED);
    }

    assert_eq!(stored_passkey().await, before);
    assert!(stored_tokens().await.is_empty());
}

#[laravel::test(app = create)]
async fn client_data_that_fails_the_ceremony_is_refused(app: Application) {
    assert_rejected(
        &app,
        &[
            ("type", |it| it.kind = "payment.get"),
            ("challenge", |it| it.challenge = b"another"),
            ("origin's case", |it| it.origin = "http://LOCALHOST"),
            ("top origin", |it| {
                it.extra = json!({ "topOrigin": "http://localhost" });
            }),
            ("user handle", |it| {
                it.user_handle = json!(base64_url(b"other"));
            }),
        ],
    )
    .await;
}

#[laravel::test(app = create)]
async fn authenticator_data_that_fails_the_ceremony_is_refused(app: Application) {
    assert_rejected(
        &app,
        &[
            ("relying party", |it| it.relying_party_id = "koel.test"),
            ("user presence", |it| it.flags = 0b0000_0100),
            ("user verification", |it| it.flags = 0b0000_0001),
            ("backup bits", |it| it.flags = 0b0001_0101),
            ("counter", |it| it.counter = 5),
        ],
    )
    .await;
}

#[laravel::test(app = create)]
async fn a_forged_signature_is_refused_and_a_malformed_one_fails(app: Application) {
    seed_user().await;
    seed_passkey(&es256_key()).await;
    let assertion = Assertion::default();

    issue_options("forged").await;
    let forged = assertion.credential_signed(&es256_signature(b"another message"));
    assert_credential_error(&login(&app, "forged", forged).await, REJECTED);

    issue_options("forged").await;
    let malformed = assertion.credential_signed(b"not DER");
    assert_exact(&login(&app, "forged", malformed).await, 500, SERVER_ERROR);

    assert!(stored_tokens().await.is_empty());
}

#[laravel::test(app = create)]
async fn an_rsa_passkey_logs_in_too(app: Application) {
    seed_user().await;
    let mut assertion = Assertion::default();
    for attempt in 0.. {
        assertion.extra = json!({ "attempt": attempt });
        if Sha256::digest(assertion.signed_message())[31] & 1 == 1 {
            break;
        }
    }
    let (key, signature) = rs256_key_and_signature(&assertion.signed_message());
    seed_passkey(&key).await;

    issue_options("rsa").await;
    login(&app, "rsa", assertion.credential_signed(&signature))
        .await
        .assert_status(200);

    issue_options("rsa").await;
    assertion.counter = 7;
    let forged = login(&app, "rsa", assertion.credential_signed(&signature)).await;
    assert_credential_error(&forged, REJECTED);
}

#[laravel::test(app = create)]
async fn a_user_pending_deletion_is_unauthenticated(app: Application) {
    seed_user().await;
    seed_passkey(&es256_key()).await;
    db::query!("UPDATE users SET deletion_requested_at = now()")
        .update()
        .await
        .unwrap();
    issue_options("pending").await;

    let response = login(&app, "pending", Assertion::default().credential()).await;

    assert_exact(&response, 401, r#"{"error":"Unauthenticated."}"#);
    assert!(stored_tokens().await.is_empty());
}

#[laravel::test(app = create)]
async fn the_eleventh_request_in_a_minute_is_throttled(app: Application) {
    for _ in 0..10 {
        app.post(PATH).json(json!({})).await.assert_status(422);
    }

    app.post(PATH).json(json!({})).await.assert_status(429);
}
