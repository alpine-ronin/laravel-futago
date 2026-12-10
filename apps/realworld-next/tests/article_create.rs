use app::models::{Article, User};
use hmac::{Hmac, KeyInit, Mac};
use laravel::db;
use laravel::testing::prelude::*;
use serde_json::Value;
use sha2::Sha256;

// These tests write, so they live apart from the read-only `article` tests that list the latest
// articles: each creates its own author and deletes it, which cascades to its articles and their
// `article_tag` rows, then deletes the tags it named.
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

/// A token as `App\Jwt\Generator::token()` builds it, signed with this app's `APP_KEY`.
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

fn keys(value: &Value) -> Vec<&str> {
    value
        .as_object()
        .expect("an object")
        .keys()
        .map(String::as_str)
        .collect()
}

fn unique_suffix() -> String {
    let now = laravel::now().timestamp();
    format!("{}{}", now.as_second(), now.subsec_nanosecond())
}

async fn seeded_user_id() -> i64 {
    db::query!("select id from users order by id limit 1")
        .scalar::<i64>()
        .await
        .unwrap()
        .expect("the seeded database should hold users")
}

async fn create_author() -> User {
    let username = format!("writer-{}", unique_suffix());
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

async fn delete_author_and_tags(author_id: i64, tags: &[&str]) {
    db::query!("delete from users where id = {author_id}")
        .delete()
        .await
        .unwrap();
    for &tag in tags {
        db::query!("delete from tags where name = {tag}")
            .delete()
            .await
            .unwrap();
    }
}

#[laravel::test(app = create)]
async fn create_requires_authentication_before_validation(app: Application) {
    let unauthenticated = json!({ "message": "Unauthenticated." });

    app.post("/api/articles")
        .header("Accept", "application/json")
        .json(json!({ "article": {} }))
        .await
        .assert_status(401)
        .assert_exact_json(unauthenticated.clone());

    app.post("/api/articles")
        .header("Accept", "application/json")
        .header("Authorization", "Token not-a-valid-jwt")
        .json(json!({ "article": {} }))
        .await
        .assert_status(401)
        .assert_exact_json(unauthenticated);
}

#[laravel::test(app = create)]
async fn create_stores_the_article_with_its_tags_and_answers_201(app: Application) {
    let viewer = create_author().await;
    let viewer_id = viewer.id;
    let suffix = unique_suffix();
    let title = format!("  How To Train Your Dragon {suffix}  ");
    let slug = format!("how-to-train-your-dragon-{suffix}");
    let existing: String = db::query!("select name from tags order by id limit 1")
        .scalar::<String>()
        .await
        .unwrap()
        .expect("the seeded database should hold tags");
    let new_tag = format!("dragons-{suffix}");

    let response = app
        .post("/api/articles")
        .header("Authorization", format!("Token {}", token(viewer_id)))
        .json(json!({ "article": {
            "title": title,
            "slug": "ignored-slug",
            "description": "Ever wonder how?",
            "body": "You have to believe",
            "tagList": [new_tag, existing, new_tag],
        } }))
        .await;
    let stored = Article::query()
        .filter(Article::slug.eq(slug.clone()))
        .first()
        .await
        .unwrap();
    let new_tag_rows: i64 = db::query!("select count(*) from tags where name = {new_tag}")
        .scalar::<i64>()
        .await
        .unwrap()
        .unwrap_or(0);
    delete_author_and_tags(viewer_id, &[&new_tag]).await;

    response.assert_status(201);
    let body = response.json();
    let stored = stored.expect("the article was stored");
    assert_eq!(stored.author_id, viewer_id);
    assert_eq!(new_tag_rows, 1);

    assert_eq!(keys(&body), ["article"]);
    let mut article = body["article"].clone();
    assert_eq!(
        keys(&article),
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
            "author"
        ]
    );
    // Eloquent stores fresh timestamps in whole seconds.
    let created_at = stored
        .created_at
        .expect("timestamps are set")
        .strftime("%Y-%m-%dT%H:%M:%S.%6fZ")
        .to_string();
    assert!(created_at.ends_with(".000000Z"), "{created_at}");
    // The `tags` relation has no `ORDER BY`, in PHP as here; a repeated name is linked once.
    let mut tag_list: Vec<String> = serde_json::from_value(article["tagList"].take()).unwrap();
    tag_list.sort();
    let mut expected_tags = vec![new_tag.clone(), existing.clone()];
    expected_tags.sort();
    assert_eq!(tag_list, expected_tags);
    assert_eq!(
        article,
        json!({
            "slug": slug,
            "title": format!("How To Train Your Dragon {suffix}"),
            "description": "Ever wonder how?",
            "body": "You have to believe",
            "tagList": null,
            "createdAt": created_at,
            "updatedAt": created_at,
            "favorited": false,
            "favoritesCount": 0,
            "author": {
                "username": viewer.username,
                "bio": "A bio",
                "image": null,
                "following": false,
            },
        })
    );
}

#[laravel::test(app = create)]
async fn create_without_tag_list_stores_no_tags(app: Application) {
    let viewer_id = create_author().await.id;
    let suffix = unique_suffix();

    let response = app
        .post("/api/articles")
        .header("Authorization", format!("Token {}", token(viewer_id)))
        .json(json!({ "article": {
            "title": format!("Untagged {suffix}"),
            "description": "d",
            "body": "b",
        } }))
        .await;
    delete_author_and_tags(viewer_id, &[]).await;

    response.assert_status(201);
    let body = response.json();
    assert_eq!(body["article"]["slug"], json!(format!("untagged-{suffix}")));
    assert_eq!(body["article"]["tagList"], json!([]));
}

#[laravel::test(app = create)]
async fn create_reports_missing_fields_like_new_article_request(app: Application) {
    let authorization = format!("Token {}", token(seeded_user_id().await));

    app.post("/api/articles")
        .header("Authorization", authorization.clone())
        .json(json!({ "article": "not an object" }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The title field is required. (and 3 more errors)",
            "errors": {
                "title": ["The title field is required."],
                "slug": ["The slug field is required."],
                "description": ["The description field is required."],
                "body": ["The body field is required."],
            },
        }));

    // Blank strings become `null`, which is present, so `string` runs before `required`.
    app.post("/api/articles")
        .header("Authorization", authorization.clone())
        .json(json!({ "article": { "title": "   ", "body": "" } }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The title must be a string. (and 5 more errors)",
            "errors": {
                "title": ["The title must be a string.", "The title field is required."],
                "slug": ["The slug field is required."],
                "description": ["The description field is required."],
                "body": ["The body must be a string.", "The body field is required."],
            },
        }));

    app.post("/api/articles")
        .header("Authorization", authorization)
        .json(json!({ "article": {
            "title": 123,
            "description": "x".repeat(511),
            "body": ["b"],
            "tagList": "rust",
        } }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The title must be a string. (and 4 more errors)",
            "errors": {
                "title": ["The title must be a string."],
                "slug": ["The slug field is required."],
                "description": ["The description must not be greater than 510 characters."],
                "body": ["The body must be a string."],
                "tagList": ["The tag list must be an array."],
            },
        }));
}

#[laravel::test(app = create)]
async fn create_checks_each_tag_and_the_slug_uniqueness(app: Application) {
    let authorization = format!("Token {}", token(seeded_user_id().await));
    let taken: String = db::query!("select slug from articles order by id limit 1")
        .scalar::<String>()
        .await
        .unwrap()
        .expect("the seeded database should hold articles");

    app.post("/api/articles")
        .header("Authorization", authorization)
        .json(json!({ "article": {
            "title": taken,
            "description": "d",
            "body": "b",
            "tagList": ["ok", "", 5, "t".repeat(256)],
        } }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The slug has already been taken. (and 3 more errors)",
            "errors": {
                "slug": ["The slug has already been taken."],
                "tagList.1": ["The tagList.1 field is required."],
                "tagList.2": ["The tagList.2 must be a string."],
                "tagList.3": ["The tagList.3 must not be greater than 255 characters."],
            },
        }));
}
