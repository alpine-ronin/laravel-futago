use laravel::crypt::{decrypt_string, encrypt_string};
use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const APP_KEY: &str = "base64:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
const PATH: &str = "/api/me/passkeys/registration-options";
/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";
const PASSWORD: &str = " secret ";

/// RFC 6238's test secret, whose password at `NOW` is `TOTP`.
const SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
const NOW: i64 = 1_234_567_890;
const TOTP: &str = "005924";

const SERVER_ERROR: &str = "{\n    \"message\": \"Server Error\"\n}";
const WRONG_PASSWORD: &str =
    r#"{"message":"Wrong password.","errors":{"password":["Wrong password."]}}"#;
const WRONG_CODE: &str =
    r#"{"message":"Wrong two-factor code.","errors":{"code":["Wrong two-factor code."]}}"#;
const REJECTED: &str = "Unable to verify this passkey.";

fn create() -> Application {
    create_with([])
}

fn create_demo() -> Application {
    create_with([("KOEL_DEMO", "true")])
}

fn create_with_handle_secret() -> Application {
    create_with([("PASSKEYS_USER_HANDLE_SECRET", "handle secret")])
}

fn create_with<const N: usize>(envs: [(&str, &str); N]) -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("APP_URL", "http://localhost"), ("APP_KEY", APP_KEY)])
        .with_envs(envs)
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

/// Users 1 and 2, whose password is `PASSWORD`.
async fn seed_users() {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    let password = laravel::hash::make(PASSWORD).await.unwrap();
    for (id, name, email) in [
        (1, "Flavio/Raynor é", "admin@koel.test"),
        (2, "Other", "other@koel.test"),
    ] {
        db::table("users")
            .insert(values! {
                id: id,
                name: name,
                email: email,
                password: password.clone(),
                organization_id: "01jf0000000000000000000000",
            })
            .await
            .unwrap();
    }
    app::testing::seed_sanctum_token(1).await.unwrap();
}

async fn seed_passkey(user_id: i64, credential_id: &str, credential: &Value) {
    let credential = credential.to_string();
    db::query!(
        "INSERT INTO passkeys (user_id, name, credential_id, credential, created_at, updated_at) \
         VALUES ({user_id}, 'MacBook', {credential_id}, CAST({credential} AS json), \
         '2024-05-06 07:08:09', '2024-05-06 07:08:09')"
    )
    .insert()
    .await
    .unwrap();
}

async fn set_password(password: Option<&str>, sso_provider: Option<&str>) {
    db::query!("UPDATE users SET password = {password}, sso_provider = {sso_provider}")
        .update()
        .await
        .unwrap();
}

async fn enable_two_factor(app: &Application) {
    let secret = encrypt_string(SECRET).unwrap();
    let codes = encrypt_string(r#"["AAAA BBBB","CCCC DDDD"]"#).unwrap();
    db::query!(
        "UPDATE users SET two_factor_secret = {secret}, two_factor_recovery_codes = {codes}, \
         two_factor_confirmed_at = now() WHERE id = 1"
    )
    .update()
    .await
    .unwrap();
    app.travel_to(Timestamp::from_second(NOW).unwrap());
}

async fn store(app: &Application, body: Value) -> TestResponse {
    app.post(PATH)
        .header("Host", "localhost")
        .header("Authorization", TOKEN_USER_1)
        .header("User-Agent", "Futago")
        .json(body)
        .await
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

/// RFC 2104, for keys of at most 64 bytes.
fn hmac_sha256(key: &str, message: &str) -> Vec<u8> {
    let mut block = [0; 64];
    block[..key.len()].copy_from_slice(key.as_bytes());
    let inner = Sha256::new()
        .chain_update(block.map(|byte| byte ^ 0x36))
        .chain_update(message)
        .finalize();
    Sha256::new()
        .chain_update(block.map(|byte| byte ^ 0x5c))
        .chain_update(inner)
        .finalize()
        .to_vec()
}

/// PHP's body for user 1, but for the challenge, which is random and so taken from the response.
fn options_body(response: &TestResponse, handle_secret: &str, exclude_credentials: &str) -> String {
    let options: Value = serde_json::from_str(&response.text()).unwrap();
    let challenge = options["challenge"].as_str().unwrap_or_default();
    assert_eq!(challenge.len(), 43, "{options}");
    let handle = base64_url(&hmac_sha256(handle_secret, "users|1"));
    format!(
        concat!(
            r#"{{"challenge":"{}","timeout":60000,"rp":{{"id":"localhost","name":"localhost"}},"#,
            r#""user":{{"id":"{}","name":"admin@koel.test","displayName":"Flavio\/Raynor \u00e9"}},"#,
            r#""pubKeyCredParams":[{{"type":"public-key","alg":-7}},{{"type":"public-key","alg":-257}}],"#,
            r#""authenticatorSelection":{{"requireResidentKey":true,"userVerification":"required","residentKey":"required"}},"#,
            r#""attestation":"none","excludeCredentials":[{}]}}"#,
        ),
        challenge, handle, exclude_credentials
    )
}

#[laravel::test(app = create)]
async fn a_guest_or_a_forged_token_is_unauthenticated(app: Application) {
    seed_users().await;

    for request in [
        app.post(PATH),
        app.post(PATH)
            .header("Authorization", "Bearer 1|futago-2")
            .json(json!({ "password": PASSWORD })),
    ] {
        assert_exact(&request.await, 401, r#"{"error":"Unauthenticated."}"#);
    }
}

#[laravel::test(app = create_demo)]
async fn demo_mode_refuses_everyone_but_admins(app: Application) {
    seed_users().await;

    assert_exact(
        &store(&app, json!({ "password": PASSWORD })).await,
        403,
        "{\n    \"message\": \"This action is disabled in demo mode.\"\n}",
    );

    db::table("roles")
        .insert(values! { id: 1, name: "admin", guard_name: "web" })
        .await
        .unwrap();
    db::table("model_has_roles")
        .insert(values! { role_id: 1, model_type: "App\\Models\\User", model_id: 1 })
        .await
        .unwrap();
    store(&app, json!({ "password": PASSWORD }))
        .await
        .assert_ok();
}

#[laravel::test(app = create)]
async fn the_password_gives_phps_options_which_exclude_the_users_passkeys(app: Application) {
    seed_users().await;

    let first = store(&app, json!({ "password": PASSWORD })).await;
    assert_exact(&first, 200, &options_body(&first, APP_KEY, ""));

    seed_passkey(1, "AQIDBA", &json!({})).await;
    seed_passkey(2, "BQYHCA", &json!({})).await;
    seed_passkey(1, "_-8", &json!({})).await;
    let second = store(&app, json!({ "password": PASSWORD })).await;
    let excluded = r#"{"type":"public-key","id":"AQIDBA"},{"type":"public-key","id":"_-8"}"#;
    assert_exact(&second, 200, &options_body(&second, APP_KEY, excluded));

    assert_ne!(first.text(), second.text(), "each challenge is new");
    let key = "passkey registration options.1";
    let stored = laravel::cache::pull::<Value>(key).await.unwrap().unwrap();
    assert_eq!(stored.to_string(), {
        let options: Value = serde_json::from_str(&second.text()).unwrap();
        options.to_string()
    });
}

#[laravel::test(app = create_with_handle_secret)]
async fn the_user_handle_is_signed_with_the_configured_secret(app: Application) {
    seed_users().await;

    let response = store(&app, json!({ "password": PASSWORD })).await;

    assert_exact(
        &response,
        200,
        &options_body(&response, "handle secret", ""),
    );
}

#[laravel::test(app = create)]
async fn the_options_register_a_passkey(app: Application) {
    seed_users().await;
    let options = store(&app, json!({ "password": PASSWORD })).await;
    let options: Value = serde_json::from_str(&options.text()).unwrap();

    let client_data = json!({
        "type": "webauthn.create",
        "challenge": options["challenge"],
        "origin": "http://localhost",
    });
    let mut data = authenticator_data("localhost", 0b0100_0101, 0);
    data.extend([0; 16]);
    data.extend([0, 3]);
    data.extend(b"new");
    data.extend(es256_key());
    let mut object = b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData\x59".to_vec();
    object.extend(u16::try_from(data.len()).unwrap().to_be_bytes());
    object.extend(data);
    let response = app
        .post("/api/me/passkeys")
        .header("Host", "localhost")
        .header("Authorization", TOKEN_USER_1)
        .json(json!({
            "name": "New",
            "credential": {
                "id": base64_url(b"new"),
                "rawId": base64_url(b"new"),
                "type": "public-key",
                "response": {
                    "clientDataJSON": base64_url(client_data.to_string().as_bytes()),
                    "attestationObject": base64_url(&object),
                },
            },
        }))
        .await;

    response.assert_status(201);
}

#[laravel::test(app = create)]
async fn a_wrong_missing_or_trimmed_password_is_refused(app: Application) {
    seed_users().await;

    for body in [
        json!({}),
        json!({ "password": null }),
        json!({ "password": "" }),
        json!({ "password": "0" }),
        json!({ "password": "wrong" }),
        json!({ "password": PASSWORD.trim() }),
    ] {
        assert_exact(&store(&app, body).await, 422, WRONG_PASSWORD);
    }
}

#[laravel::test(app = create)]
async fn the_password_is_read_from_a_form_and_the_query_string_too(app: Application) {
    seed_users().await;

    app.post(PATH)
        .header("Authorization", TOKEN_USER_1)
        .form([("password", PASSWORD)])
        .await
        .assert_ok();
    app.post(format!("{PATH}?password=%20secret%20"))
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_ok();
    let array = app
        .post(PATH)
        .header("Authorization", TOKEN_USER_1)
        .form([("password[]", PASSWORD)])
        .await;
    assert_exact(
        &array,
        422,
        r#"{"message":"The password must be a string.","errors":{"password":["The password must be a string."]}}"#,
    );
}

#[laravel::test(app = create)]
async fn invalid_fields_answer_phps_validation_errors(app: Application) {
    seed_users().await;

    assert_exact(
        &store(&app, json!({ "password": 1, "code": [] })).await,
        422,
        r#"{"message":"The password must be a string. (and 1 more error)","errors":{"password":["The password must be a string."],"code":["The code must be a string."]}}"#,
    );
    // The key alone, even null, asks for a passkey rather than the password.
    let required = concat!(
        r#"{"message":"The credential field is required. (and 4 more errors)","errors":{"#,
        r#""credential":["The credential field is required."],"#,
        r#""credential.id":["The credential.id field is required."],"#,
        r#""credential.rawId":["The credential.raw id field is required."],"#,
        r#""credential.type":["The credential.type field is required."],"#,
        r#""credential.response":["The credential.response field is required."]}}"#,
    );
    for credential in [json!(null), json!(""), json!([])] {
        let body = json!({ "password": PASSWORD, "credential": credential });
        assert_exact(&store(&app, body).await, 422, required);
    }
    assert_exact(
        &store(
            &app,
            json!({ "credential": { "id": 1, "rawId": ["a"], "type": 2, "response": "b" } }),
        )
        .await,
        422,
        concat!(
            r#"{"message":"The credential.id must be a string. (and 4 more errors)","errors":{"#,
            r#""credential.id":["The credential.id must be a string."],"#,
            r#""credential.rawId":["The credential.raw id must be a string."],"#,
            r#""credential.type":["The credential.type must be a string.","The selected credential.type is invalid."],"#,
            r#""credential.response":["The credential.response must be an array."]}}"#,
        ),
    );
}

#[laravel::test(app = create)]
async fn two_factor_takes_a_one_time_password_or_a_recovery_code_once(app: Application) {
    seed_users().await;
    enable_two_factor(&app).await;
    let confirm = |code: Value| store(&app, json!({ "password": PASSWORD, "code": code }));

    for code in [json!(null), json!("  "), json!("0"), json!("000000")] {
        assert_exact(&confirm(code).await, 422, WRONG_CODE);
    }
    let wrong_password = json!({ "password": "wrong", "code": "CCCC DDDD" });
    assert_exact(&store(&app, wrong_password).await, 422, WRONG_PASSWORD);

    confirm(json!(format!(" {TOTP} "))).await.assert_ok();
    confirm(json!("CC CCDD\tDD")).await.assert_ok();
    assert_exact(&confirm(json!("CCCC DDDD")).await, 422, WRONG_CODE);

    let codes = db::query!("SELECT two_factor_recovery_codes FROM users WHERE id = 1")
        .select_one_as::<String>()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(decrypt_string(&codes).unwrap(), r#"["AAAA BBBB"]"#);
    let audits = db::query!(
        "SELECT concat_ws(' ', event, auditable_type, auditable_id, user_id, url, user_agent) \
         FROM audits"
    )
    .select_as::<String>()
    .await
    .unwrap();
    assert_eq!(
        audits,
        [format!(
            "updated App\\Models\\User 1 1 http://localhost{PATH} Futago"
        )]
    );
}

#[laravel::test(app = create)]
async fn a_user_without_a_password_has_nothing_to_confirm_until_it_has_a_passkey(app: Application) {
    seed_users().await;

    for (password, sso_provider) in [
        (None, None),
        (Some(""), None),
        (Some("x"), Some("Reverse Proxy")),
    ] {
        set_password(password, sso_provider).await;
        store(&app, json!({})).await.assert_ok();
    }
    set_password(Some("x"), Some("Google")).await;
    assert_exact(&store(&app, json!({})).await, 422, WRONG_PASSWORD);

    set_password(None, None).await;
    seed_passkey(1, "AQIDBA", &json!({})).await;
    let body = json!({ "password": "anything" });
    assert_exact(&store(&app, body).await, 422, WRONG_PASSWORD);
}

const CREDENTIAL_ID: &[u8] = b"credential";
const HANDLE: &[u8] = b"handle";
/// User present, user verified, backup eligible, backed up.
const FLAGS: u8 = 0b0001_1101;

/// P-256's generator, the public key of the private key 1.
const GENERATOR_X: &str = "6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296";
const GENERATOR_Y: &str = "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5";
const P256_ORDER: &str = "ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551";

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

/// The DER signature of the private key 1 with the nonce 1: `r` is the generator's x and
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

    let integer = |number: &[u8]| {
        let start = number.iter().position(|byte| *byte != 0).unwrap();
        let sign: &[u8] = if number[start] >= 0x80 { &[0] } else { &[] };
        let number = [sign, &number[start..]].concat();
        [&[2, number.len() as u8], &number[..]].concat()
    };
    let integers = [integer(&r), integer(&s)].concat();
    [&[0x30, integers.len() as u8], &integers[..]].concat()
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

fn authenticator_data(relying_party_id: &str, flags: u8, counter: u32) -> Vec<u8> {
    let mut data = Sha256::digest(relying_party_id).to_vec();
    data.push(flags);
    data.extend(counter.to_be_bytes());
    data
}

/// What an authenticator answers with, valid by default for `issue_challenge()` and
/// `stored_credential()`.
struct Assertion {
    kind: &'static str,
    challenge: String,
    origin: &'static str,
    extra: Value,
    relying_party_id: &'static str,
    flags: u8,
    counter: u32,
    credential_id: &'static [u8],
    user_handle: Value,
}

impl Assertion {
    fn new(challenge: &str) -> Self {
        Self {
            kind: "webauthn.get",
            challenge: challenge.to_owned(),
            origin: "http://localhost",
            extra: json!({}),
            relying_party_id: "localhost",
            flags: FLAGS,
            counter: 6,
            credential_id: CREDENTIAL_ID,
            user_handle: json!(base64_url(HANDLE)),
        }
    }

    fn client_data(&self) -> String {
        let mut data = json!({
            "type": self.kind,
            "challenge": self.challenge,
            "origin": self.origin,
        });
        for (key, value) in self.extra.as_object().unwrap() {
            data[key] = value.clone();
        }
        data.to_string()
    }

    fn data(&self) -> Vec<u8> {
        authenticator_data(self.relying_party_id, self.flags, self.counter)
    }

    fn signed_message(&self) -> Vec<u8> {
        let mut message = self.data();
        message.extend(Sha256::digest(self.client_data()));
        message
    }

    fn body(&self) -> Value {
        self.body_signed(&es256_signature(&self.signed_message()))
    }

    fn body_signed(&self, signature: &[u8]) -> Value {
        json!({
            "credential": {
                "id": base64_url(self.credential_id),
                "rawId": base64_url(self.credential_id),
                "type": "public-key",
                "response": {
                    "clientDataJSON": base64_url(self.client_data().as_bytes()),
                    "authenticatorData": base64_url(&self.data()),
                    "signature": base64_url(signature),
                    "userHandle": self.user_handle,
                },
            },
        })
    }
}

fn stored_credential(public_key: &[u8]) -> Value {
    json!({
        "publicKeyCredentialId": base64_url(CREDENTIAL_ID),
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
}

async fn seed_es256_passkey() {
    seed_passkey(
        1,
        &base64_url(CREDENTIAL_ID),
        &stored_credential(&es256_key()),
    )
    .await;
}

/// The challenge of `GET /api/me/passkeys/confirmation-options`.
async fn issue_challenge(app: &Application) -> String {
    let response = app
        .get("/api/me/passkeys/confirmation-options")
        .header("Host", "localhost")
        .header("Authorization", TOKEN_USER_1)
        .await;
    let options: Value = serde_json::from_str(&response.text()).unwrap();
    options["challenge"].as_str().unwrap().to_owned()
}

async fn stored_passkey() -> String {
    db::query!(
        "SELECT concat_ws(' ', coalesce(last_used_at::text, 'never'), updated_at, credential::text) \
         FROM passkeys WHERE user_id = 1"
    )
    .select_one_as::<String>()
    .await
    .unwrap()
    .unwrap()
}

#[laravel::test(app = create)]
async fn a_passkey_confirms_once_and_is_updated(app: Application) {
    seed_users().await;
    enable_two_factor(&app).await;
    seed_es256_passkey().await;
    let body = Assertion::new(&issue_challenge(&app).await).body();

    let response = store(&app, body.clone()).await;

    let excluded = format!(
        r#"{{"type":"public-key","id":"{}"}}"#,
        base64_url(CREDENTIAL_ID)
    );
    assert_exact(&response, 200, &options_body(&response, APP_KEY, &excluded));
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

    assert_credential_error(
        &store(&app, body).await,
        "Passkey check timed out. Please try again.",
    );
}

#[laravel::test(app = create)]
async fn an_rsa_passkey_confirms_too(app: Application) {
    seed_users().await;
    seed_passkey(1, &base64_url(CREDENTIAL_ID), &json!({})).await;
    let mut assertion = Assertion::new(&issue_challenge(&app).await);
    for attempt in 0.. {
        assertion.extra = json!({ "attempt": attempt });
        if Sha256::digest(assertion.signed_message())[31] & 1 == 1 {
            break;
        }
    }
    let (key, signature) = rs256_key_and_signature(&assertion.signed_message());
    let credential = stored_credential(&key).to_string();
    db::query!("UPDATE passkeys SET credential = CAST({credential} AS json)")
        .update()
        .await
        .unwrap();

    store(&app, assertion.body_signed(&signature))
        .await
        .assert_ok();

    assertion.challenge = issue_challenge(&app).await;
    let forged = store(&app, assertion.body_signed(&signature)).await;
    assert_credential_error(&forged, REJECTED);
}

#[laravel::test(app = create)]
async fn an_assertion_that_fails_the_ceremony_is_refused(app: Application) {
    seed_users().await;
    seed_es256_passkey().await;
    let before = stored_passkey().await;

    type Change = fn(&mut Assertion);
    let cases: [(&str, Change); 10] = [
        ("type", |it| it.kind = "payment.get"),
        ("challenge", |it| it.challenge = base64_url(b"another")),
        ("origin's case", |it| it.origin = "http://LOCALHOST"),
        ("top origin", |it| {
            it.extra = json!({ "topOrigin": "http://localhost" });
        }),
        ("relying party", |it| it.relying_party_id = "koel.test"),
        ("user presence", |it| it.flags = 0b0000_0100),
        ("user verification", |it| it.flags = 0b0000_0001),
        ("backup bits", |it| it.flags = 0b0001_0101),
        ("counter", |it| it.counter = 5),
        ("user handle", |it| {
            it.user_handle = json!(base64_url(b"other"));
        }),
    ];
    for (name, change) in cases {
        let mut assertion = Assertion::new(&issue_challenge(&app).await);
        change(&mut assertion);
        let response = store(&app, assertion.body()).await;
        assert_eq!(response.status(), 422, "{name}");
        assert_credential_error(&response, REJECTED);
    }

    let assertion = Assertion::new(&issue_challenge(&app).await);
    let signature = es256_signature(b"another message");
    let forged = store(&app, assertion.body_signed(&signature)).await;
    assert_credential_error(&forged, REJECTED);

    let assertion = Assertion::new(&issue_challenge(&app).await);
    let malformed = store(&app, assertion.body_signed(b"not DER")).await;
    assert_exact(&malformed, 500, SERVER_ERROR);

    assert_eq!(stored_passkey().await, before);
}

#[laravel::test(app = create)]
async fn a_passkey_from_another_address_user_or_ceremony_is_refused(app: Application) {
    seed_users().await;
    seed_es256_passkey().await;
    seed_passkey(2, &base64_url(b"other"), &stored_credential(&es256_key())).await;

    let mut assertion = Assertion::new(&issue_challenge(&app).await);
    assertion.origin = "https://koel.test";
    assert_credential_error(
        &store(&app, assertion.body()).await,
        "Passkeys can't be used from this address.",
    );

    for credential_id in [&b"other"[..], b"unknown"] {
        let mut assertion = Assertion::new(&issue_challenge(&app).await);
        assertion.credential_id = credential_id;
        assert_credential_error(
            &store(&app, assertion.body()).await,
            "Passkey not recognized. It may have been removed from your account.",
        );
    }

    let assertion = Assertion::new(&issue_challenge(&app).await);
    let object = [
        b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData\x58\x25",
        &assertion.data()[..],
    ]
    .concat();
    let mut body = assertion.body();
    body["credential"]["response"]["attestationObject"] = json!(base64_url(&object));
    assert_credential_error(
        &store(&app, body).await,
        "Unable to verify passkey. Please try again.",
    );
}

#[laravel::test(app = create)]
async fn an_unreadable_credential_does_not_spend_the_challenge(app: Application) {
    seed_users().await;
    seed_es256_passkey().await;
    let valid = Assertion::new(&issue_challenge(&app).await).body();

    for (pointer, value) in [
        ("/credential/rawId", json!(base64_url(b"other"))),
        ("/credential/response/clientDataJSON", json!("e30")),
        ("/credential/response/authenticatorData", json!("AAAA")),
        ("/credential/response/signature", json!(null)),
        ("/credential/response/userHandle", json!(1)),
    ] {
        let mut body = valid.clone();
        *body.pointer_mut(pointer).unwrap() = value;
        assert_credential_error(&store(&app, body).await, "Invalid passkey credential.");
    }

    store(&app, valid).await.assert_ok();
}
