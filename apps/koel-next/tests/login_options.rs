use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const PATH: &str = "/api/me/passkey-login-options";
const PHP_ANSWER: &str =
    include_str!("php/get-api-me-passkey-login-options/req-762b79268aa5a2cc.json.body");

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("APP_URL", "http://127.0.0.1:8001")
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

/// User 1, with a passkey the public options must not reveal.
async fn seed_user() {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    db::table("users")
        .insert(values! {
            id: 1,
            name: "Flavio Raynor",
            email: "admin@koel.test",
            organization_id: "01jf0000000000000000000000",
        })
        .await
        .unwrap();
    db::query!(
        "INSERT INTO passkeys (user_id, name, credential_id, credential, created_at, updated_at) \
         VALUES (1, 'MacBook', 'AQIDBA', CAST('{{}}' AS json), \
         '2024-05-06 07:08:09', '2024-05-06 07:08:09')"
    )
    .insert()
    .await
    .unwrap();
    app::testing::seed_sanctum_token(1).await.unwrap();
}

async fn options(app: &Application, authorization: Option<&str>) -> TestResponse {
    let mut request = app.get(PATH).header("Host", "127.0.0.1:8001");
    if let Some(authorization) = authorization {
        request = request.header("Authorization", authorization);
    }
    request.await
}

/// The random challenge and login token of an answer.
fn random_parts(body: &str) -> [String; 2] {
    let body: Value = serde_json::from_str(body).unwrap();
    [&body["options"]["challenge"], &body["login_token"]]
        .map(|value| value.as_str().unwrap().to_owned())
}

/// Checks the shape of the two random values, then puts PHP's own in their place so the rest of
/// the body compares byte for byte.
fn assert_phps_answer(response: &TestResponse) {
    response
        .assert_ok()
        .assert_header("content-type", "application/json");

    let body = response.text();
    let [challenge, login_token] = random_parts(&body);
    assert_eq!(challenge.len(), 43, "32 bytes in unpadded base64url");
    assert!(
        challenge
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'),
        "{challenge}"
    );
    assert_eq!(login_token.len(), 32);
    assert!(
        login_token.bytes().all(|byte| byte.is_ascii_alphanumeric()),
        "{login_token}"
    );

    let [php_challenge, php_login_token] = random_parts(PHP_ANSWER);
    let body =
        body.replacen(&challenge, &php_challenge, 1)
            .replacen(&login_token, &php_login_token, 1);
    futago_laravel::php_page::assert_same(&body, PHP_ANSWER);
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

/// Logs in with a readable assertion of a passkey nobody has.
async fn log_in_with_unknown_passkey(
    app: &Application,
    challenge: &str,
    login_token: &str,
) -> TestResponse {
    let client_data = json!({
        "type": "webauthn.get",
        "challenge": challenge,
        "origin": "http://127.0.0.1:8001",
    })
    .to_string();
    let id = base64_url(b"unknown");
    app.post("/api/me/passkey-login")
        .header("Host", "127.0.0.1:8001")
        .json(json!({
            "login_token": login_token,
            "credential": {
                "id": id,
                "rawId": id,
                "type": "public-key",
                "response": {
                    "clientDataJSON": base64_url(client_data.as_bytes()),
                    "authenticatorData": base64_url(&[0; 37]),
                    "signature": base64_url(b"signature"),
                },
            },
        }))
        .await
}

#[laravel::test(app = create)]
async fn show_answers_a_signed_in_user_with_phps_options(app: Application) {
    seed_user().await;

    assert_phps_answer(&options(&app, Some("Bearer 1|futago-1")).await);
}

#[laravel::test(app = create)]
async fn show_answers_a_guest_or_a_forged_token_alike(app: Application) {
    seed_user().await;

    assert_phps_answer(&options(&app, None).await);
    assert_phps_answer(&options(&app, Some("Bearer 1|futago-2")).await);
}

#[laravel::test(app = create)]
async fn show_gives_a_fresh_challenge_and_login_token_each_time(app: Application) {
    let first = random_parts(&options(&app, None).await.text());
    let second = random_parts(&options(&app, None).await.text());

    assert_ne!(first[0], second[0]);
    assert_ne!(first[1], second[1]);
}

#[laravel::test(app = create)]
async fn the_login_token_is_good_for_one_login_attempt(app: Application) {
    let [challenge, login_token] = random_parts(&options(&app, None).await.text());

    let response = log_in_with_unknown_passkey(&app, &challenge, &login_token).await;
    response.assert_status(422);
    assert!(
        response.text().contains("Passkey not recognized."),
        "{}",
        response.text()
    );

    log_in_with_unknown_passkey(&app, &challenge, &login_token)
        .await
        .assert_status(401);
}

#[laravel::test(app = create)]
async fn the_login_token_expires_after_five_minutes(app: Application) {
    let [fresh_challenge, fresh_token] = random_parts(&options(&app, None).await.text());
    let [stale_challenge, stale_token] = random_parts(&options(&app, None).await.text());

    app.travel(299.seconds());
    log_in_with_unknown_passkey(&app, &fresh_challenge, &fresh_token)
        .await
        .assert_status(422);

    app.travel(2.seconds());
    log_in_with_unknown_passkey(&app, &stale_challenge, &stale_token)
        .await
        .assert_status(401);
}

#[laravel::test(app = create)]
async fn the_eleventh_request_in_a_minute_is_throttled(app: Application) {
    for _ in 0..10 {
        options(&app, None).await.assert_ok();
    }

    options(&app, None).await.assert_status(429);
}
