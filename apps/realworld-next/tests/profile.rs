use app::models::User;
use hmac::{Hmac, KeyInit, Mac};
use laravel::db;
use laravel::testing::prelude::*;
use serde_json::json;
use sha2::Sha256;

// No migrations: DATABASE_URL already holds the PHP app's schema and seed, so these tests only read.
fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .create()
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

fn token(subject: i64) -> String {
    let key = laravel::config().app.key.clone().expect("APP_KEY is set");
    let expires_at = laravel::now().timestamp().as_second() + 3600;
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

#[derive(db::FromRow)]
struct FollowingProfile {
    author_id: i64,
    username: String,
}

async fn first_following_profile() -> FollowingProfile {
    db::query!(
        "select author_follower.author_id, users.username from author_follower \
         inner join users on users.id = author_follower.follower_id limit 1"
    )
    .select_as::<FollowingProfile>()
    .await
    .unwrap()
    .into_iter()
    .next()
    .expect("the seeded database should hold a follow relationship")
}

#[derive(db::FromRow)]
struct Username {
    username: String,
}

async fn first_unfollowed_profile(viewer_id: i64) -> String {
    db::query!(
        "select users.username from users where users.id <> {viewer_id} \
         and not exists (select 1 from author_follower \
         where author_id = {viewer_id} and follower_id = users.id) \
         order by users.id limit 1"
    )
    .select_as::<Username>()
    .await
    .unwrap()
    .into_iter()
    .next()
    .expect("the seeded database should hold a user not followed by the viewer")
    .username
}

#[laravel::test(app = create)]
async fn guests_get_profile_fields_without_following(app: Application) {
    let profile = first_user().await;

    let response = app.get(format!("/api/profiles/{}", profile.username)).await;
    response.assert_ok();

    let body = response.json();
    assert_eq!(
        body["profile"],
        json!({
            "username": profile.username,
            "bio": profile.bio,
            "image": profile.image,
        })
    );
    assert!(body["profile"].get("following").is_none());
}

#[laravel::test(app = create)]
async fn authenticated_viewers_see_following_status(app: Application) {
    let profile = first_following_profile().await;

    let followed = app
        .get(format!("/api/profiles/{}", profile.username))
        .header(
            "Authorization",
            format!("Token {}", token(profile.author_id)),
        )
        .await;
    followed.assert_ok();
    assert_eq!(followed.json()["profile"]["following"], json!(true));

    let username = first_unfollowed_profile(profile.author_id).await;
    let unfollowed = app
        .get(format!("/api/profiles/{username}"))
        .header(
            "Authorization",
            format!("Token {}", token(profile.author_id)),
        )
        .await;
    unfollowed.assert_ok();
    assert_eq!(unfollowed.json()["profile"]["following"], json!(false));
}

#[laravel::test(app = create)]
async fn missing_profiles_return_not_found(app: Application) {
    app.get("/api/profiles/futago-missing-profile")
        .await
        .assert_status(404);
}
