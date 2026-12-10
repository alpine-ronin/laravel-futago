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

// These tests write: each creates its own users, article and comments, then deletes the users,
// which cascades to the article, its comments and the follows.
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
const NEWER_DATE: &str = "2000-01-02T03:04:05.000000Z";

async fn create_article(author: &User) -> Article {
    let timestamp: laravel::time::Timestamp = OLD_DATE.parse().unwrap();
    let slug = format!("comments-{}", unique_suffix());
    laravel::model::create!(Article {
        author_id: author.id,
        slug,
        title: "Comment me".to_owned(),
        description: "A description".to_owned(),
        body: "A body".to_owned(),
        created_at: timestamp,
        updated_at: timestamp,
    })
    .await
    .unwrap()
}

async fn create_comment(article: &Article, author: &User, body: &str) -> i64 {
    let (article_id, author_id) = (article.id, author.id);
    db::query!(
        "insert into comments (article_id, author_id, body, created_at, updated_at) \
         values ({article_id}, {author_id}, {body}, '2000-01-01 00:00:00', '2000-01-02 03:04:05') \
         returning id"
    )
    .scalar::<i64>()
    .await
    .unwrap()
    .expect("a comment id")
}

async fn follow(viewer: &User, author: &User) {
    let (viewer_id, author_id) = (viewer.id, author.id);
    db::query!(
        "insert into author_follower (author_id, follower_id) values ({viewer_id}, {author_id})"
    )
    .insert()
    .await
    .unwrap();
}

async fn delete_user(user_id: i64) {
    db::query!("delete from users where id = {user_id}")
        .delete()
        .await
        .unwrap();
}

#[laravel::test(app = create)]
async fn listing_comments_without_auth_omits_following(app: Application) {
    let author = create_user("futago.cmt-author").await;
    let commenter = create_user("futago.cmt-commenter").await;
    let article = create_article(&author).await;
    let first = create_comment(&article, &commenter, "First comment").await;
    let second = create_comment(&article, &author, "Second comment").await;

    let response = app
        .get(format!("/api/articles/{}/comments", article.slug))
        .header("Accept", "application/json")
        .await;
    response.assert_ok();

    let body = response.json();
    assert_eq!(body.as_object().unwrap().len(), 1);
    let comments = body["comments"].as_array().expect("a comments array");
    assert_eq!(comments.len(), 2);
    assert_eq!(
        comments[0].as_object().unwrap().keys().collect::<Vec<_>>(),
        ["id", "createdAt", "updatedAt", "body", "author"]
    );
    assert_eq!(
        comments[0]["author"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        ["username", "bio", "image"]
    );

    let mut comments = comments.clone();
    comments.sort_by_key(|comment| comment["id"].as_i64());
    assert_eq!(
        comments,
        [
            json!({
                "id": first,
                "createdAt": OLD_DATE,
                "updatedAt": NEWER_DATE,
                "body": "First comment",
                "author": { "username": commenter.username, "bio": "A bio", "image": null },
            }),
            json!({
                "id": second,
                "createdAt": OLD_DATE,
                "updatedAt": NEWER_DATE,
                "body": "Second comment",
                "author": { "username": author.username, "bio": "A bio", "image": null },
            }),
        ]
    );

    // An invalid token on this public route is a guest, not a 401.
    let guest = app
        .get(format!("/api/articles/{}/comments", article.slug))
        .header("Accept", "application/json")
        .header("Authorization", "Token not-a-valid-jwt")
        .await;
    guest.assert_ok();
    assert!(
        guest.json()["comments"][0]["author"]
            .get("following")
            .is_none()
    );

    delete_user(commenter.id).await;
    delete_user(author.id).await;
}

#[laravel::test(app = create)]
async fn listing_comments_shows_whether_the_viewer_follows_each_author(app: Application) {
    let followed = create_user("futago.cmt-followed").await;
    let unfollowed = create_user("futago.cmt-unfollowed").await;
    let viewer = create_user("futago.cmt-viewer").await;
    let article = create_article(&followed).await;
    let followed_comment = create_comment(&article, &followed, "Followed").await;
    let unfollowed_comment = create_comment(&article, &unfollowed, "Unfollowed").await;
    follow(&viewer, &followed).await;

    let response = app
        .get(format!("/api/articles/{}/comments", article.slug))
        .header("Accept", "application/json")
        .header("Authorization", format!("Token {}", token(viewer.id)))
        .await;
    response.assert_ok();

    let body = response.json();
    let comments = body["comments"].as_array().expect("a comments array");
    assert_eq!(comments.len(), 2);
    let following_of = |id: i64| {
        comments
            .iter()
            .find(|comment| comment["id"] == json!(id))
            .map(|comment| comment["author"]["following"].clone())
    };
    assert_eq!(following_of(followed_comment), Some(json!(true)));
    assert_eq!(following_of(unfollowed_comment), Some(json!(false)));

    delete_user(viewer.id).await;
    delete_user(unfollowed.id).await;
    delete_user(followed.id).await;
}

#[laravel::test(app = create)]
async fn listing_an_article_without_comments_returns_an_empty_list(app: Application) {
    let author = create_user("futago.cmt-empty").await;
    let article = create_article(&author).await;

    app.get(format!("/api/articles/{}/comments", article.slug))
        .header("Accept", "application/json")
        .await
        .assert_ok()
        .assert_exact_json(json!({ "comments": [] }));

    app.get(format!("/api/articles/{}/comments", article.slug))
        .header("Accept", "application/json")
        .header("Authorization", format!("Token {}", token(author.id)))
        .await
        .assert_ok()
        .assert_exact_json(json!({ "comments": [] }));

    delete_user(author.id).await;
}

#[laravel::test(app = create)]
async fn creating_a_comment_stores_it_and_answers_the_comment_resource(app: Application) {
    let author = create_user("futago.cmt-new-author").await;
    let commenter = create_user("futago.cmt-new-commenter").await;
    let article = create_article(&author).await;

    let response = app
        .post(format!("/api/articles/{}/comments", article.slug))
        .header("Accept", "application/json")
        .header("Authorization", format!("Token {}", token(commenter.id)))
        .json(json!({ "comment": { "body": "  A new comment  " } }))
        .await;
    response.assert_status(201);

    let body = response.json();
    assert_eq!(
        body.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["comment"]
    );
    let comment = &body["comment"];
    assert_eq!(
        comment.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["id", "createdAt", "updatedAt", "body", "author"]
    );
    assert_eq!(
        comment["author"],
        json!({
            "username": commenter.username,
            "bio": "A bio",
            "image": null,
            "following": false,
        })
    );
    assert_eq!(comment["body"], json!("A new comment"));
    // Eloquent stores whole seconds, so the microseconds are zero.
    let created_at = comment["createdAt"].as_str().expect("a createdAt date");
    assert!(created_at.ends_with(".000000Z"), "{created_at}");
    assert_eq!(comment["updatedAt"], comment["createdAt"]);

    let id = comment["id"].as_i64().expect("a comment id");
    let (article_id, author_id) = (article.id, commenter.id);
    let stored = db::query!(
        "select count(*) from comments where id = {id} and article_id = {article_id} \
         and author_id = {author_id} and body = 'A new comment'"
    )
    .scalar::<i64>()
    .await
    .unwrap();
    assert_eq!(stored, Some(1));

    delete_user(commenter.id).await;
    delete_user(author.id).await;
}

#[laravel::test(app = create)]
async fn creating_a_comment_requires_authentication_before_validation(app: Application) {
    let unauthenticated = json!({ "message": "Unauthenticated." });

    app.post("/api/articles/futago-missing-article/comments")
        .header("Accept", "application/json")
        .json(json!({ "comment": {} }))
        .await
        .assert_status(401)
        .assert_exact_json(unauthenticated.clone());

    app.post("/api/articles/futago-missing-article/comments")
        .header("Accept", "application/json")
        .header("Authorization", "Token not-a-valid-jwt")
        .json(json!({ "comment": {} }))
        .await
        .assert_status(401)
        .assert_exact_json(unauthenticated);
}

#[laravel::test(app = create)]
async fn creating_a_comment_validates_the_body_before_finding_the_article(app: Application) {
    let viewer = create_user("futago.cmt-invalid").await;
    let required = json!({
        "message": "The body field is required.",
        "errors": { "body": ["The body field is required."] },
    });

    for payload in [
        json!({}),
        json!({ "comment": "A string" }),
        json!({ "comment": { "body": "   " } }),
        json!({ "comment": { "body": null } }),
    ] {
        app.post("/api/articles/futago-missing-article/comments")
            .header("Accept", "application/json")
            .header("Authorization", format!("Token {}", token(viewer.id)))
            .json(payload)
            .await
            .assert_status(422)
            .assert_exact_json(required.clone());
    }

    for payload in [
        json!({ "comment": { "body": 12 } }),
        json!({ "comment": { "body": ["A list"] } }),
    ] {
        app.post("/api/articles/futago-missing-article/comments")
            .header("Accept", "application/json")
            .header("Authorization", format!("Token {}", token(viewer.id)))
            .json(payload)
            .await
            .assert_status(422)
            .assert_exact_json(json!({
                "message": "The body must be a string.",
                "errors": { "body": ["The body must be a string."] },
            }));
    }

    app.post("/api/articles/futago-missing-article/comments")
        .header("Accept", "application/json")
        .header("Authorization", format!("Token {}", token(viewer.id)))
        .json(json!({ "comment": { "body": "Valid" } }))
        .await
        .assert_status(404)
        .assert_exact_json(json!({ "message": "Resource not found." }));

    delete_user(viewer.id).await;
}

async fn comment_exists(id: i64) -> bool {
    db::query!("select exists(select 1 from comments where id = {id})")
        .scalar::<bool>()
        .await
        .unwrap()
        .unwrap_or(false)
}

#[laravel::test(app = create)]
async fn deleting_a_comment_removes_it_for_its_author(app: Application) {
    let author = create_user("futago.cmt-del-author").await;
    let commenter = create_user("futago.cmt-del-commenter").await;
    let article = create_article(&author).await;
    let first = create_comment(&article, &commenter, "First").await;
    let second = create_comment(&article, &commenter, "Second").await;

    app.delete(format!("/api/articles/{}/comments/{first}", article.slug))
        .header("Accept", "application/json")
        .header("Authorization", format!("Token {}", token(commenter.id)))
        .await
        .assert_ok()
        .assert_exact_json(json!({ "message": "Comment deleted." }));
    assert!(!comment_exists(first).await);
    assert!(comment_exists(second).await);

    // `(int) $id` keeps the leading number of the parameter.
    app.delete(format!(
        "/api/articles/{}/comments/{second}abc",
        article.slug
    ))
    .header("Accept", "application/json")
    .header("Authorization", format!("Token {}", token(commenter.id)))
    .await
    .assert_ok()
    .assert_exact_json(json!({ "message": "Comment deleted." }));
    assert!(!comment_exists(second).await);

    delete_user(commenter.id).await;
    delete_user(author.id).await;
}

#[laravel::test(app = create)]
async fn deleting_another_users_comment_is_forbidden(app: Application) {
    let author = create_user("futago.cmt-del-owner").await;
    let commenter = create_user("futago.cmt-del-other").await;
    let article = create_article(&author).await;
    let comment = create_comment(&article, &commenter, "Not yours").await;

    // Even the article's author may not delete someone else's comment.
    app.delete(format!("/api/articles/{}/comments/{comment}", article.slug))
        .header("Accept", "application/json")
        .header("Authorization", format!("Token {}", token(author.id)))
        .await
        .assert_status(403)
        .assert_exact_json(json!({ "message": "This action is unauthorized." }));
    assert!(comment_exists(comment).await);

    delete_user(commenter.id).await;
    delete_user(author.id).await;
}

#[laravel::test(app = create)]
async fn deleting_a_comment_finds_it_only_on_its_article(app: Application) {
    let author = create_user("futago.cmt-del-missing").await;
    let article = create_article(&author).await;
    let other_article = create_article(&author).await;
    let comment = create_comment(&other_article, &author, "Elsewhere").await;
    let not_found = json!({ "message": "Resource not found." });

    for path in [
        format!("/api/articles/futago-missing-article/comments/{comment}"),
        format!("/api/articles/{}/comments/{comment}", article.slug),
        format!("/api/articles/{}/comments/not-a-number", other_article.slug),
        format!("/api/articles/{}/comments/0", other_article.slug),
    ] {
        app.delete(path)
            .header("Accept", "application/json")
            .header("Authorization", format!("Token {}", token(author.id)))
            .await
            .assert_status(404)
            .assert_exact_json(not_found.clone());
    }
    assert!(comment_exists(comment).await);

    delete_user(author.id).await;
}

#[laravel::test(app = create)]
async fn deleting_a_comment_requires_authentication_first(app: Application) {
    let unauthenticated = json!({ "message": "Unauthenticated." });

    app.delete("/api/articles/futago-missing-article/comments/1")
        .header("Accept", "application/json")
        .await
        .assert_status(401)
        .assert_exact_json(unauthenticated.clone());

    app.delete("/api/articles/futago-missing-article/comments/1")
        .header("Accept", "application/json")
        .header("Authorization", "Token not-a-valid-jwt")
        .await
        .assert_status(401)
        .assert_exact_json(unauthenticated);
}

#[laravel::test(app = create)]
async fn listing_comments_of_a_missing_article_returns_not_found(app: Application) {
    app.get("/api/articles/futago-missing-article/comments")
        .header("Accept", "application/json")
        .await
        .assert_status(404)
        .assert_exact_json(json!({ "message": "Resource not found." }));
}
