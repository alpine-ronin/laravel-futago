use app::http::guards::JwtGuard;
use app::models::User;
use hmac::{Hmac, KeyInit, Mac};
use laravel::auth::{Authenticate, Authenticated};
use laravel::testing::prelude::*;
use sha2::Sha256;

// No migrations: DATABASE_URL already holds the PHP app's schema and seed, so these tests only read.
fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_routing(|routing, _| {
            routing.api(|route| {
                route
                    .get("/guard-probe", probe)
                    .middleware(Authenticate::via::<JwtGuard>());
            });
        })
        .create()
}

async fn probe(Authenticated(user): Authenticated<User>) -> String {
    user.username
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    let mut encoded = String::new();
    for chunk in bytes.chunks(3) {
        let triple = chunk
            .iter()
            .enumerate()
            .fold(0_u32, |triple, (index, byte)| {
                triple | (u32::from(*byte) << (16 - 8 * index))
            });
        for index in 0..4 {
            match index <= chunk.len() {
                true => encoded.push(char::from(
                    ALPHABET[(triple >> (18 - 6 * index)) as usize & 63],
                )),
                false => encoded.push('='),
            }
        }
    }

    encoded
}

/// A token as `App\Jwt\Generator::token()` builds it, signed with this app's `APP_KEY`.
fn token(subject: i64, expires_at: i64) -> String {
    let key = laravel::config().app.key.clone().expect("APP_KEY is set");
    let header = base64(br#"{"alg":"HS256","typ":"JWT"}"#);
    let claims =
        base64(format!(r#"{{"sub":{subject},"iat":{expires_at},"exp":{expires_at}}}"#).as_bytes());
    let data = format!("{header}.{claims}");

    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).unwrap();
    mac.update(data.as_bytes());

    format!(
        "{data}.{}",
        base64(hex::encode(mac.finalize().into_bytes()).as_bytes())
    )
}

async fn first_user() -> User {
    User::all()
        .await
        .unwrap()
        .into_iter()
        .next()
        .expect("the seeded database should hold users")
}

fn in_an_hour() -> i64 {
    laravel::now().timestamp().as_second() + 3600
}

#[laravel::test(app = create)]
async fn a_token_from_the_authorization_header_authenticates_its_subject(app: Application) {
    let user = first_user().await;

    app.get("/api/guard-probe")
        .header(
            "Authorization",
            format!("Token {}", token(user.id, in_an_hour())),
        )
        .await
        .assert_ok()
        .assert_see(&user.username);
}

#[laravel::test(app = create)]
async fn a_token_from_the_query_string_authenticates_its_subject(app: Application) {
    let user = first_user().await;

    app.get(format!(
        "/api/guard-probe?token={}",
        token(user.id, in_an_hour()).replace('+', "%2B")
    ))
    .await
    .assert_ok()
    .assert_see(&user.username);
}

#[laravel::test(app = create)]
async fn missing_expired_or_bearer_tokens_are_refused(app: Application) {
    let user = first_user().await;
    let expired = token(user.id, laravel::now().timestamp().as_second() - 1);

    app.get("/api/guard-probe").await.assert_status(401);
    app.get("/api/guard-probe")
        .header("Authorization", format!("Token {expired}"))
        .await
        .assert_status(401);
    app.get("/api/guard-probe")
        .header(
            "Authorization",
            format!("Bearer {}", token(user.id, in_an_hour())),
        )
        .await
        .assert_status(401);
    app.get("/api/guard-probe")
        .header(
            "Authorization",
            format!("Token {}", token(i64::MAX, in_an_hour())),
        )
        .await
        .assert_status(401);
}
