use app::models::{Article, User};
use hmac::{Hmac, KeyInit, Mac};
use laravel::db;
use laravel::testing::prelude::*;
use serde_json::Value;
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

fn slugs(body: &Value) -> Vec<String> {
    body["articles"]
        .as_array()
        .expect("`articles` is a list")
        .iter()
        .map(|article| article["slug"].as_str().unwrap().to_owned())
        .collect()
}

fn keys(value: &Value) -> Vec<&str> {
    value
        .as_object()
        .expect("an object")
        .keys()
        .map(String::as_str)
        .collect()
}

async fn latest_slugs(limit: u64, offset: u64) -> Vec<String> {
    Article::query()
        .latest(Article::created_at)
        .limit(limit)
        .offset(offset)
        .get()
        .await
        .unwrap()
        .into_iter()
        .map(|article| article.slug)
        .collect()
}

#[laravel::test(app = create)]
async fn guests_get_the_twenty_latest_articles_without_viewer_fields(app: Application) {
    let expected = latest_slugs(20, 0).await;
    assert!(
        !expected.is_empty(),
        "the seeded database should hold articles"
    );

    let response = app.get("/api/articles").await;
    response.assert_ok();
    let body = response.json();

    assert_eq!(keys(&body), ["articles", "articlesCount"]);
    assert_eq!(slugs(&body), expected);
    assert_eq!(body["articlesCount"], json!(expected.len()));

    let article = &body["articles"][0];
    assert_eq!(
        keys(article),
        [
            "slug",
            "title",
            "description",
            "body",
            "tagList",
            "createdAt",
            "updatedAt",
            "favoritesCount",
            "author"
        ]
    );
    assert_eq!(keys(&article["author"]), ["username", "bio", "image"]);

    let first = Article::query()
        .filter(Article::slug.eq(expected[0].clone()))
        .first()
        .await
        .unwrap()
        .unwrap();
    let author = User::find(first.author_id).await.unwrap().unwrap();
    let created_at = first.created_at.expect("seeded articles have timestamps");
    assert_eq!(article["title"], json!(first.title));
    assert_eq!(article["description"], json!(first.description));
    assert_eq!(article["body"], json!(first.body));
    assert_eq!(
        article["createdAt"],
        json!(created_at.strftime("%Y-%m-%dT%H:%M:%S.%6fZ").to_string())
    );
    assert_eq!(
        article["author"],
        json!({ "username": author.username, "bio": author.bio, "image": author.image })
    );

    let id = first.id;
    let mut tags: Vec<String> = db::query!(
        "select tags.name from tags inner join article_tag on tags.id = article_tag.tag_id \
         where article_tag.article_id = {id}"
    )
    .select_as::<String>()
    .await
    .unwrap();
    let mut tag_list: Vec<String> = serde_json::from_value(article["tagList"].clone()).unwrap();
    tags.sort();
    tag_list.sort();
    assert_eq!(tag_list, tags);

    let favorites: i64 =
        db::query!("select count(*) from article_favorite where article_id = {id}")
            .scalar::<i64>()
            .await
            .unwrap()
            .unwrap_or(0);
    assert_eq!(article["favoritesCount"], json!(favorites));
}

#[laravel::test(app = create)]
async fn limit_and_offset_page_through_the_latest_articles(app: Application) {
    let expected = latest_slugs(2, 1).await;

    let response = app.get("/api/articles?limit=2&offset=1").await;
    response.assert_ok();
    let body = response.json();

    assert_eq!(slugs(&body), expected);
    assert_eq!(body["articlesCount"], json!(expected.len()));

    app.get("/api/articles?limit=0")
        .await
        .assert_ok()
        .assert_exact_json(json!({ "articles": [], "articlesCount": 0 }));
}

#[laravel::test(app = create)]
async fn author_tag_and_favorited_filter_the_list(app: Application) {
    let article = Article::query()
        .latest(Article::created_at)
        .first()
        .await
        .unwrap()
        .expect("the seeded database should hold articles");
    let author = User::find(article.author_id).await.unwrap().unwrap();
    let author_id = author.id;
    let written: i64 = db::query!("select count(*) from articles where author_id = {author_id}")
        .scalar::<i64>()
        .await
        .unwrap()
        .unwrap_or(0);

    let body = app
        .get(format!(
            "/api/articles?author={}&limit=100",
            author.username
        ))
        .await
        .assert_ok()
        .json();
    assert_eq!(body["articlesCount"], json!(written.min(100)));
    for item in body["articles"].as_array().unwrap() {
        assert_eq!(item["author"]["username"], json!(author.username));
    }

    let tag: Option<String> = db::query!(
        "select tags.name from tags inner join article_tag on tags.id = article_tag.tag_id \
         order by tags.name limit 1"
    )
    .scalar::<String>()
    .await
    .unwrap();
    if let Some(tag) = tag {
        let body = app
            .get(format!("/api/articles?tag={tag}"))
            .await
            .assert_ok()
            .json();
        assert!(body["articlesCount"].as_u64().unwrap() > 0);
        for item in body["articles"].as_array().unwrap() {
            assert!(item["tagList"].as_array().unwrap().contains(&json!(tag)));
        }
    }

    let favoriter: Option<String> = db::query!(
        "select users.username from users \
         inner join article_favorite on users.id = article_favorite.user_id \
         order by users.id limit 1"
    )
    .scalar::<String>()
    .await
    .unwrap();
    if let Some(favoriter) = favoriter {
        let favorites: i64 = db::query!(
            "select count(*) from article_favorite \
             inner join users on users.id = article_favorite.user_id \
             where users.username = {favoriter}"
        )
        .scalar::<i64>()
        .await
        .unwrap()
        .unwrap_or(0);
        let body = app
            .get(format!("/api/articles?favorited={favoriter}&limit=100"))
            .await
            .assert_ok()
            .json();
        assert_eq!(body["articlesCount"], json!(favorites.min(100)));
    }

    app.get("/api/articles?author=no-such-author-anywhere")
        .await
        .assert_ok()
        .assert_exact_json(json!({ "articles": [], "articlesCount": 0 }));
}

#[laravel::test(app = create)]
async fn a_falsy_filter_is_ignored_like_php(app: Application) {
    let expected = latest_slugs(20, 0).await;

    let body = app.get("/api/articles?tag=0").await.assert_ok().json();

    assert_eq!(slugs(&body), expected);
}

#[laravel::test(app = create)]
async fn a_signed_in_viewer_also_gets_favorited_and_following(app: Application) {
    // The `author_follower` row that `User::following()` reads: `author_id` is the viewer.
    let viewer_id: i64 =
        db::query!("select author_id from author_follower order by author_id limit 1")
            .scalar::<i64>()
            .await
            .unwrap()
            .expect("the seeded database should hold followers");
    let followed: Vec<i64> =
        db::query!("select follower_id from author_follower where author_id = {viewer_id}")
            .select_as::<i64>()
            .await
            .unwrap();
    let favorited: Vec<String> = db::query!(
        "select articles.slug from articles \
         inner join article_favorite on articles.id = article_favorite.article_id \
         where article_favorite.user_id = {viewer_id}"
    )
    .select_as::<String>()
    .await
    .unwrap();
    let followed_names: Vec<String> = User::find_many(followed.iter().copied())
        .await
        .unwrap()
        .into_iter()
        .map(|user| user.username)
        .collect();

    // The 20 latest stay clear of the articles the writing tests date in 2000 and delete meanwhile.
    let response = app
        .get("/api/articles")
        .header("Authorization", format!("Token {}", token(viewer_id)))
        .await;
    response.assert_ok();
    let body = response.json();

    for item in body["articles"].as_array().unwrap() {
        assert_eq!(
            keys(item),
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
        assert_eq!(
            keys(&item["author"]),
            ["username", "bio", "image", "following"]
        );
        let slug = item["slug"].as_str().unwrap().to_owned();
        assert_eq!(item["favorited"], json!(favorited.contains(&slug)));
        let username = item["author"]["username"].as_str().unwrap().to_owned();
        assert_eq!(
            item["author"]["following"],
            json!(followed_names.contains(&username))
        );
    }
}

#[laravel::test(app = create)]
async fn an_invalid_token_is_served_as_a_guest(app: Application) {
    let guest = app.get("/api/articles").await.assert_ok().json();

    let body = app
        .get("/api/articles")
        .header("Authorization", "Token not-a-valid-jwt")
        .await
        .assert_ok()
        .json();

    assert_eq!(body, guest);
}

#[laravel::test(app = create)]
async fn show_returns_the_article_wrapped_like_its_list_item(app: Application) {
    let slug = latest_slugs(1, 0)
        .await
        .pop()
        .expect("the seeded database should hold articles");
    let listed = app.get("/api/articles?limit=1").await.assert_ok().json();

    let response = app.get(format!("/api/articles/{slug}")).await;
    response.assert_ok();
    let body = response.json();

    assert_eq!(keys(&body), ["article"]);
    assert_eq!(body["article"], listed["articles"][0]);
    assert_eq!(
        keys(&body["article"]),
        [
            "slug",
            "title",
            "description",
            "body",
            "tagList",
            "createdAt",
            "updatedAt",
            "favoritesCount",
            "author"
        ]
    );
}

#[laravel::test(app = create)]
async fn show_adds_viewer_fields_for_a_signed_in_viewer(app: Application) {
    let (viewer_id, article_id): (i64, i64) = db::query!(
        "select user_id, article_id from article_favorite order by user_id, article_id limit 1"
    )
    .select_as::<(i64, i64)>()
    .await
    .unwrap()
    .pop()
    .expect("the seeded database should hold favorites");
    let article = Article::find(article_id).await.unwrap().unwrap();
    let author_id = article.author_id;
    let following: i64 = db::query!(
        "select count(*) from author_follower \
         where author_id = {viewer_id} and follower_id = {author_id}"
    )
    .scalar::<i64>()
    .await
    .unwrap()
    .unwrap_or(0);

    let body = app
        .get(format!("/api/articles/{}", article.slug))
        .header("Authorization", format!("Token {}", token(viewer_id)))
        .await
        .assert_ok()
        .json();

    assert_eq!(
        keys(&body["article"]),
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
    assert_eq!(body["article"]["favorited"], json!(true));
    assert_eq!(
        keys(&body["article"]["author"]),
        ["username", "bio", "image", "following"]
    );
    assert_eq!(body["article"]["author"]["following"], json!(following > 0));

    let guest = app
        .get(format!("/api/articles/{}", article.slug))
        .await
        .assert_ok()
        .json();
    let invalid = app
        .get(format!("/api/articles/{}", article.slug))
        .header("Authorization", "Token not-a-valid-jwt")
        .await
        .assert_ok()
        .json();
    assert_eq!(invalid, guest);
}

#[laravel::test(app = create)]
async fn show_answers_404_json_for_an_unknown_slug(app: Application) {
    app.get("/api/articles/no-such-article-anywhere")
        .await
        .assert_status(404)
        .assert_exact_json(json!({ "message": "Resource not found." }));
}

/// The latest articles by the authors `viewer_id` follows, as `followedAuthorsOf()` selects them.
async fn feed_slugs(viewer_id: i64, limit: i64, offset: i64) -> Vec<String> {
    db::query!(
        "select articles.slug from articles where articles.author_id in ( \
         select follower_id from author_follower where author_id = {viewer_id}) \
         order by articles.created_at desc limit {limit} offset {offset}"
    )
    .select_as::<String>()
    .await
    .unwrap()
}

async fn a_viewer_with_followed_articles() -> i64 {
    db::query!(
        "select author_follower.author_id from author_follower \
         inner join articles on articles.author_id = author_follower.follower_id \
         group by author_follower.author_id order by count(*) desc, author_follower.author_id \
         limit 1"
    )
    .scalar::<i64>()
    .await
    .unwrap()
    .expect("the seeded database should hold followed authors with articles")
}

#[laravel::test(app = create)]
async fn feed_lists_the_latest_articles_of_followed_authors(app: Application) {
    let viewer_id = a_viewer_with_followed_articles().await;
    let expected = feed_slugs(viewer_id, 20, 0).await;
    assert!(!expected.is_empty());
    let favorited: Vec<String> = db::query!(
        "select articles.slug from articles \
         inner join article_favorite on articles.id = article_favorite.article_id \
         where article_favorite.user_id = {viewer_id}"
    )
    .select_as::<String>()
    .await
    .unwrap();

    let response = app
        .get("/api/articles/feed")
        .header("Authorization", format!("Token {}", token(viewer_id)))
        .await;
    response.assert_ok();
    let body = response.json();

    assert_eq!(keys(&body), ["articles", "articlesCount"]);
    assert_eq!(slugs(&body), expected);
    assert_eq!(body["articlesCount"], json!(expected.len()));
    for item in body["articles"].as_array().unwrap() {
        assert_eq!(
            keys(item),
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
        assert_eq!(
            keys(&item["author"]),
            ["username", "bio", "image", "following"]
        );
        assert_eq!(item["author"]["following"], json!(true));
        let slug = item["slug"].as_str().unwrap().to_owned();
        assert_eq!(item["favorited"], json!(favorited.contains(&slug)));
    }

    // The same article reads the same in the feed as in the signed-in list.
    let first = &body["articles"][0];
    let shown = app
        .get(format!("/api/articles/{}", first["slug"].as_str().unwrap()))
        .header("Authorization", format!("Token {}", token(viewer_id)))
        .await
        .assert_ok()
        .json();
    assert_eq!(&shown["article"], first);
}

#[laravel::test(app = create)]
async fn feed_pages_with_limit_and_offset_and_ignores_other_filters(app: Application) {
    let viewer_id = a_viewer_with_followed_articles().await;
    let authorization = format!("Token {}", token(viewer_id));
    let expected = feed_slugs(viewer_id, 2, 1).await;

    let body = app
        .get("/api/articles/feed?limit=2&offset=1&tag=&author[]=a")
        .header("Authorization", authorization.clone())
        .await
        .assert_ok()
        .json();
    assert_eq!(slugs(&body), expected);
    assert_eq!(body["articlesCount"], json!(expected.len()));

    app.get("/api/articles/feed?limit=0")
        .header("Authorization", authorization)
        .await
        .assert_ok()
        .assert_exact_json(json!({ "articles": [], "articlesCount": 0 }));
}

#[laravel::test(app = create)]
async fn feed_is_empty_for_a_viewer_who_follows_nobody(app: Application) {
    let viewer_id: i64 = db::query!(
        "select id from users where id not in (select author_id from author_follower) \
         order by id limit 1"
    )
    .scalar::<i64>()
    .await
    .unwrap()
    .expect("the seeded database should hold a user following nobody");

    app.get("/api/articles/feed")
        .header("Authorization", format!("Token {}", token(viewer_id)))
        .await
        .assert_ok()
        .assert_exact_json(json!({ "articles": [], "articlesCount": 0 }));
}

#[laravel::test(app = create)]
async fn feed_requires_authentication_before_validation(app: Application) {
    let unauthenticated = json!({ "message": "Unauthenticated." });

    app.get("/api/articles/feed?limit=string")
        .header("Accept", "application/json")
        .await
        .assert_status(401)
        .assert_exact_json(unauthenticated.clone());

    app.get("/api/articles/feed")
        .header("Accept", "application/json")
        .header("Authorization", "Token not-a-valid-jwt")
        .await
        .assert_status(401)
        .assert_exact_json(unauthenticated);
}

#[laravel::test(app = create)]
async fn feed_rejects_invalid_limit_and_offset(app: Application) {
    let viewer_id = a_viewer_with_followed_articles().await;
    let authorization = format!("Token {}", token(viewer_id));

    app.get("/api/articles/feed?limit=string&offset=0.123")
        .header("Authorization", authorization.clone())
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The limit must be an integer. (and 1 more error)",
            "errors": {
                "limit": ["The limit must be an integer."],
                "offset": ["The offset must be an integer."],
            },
        }));

    app.get("/api/articles/feed?limit=-123&offset=-321")
        .header("Authorization", authorization)
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The limit must be at least 0. (and 1 more error)",
            "errors": {
                "limit": ["The limit must be at least 0."],
                "offset": ["The offset must be at least 0."],
            },
        }));
}

#[laravel::test(app = create)]
async fn invalid_filters_get_laravel_validation_errors(app: Application) {
    app.get("/api/articles?limit=string&offset=0.123")
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The limit must be an integer. (and 1 more error)",
            "errors": {
                "limit": ["The limit must be an integer."],
                "offset": ["The offset must be an integer."],
            },
        }));

    app.get("/api/articles?limit=-123&offset=-321")
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The limit must be at least 0. (and 1 more error)",
            "errors": {
                "limit": ["The limit must be at least 0."],
                "offset": ["The offset must be at least 0."],
            },
        }));

    app.get("/api/articles?tag=&author[]=a")
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "The tag must be a string. (and 1 more error)",
            "errors": {
                "tag": ["The tag must be a string."],
                "author": ["The author must be a string."],
            },
        }));
}

// The update tests write: each creates its own author and an article dated long before the seed,
// so the read-only listing tests above never see it, then deletes the author, which cascades.
fn unique_suffix() -> String {
    let now = laravel::now().timestamp();
    format!("{}{}", now.as_second(), now.subsec_nanosecond())
}

async fn create_author() -> User {
    let username = format!("editor-{}", unique_suffix());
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
    let slug = format!("draft-{}", unique_suffix());
    laravel::model::create!(Article {
        author_id: author.id,
        slug,
        title: "Draft".to_owned(),
        description: "First description".to_owned(),
        body: "First body".to_owned(),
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

async fn stored(article_id: i64) -> Article {
    Article::query()
        .filter(Article::id.eq(article_id))
        .first()
        .await
        .unwrap()
        .expect("the article is stored")
}

#[laravel::test(app = create)]
async fn update_requires_authentication_before_validation(app: Application) {
    let unauthenticated = json!({ "message": "Unauthenticated." });

    app.put("/api/articles/no-such-article-anywhere")
        .header("Accept", "application/json")
        .json(json!({ "article": {} }))
        .await
        .assert_status(401)
        .assert_exact_json(unauthenticated.clone());

    app.put("/api/articles/no-such-article-anywhere")
        .header("Accept", "application/json")
        .header("Authorization", "Token not-a-valid-jwt")
        .json(json!({ "article": {} }))
        .await
        .assert_status(401)
        .assert_exact_json(unauthenticated);
}

#[laravel::test(app = create)]
async fn update_saves_the_sent_fields_and_regenerates_the_slug(app: Application) {
    let author = create_author().await;
    let article = create_article(&author).await;
    let suffix = unique_suffix();
    let new_slug = format!("a-new-title-{suffix}");

    let response = app
        .put(format!("/api/articles/{}", article.slug))
        .header("Authorization", format!("Token {}", token(author.id)))
        .json(json!({ "article": {
            "title": format!("  A New Title {suffix} "),
            "slug": "ignored-slug",
            "body": "Second body",
        } }))
        .await;
    let saved = stored(article.id).await;
    delete_user(author.id).await;

    response.assert_status(200);
    let body = response.json();
    let updated_at = saved
        .updated_at
        .expect("timestamps are set")
        .strftime("%Y-%m-%dT%H:%M:%S.%6fZ")
        .to_string();
    // Eloquent stores fresh timestamps in whole seconds.
    assert!(updated_at.ends_with(".000000Z"), "{updated_at}");
    assert_ne!(updated_at, OLD_DATE);
    assert_eq!(saved.slug, new_slug);
    assert_eq!(saved.title, format!("A New Title {suffix}"));
    assert_eq!(saved.description, "First description");
    assert_eq!(saved.body, "Second body");
    assert_eq!(keys(&body), ["article"]);
    assert_eq!(
        keys(&body["article"]),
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
    assert_eq!(
        body,
        json!({ "article": {
            "slug": new_slug,
            "title": format!("A New Title {suffix}"),
            "description": "First description",
            "body": "Second body",
            "tagList": [],
            "createdAt": OLD_DATE,
            "updatedAt": updated_at,
            "favorited": false,
            "favoritesCount": 0,
            "author": {
                "username": author.username,
                "bio": "A bio",
                "image": null,
                "following": false,
            },
        } })
    );
}

#[laravel::test(app = create)]
async fn update_with_unchanged_values_writes_nothing(app: Application) {
    let author = create_author().await;
    let article = create_article(&author).await;

    let response = app
        .put(format!("/api/articles/{}", article.slug))
        .header("Authorization", format!("Token {}", token(author.id)))
        .json(json!({ "article": { "description": "First description" } }))
        .await;
    let saved = stored(article.id).await;
    delete_user(author.id).await;

    response.assert_status(200);
    assert_eq!(response.json()["article"]["updatedAt"], OLD_DATE);
    assert_eq!(saved.updated_at, article.updated_at);
}

#[laravel::test(app = create)]
async fn update_validates_before_looking_the_article_up(app: Application) {
    let viewer = create_author().await;
    let authorization = format!("Token {}", token(viewer.id));

    let empty = app
        .put("/api/articles/no-such-article-anywhere")
        .header("Authorization", authorization.clone())
        .json(json!({ "article": { "title": "   ", "unknown": "x" } }))
        .await;
    let not_found = app
        .put("/api/articles/no-such-article-anywhere")
        .header("Authorization", authorization)
        .json(json!({ "article": { "body": "A body" } }))
        .await;
    delete_user(viewer.id).await;

    empty.assert_status(422).assert_exact_json(json!({
        "message": "The title must be a string. (and 3 more errors)",
        "errors": {
            "title": [
                "The title must be a string.",
                "The title field is required when none of description / body are present.",
            ],
            "description": [
                "The description field is required when none of title / body are present.",
            ],
            "body": [
                "The body field is required when none of title / description are present.",
            ],
        },
    }));
    not_found
        .assert_status(404)
        .assert_exact_json(json!({ "message": "Resource not found." }));
}

#[laravel::test(app = create)]
async fn update_rejects_invalid_fields_and_a_taken_slug(app: Application) {
    let author = create_author().await;
    let article = create_article(&author).await;
    let other = create_article(&author).await;
    let authorization = format!("Token {}", token(author.id));

    let invalid = app
        .put(format!("/api/articles/{}", article.slug))
        .header("Authorization", authorization.clone())
        .json(json!({ "article": { "title": 123, "description": "x".repeat(511), "body": [] } }))
        .await;
    let taken = app
        .put(format!("/api/articles/{}", article.slug))
        .header("Authorization", authorization.clone())
        .json(json!({ "article": { "title": other.slug } }))
        .await;
    // `unique` ignores the article's own slug.
    let own = app
        .put(format!("/api/articles/{}", article.slug))
        .header("Authorization", authorization)
        .json(json!({ "article": { "title": article.slug } }))
        .await;
    let saved = stored(article.id).await;
    delete_user(author.id).await;

    invalid.assert_status(422).assert_exact_json(json!({
        "message": "The title must be a string. (and 3 more errors)",
        "errors": {
            "title": ["The title must be a string."],
            "slug": ["The slug field is required when title is present."],
            "description": ["The description must not be greater than 510 characters."],
            "body": ["The body must be a string."],
        },
    }));
    taken.assert_status(422).assert_exact_json(json!({
        "message": "The slug has already been taken.",
        "errors": { "slug": ["The slug has already been taken."] },
    }));
    own.assert_status(200);
    assert_eq!(own.json()["article"]["title"], article.slug);
    assert_eq!(saved.slug, article.slug);
    assert_eq!(saved.title, article.slug);
}

#[laravel::test(app = create)]
async fn update_is_forbidden_to_anyone_but_the_author(app: Application) {
    let author = create_author().await;
    let article = create_article(&author).await;
    let intruder = create_author().await;

    let response = app
        .put(format!("/api/articles/{}", article.slug))
        .header("Authorization", format!("Token {}", token(intruder.id)))
        .json(json!({ "article": { "body": "Hijacked" } }))
        .await;
    let saved = stored(article.id).await;
    delete_user(author.id).await;
    delete_user(intruder.id).await;

    response
        .assert_status(403)
        .assert_exact_json(json!({ "message": "This action is unauthorized." }));
    assert_eq!(saved.body, "First body");
}

async fn article_exists(article_id: i64) -> bool {
    Article::query()
        .filter(Article::id.eq(article_id))
        .first()
        .await
        .unwrap()
        .is_some()
}

#[laravel::test(app = create)]
async fn delete_requires_authentication(app: Application) {
    let author = create_author().await;
    let article = create_article(&author).await;
    let unauthenticated = json!({ "message": "Unauthenticated." });

    let guest = app
        .delete(format!("/api/articles/{}", article.slug))
        .header("Accept", "application/json")
        .await;
    let invalid = app
        .delete(format!("/api/articles/{}", article.slug))
        .header("Accept", "application/json")
        .header("Authorization", "Token not-a-valid-jwt")
        .await;
    let kept = article_exists(article.id).await;
    delete_user(author.id).await;

    guest
        .assert_status(401)
        .assert_exact_json(unauthenticated.clone());
    invalid
        .assert_status(401)
        .assert_exact_json(unauthenticated);
    assert!(kept);
}

#[laravel::test(app = create)]
async fn delete_answers_404_json_for_an_unknown_slug(app: Application) {
    let viewer = create_author().await;

    let response = app
        .delete("/api/articles/no-such-article-anywhere")
        .header("Authorization", format!("Token {}", token(viewer.id)))
        .await;
    delete_user(viewer.id).await;

    response
        .assert_status(404)
        .assert_exact_json(json!({ "message": "Resource not found." }));
}

#[laravel::test(app = create)]
async fn delete_is_forbidden_to_anyone_but_the_author(app: Application) {
    let author = create_author().await;
    let article = create_article(&author).await;
    let intruder = create_author().await;

    let response = app
        .delete(format!("/api/articles/{}", article.slug))
        .header("Authorization", format!("Token {}", token(intruder.id)))
        .await;
    let kept = article_exists(article.id).await;
    delete_user(author.id).await;
    delete_user(intruder.id).await;

    response
        .assert_status(403)
        .assert_exact_json(json!({ "message": "This action is unauthorized." }));
    assert!(kept);
}

#[laravel::test(app = create)]
async fn delete_removes_the_article_and_its_links(app: Application) {
    let author = create_author().await;
    let article = create_article(&author).await;
    let fan = create_author().await;
    let article_id = article.id;
    let fan_id = fan.id;
    let tag_id: i64 = db::query!("select id from tags order by id limit 1")
        .scalar::<i64>()
        .await
        .unwrap()
        .expect("the seeded database should hold tags");
    db::query!("insert into article_tag (article_id, tag_id) values ({article_id}, {tag_id})")
        .insert()
        .await
        .unwrap();
    db::query!(
        "insert into article_favorite (article_id, user_id) values ({article_id}, {fan_id})"
    )
    .insert()
    .await
    .unwrap();

    let response = app
        .delete(format!("/api/articles/{}", article.slug))
        .header("Authorization", format!("Token {}", token(author.id)))
        .await;
    let kept = article_exists(article_id).await;
    let links: i64 = db::query!(
        "select (select count(*) from article_tag where article_id = {article_id}) \
         + (select count(*) from article_favorite where article_id = {article_id})"
    )
    .scalar::<i64>()
    .await
    .unwrap()
    .unwrap_or(0);
    let tag_kept: i64 = db::query!("select count(*) from tags where id = {tag_id}")
        .scalar::<i64>()
        .await
        .unwrap()
        .unwrap_or(0);
    delete_user(author.id).await;
    delete_user(fan.id).await;

    response
        .assert_status(200)
        .assert_exact_json(json!({ "message": "Article deleted." }));
    assert!(!kept);
    assert_eq!(links, 0);
    assert_eq!(tag_kept, 1);
}
