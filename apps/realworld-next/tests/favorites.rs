use app::models::{Article, User};
use hmac::{Hmac, KeyInit, Mac};
use laravel::db;
use laravel::testing::prelude::*;
use serde_json::json;
use sha2::Sha256;

// No migrations: DATABASE_URL already holds the PHP app's schema and seed.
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

// These tests write: each creates its own users and an article dated long before the seed, then
// deletes the users, which cascades to the article, its favorites and the follows.
fn unique_suffix() -> String {
    let now = laravel::now().timestamp();
    format!("{}{}", now.as_second(), now.subsec_nanosecond())
}

async fn create_user(prefix: &str) -> User {
    let username = format!("{prefix}-{}", unique_suffix());
    let email = format!("{username}@example.com");
    let password = laravel::hash::make("secret-password").await.unwrap();
    laravel::model::create!(User {
        username,
        email,
        password,
        bio: Some("A bio".to_owned()),
    })
    .await
    .unwrap()
}

const OLD_DATE: &str = "2000-01-01T00:00:00.000000Z";

async fn create_article(author: &User) -> Article {
    let timestamp: laravel::time::Timestamp = OLD_DATE.parse().unwrap();
    let slug = format!("favorite-{}", unique_suffix());
    laravel::model::create!(Article {
        author_id: author.id,
        slug,
        title: "Favorite me".to_owned(),
        description: "A description".to_owned(),
        body: "A body".to_owned(),
        created_at: timestamp,
        updated_at: timestamp,
    })
    .await
    .unwrap()
}

async fn delete_user(user_id: i64) {
    db::query!("delete from users where id = {user_id}")
        .delete()
        .await
        .unwrap();
}

async fn favorites(article_id: i64, user_id: i64) -> i64 {
    db::query!(
        "select count(*) from article_favorite \
         where article_id = {article_id} and user_id = {user_id}"
    )
    .scalar::<i64>()
    .await
    .unwrap()
    .unwrap_or(0)
}

#[laravel::test(app = create)]
async fn favoriting_stores_it_once_and_answers_the_article(app: Application) {
    let author = create_user("futago.fav-author").await;
    let viewer = create_user("futago.fav-viewer").await;
    let fan = create_user("futago.fav-fan").await;
    let article = create_article(&author).await;
    let (article_id, fan_id, viewer_id, author_id) = (article.id, fan.id, viewer.id, author.id);
    db::query!(
        "insert into article_favorite (article_id, user_id) values ({article_id}, {fan_id})"
    )
    .insert()
    .await
    .unwrap();
    db::query!(
        "insert into author_follower (author_id, follower_id) values ({viewer_id}, {author_id})"
    )
    .insert()
    .await
    .unwrap();

    // Favoriting twice answers the same: `syncWithoutDetaching()` keeps the existing row.
    for _ in 0..2 {
        let response = app
            .post(format!("/api/articles/{}/favorite", article.slug))
            .header("Accept", "application/json")
            .header("Authorization", format!("Token {}", token(viewer.id)))
            .await;
        response.assert_ok();

        let body = response.json();
        assert_eq!(body.as_object().unwrap().len(), 1);
        let resource = body["article"].as_object().expect("an article resource");
        assert_eq!(
            resource.keys().collect::<Vec<_>>(),
            [
                "slug",
                "title",
                "description",
                "body",
                "tagList",
                "createdAt",
                "updatedAt",
                "favorited",
                "favoritesCount",
                "author",
            ]
        );
        assert_eq!(
            body["article"],
            json!({
                "slug": article.slug,
                "title": "Favorite me",
                "description": "A description",
                "body": "A body",
                "tagList": [],
                "createdAt": OLD_DATE,
                "updatedAt": OLD_DATE,
                "favorited": true,
                "favoritesCount": 2,
                "author": {
                    "username": author.username,
                    "bio": "A bio",
                    "image": null,
                    "following": true,
                },
            })
        );
        assert_eq!(favorites(article.id, viewer.id).await, 1);
    }
    assert_eq!(favorites(article.id, fan.id).await, 1);

    // The stored favorite is the one `GET /api/articles/{slug}` reads.
    let shown = app
        .get(format!("/api/articles/{}", article.slug))
        .header("Authorization", format!("Token {}", token(viewer.id)))
        .await;
    shown.assert_ok();
    assert_eq!(shown.json()["article"]["favorited"], json!(true));

    delete_user(viewer.id).await;
    delete_user(fan.id).await;
    delete_user(author.id).await;
}

#[laravel::test(app = create)]
async fn favoriting_requires_authentication(app: Application) {
    let unauthenticated = json!({ "message": "Unauthenticated." });

    // `auth:api` runs before the slug lookup, so an unknown slug is still a 401.
    app.post("/api/articles/futago-missing-article/favorite")
        .header("Accept", "application/json")
        .await
        .assert_status(401)
        .assert_exact_json(unauthenticated.clone());

    app.post("/api/articles/futago-missing-article/favorite")
        .header("Accept", "application/json")
        .header("Authorization", "Token not-a-valid-jwt")
        .await
        .assert_status(401)
        .assert_exact_json(unauthenticated);
}

#[laravel::test(app = create)]
async fn favoriting_a_missing_article_returns_not_found(app: Application) {
    let viewer = create_user("futago.fav-missing").await;

    app.post("/api/articles/futago-missing-article/favorite")
        .header("Accept", "application/json")
        .header("Authorization", format!("Token {}", token(viewer.id)))
        .await
        .assert_status(404)
        .assert_exact_json(json!({ "message": "Resource not found." }));

    delete_user(viewer.id).await;
}

#[laravel::test(app = create)]
async fn unfavoriting_removes_only_the_viewers_favorite_and_answers_the_article(app: Application) {
    let author = create_user("futago.unfav-author").await;
    let viewer = create_user("futago.unfav-viewer").await;
    let fan = create_user("futago.unfav-fan").await;
    let article = create_article(&author).await;
    let (article_id, fan_id, viewer_id) = (article.id, fan.id, viewer.id);
    db::query!(
        "insert into article_favorite (article_id, user_id) \
         values ({article_id}, {fan_id}), ({article_id}, {viewer_id})"
    )
    .insert()
    .await
    .unwrap();

    // Unfavoriting twice answers the same: `detach()` of a missing row is a no-op.
    for _ in 0..2 {
        let response = app
            .delete(format!("/api/articles/{}/favorite", article.slug))
            .header("Accept", "application/json")
            .header("Authorization", format!("Token {}", token(viewer.id)))
            .await;
        response.assert_ok();

        let body = response.json();
        assert_eq!(body.as_object().unwrap().len(), 1);
        let resource = body["article"].as_object().expect("an article resource");
        assert_eq!(
            resource.keys().collect::<Vec<_>>(),
            [
                "slug",
                "title",
                "description",
                "body",
                "tagList",
                "createdAt",
                "updatedAt",
                "favorited",
                "favoritesCount",
                "author",
            ]
        );
        assert_eq!(
            body["article"],
            json!({
                "slug": article.slug,
                "title": "Favorite me",
                "description": "A description",
                "body": "A body",
                "tagList": [],
                "createdAt": OLD_DATE,
                "updatedAt": OLD_DATE,
                "favorited": false,
                "favoritesCount": 1,
                "author": {
                    "username": author.username,
                    "bio": "A bio",
                    "image": null,
                    "following": false,
                },
            })
        );
        assert_eq!(favorites(article.id, viewer.id).await, 0);
    }
    assert_eq!(favorites(article.id, fan.id).await, 1);

    delete_user(viewer.id).await;
    delete_user(fan.id).await;
    delete_user(author.id).await;
}

#[laravel::test(app = create)]
async fn unfavoriting_requires_authentication(app: Application) {
    let unauthenticated = json!({ "message": "Unauthenticated." });

    // `auth:api` runs before the slug lookup, so an unknown slug is still a 401.
    app.delete("/api/articles/futago-missing-article/favorite")
        .header("Accept", "application/json")
        .await
        .assert_status(401)
        .assert_exact_json(unauthenticated.clone());

    app.delete("/api/articles/futago-missing-article/favorite")
        .header("Accept", "application/json")
        .header("Authorization", "Token not-a-valid-jwt")
        .await
        .assert_status(401)
        .assert_exact_json(unauthenticated);
}

#[laravel::test(app = create)]
async fn unfavoriting_a_missing_article_returns_not_found(app: Application) {
    let viewer = create_user("futago.unfav-missing").await;

    app.delete("/api/articles/futago-missing-article/favorite")
        .header("Accept", "application/json")
        .header("Authorization", format!("Token {}", token(viewer.id)))
        .await
        .assert_status(404)
        .assert_exact_json(json!({ "message": "Resource not found." }));

    delete_user(viewer.id).await;
}
