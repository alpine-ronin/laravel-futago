use std::collections::{HashMap, HashSet};

use laravel::auth::RequestGuard;
use laravel::db;
use laravel::http::StatusCode;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Map, Value};

use crate::http::guards::JwtGuard;
use crate::models::{Article, User};

#[derive(db::FromRow)]
struct Comment {
    id: i64,
    author_id: i64,
    body: String,
    created_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
}

/// `CommentsController::list()`: the article's comments wrapped in `comments`, each a
/// `CommentResource` with its `ProfileResource` author. Public: a valid token only adds
/// `author.following`.
pub async fn list(
    Params(slug): Params<String>,
    guard: Inject<JwtGuard>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(article) = Article::query()
        .filter(Article::slug.eq(slug))
        .first()
        .await?
    else {
        return Ok(model_not_found());
    };

    // `$article->comments`: the `hasMany` query, without an `ORDER BY` as in PHP.
    let article_id = article.id;
    let comments = db::query!(
        "select id, author_id, body, created_at, updated_at from comments \
         where article_id = {article_id}"
    )
    .select_as::<Comment>()
    .await?;

    let author_ids: Vec<i64> = comments
        .iter()
        .map(|comment| comment.author_id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let authors: HashMap<i64, User> = match author_ids.is_empty() {
        true => HashMap::new(),
        false => User::find_many(author_ids.iter().copied())
            .await?
            .into_iter()
            .map(|author| (author.id, author))
            .collect(),
    };

    let viewer = guard.user(&request).await?;
    let following: Option<HashSet<i64>> = match (&viewer, author_ids.is_empty()) {
        (Some(viewer), false) => {
            let viewer_id = viewer.id;
            // `User::authors()` pivots on `author_id` for the user itself and `follower_id` for
            // the related user, so `following()` reads the columns this way round.
            Some(
                db::query!(
                    "select follower_id from author_follower \
                     where author_id = {viewer_id} and follower_id in ({...author_ids})"
                )
                .select_as::<i64>()
                .await?
                .into_iter()
                .collect(),
            )
        }
        (Some(_), true) => Some(HashSet::new()),
        (None, _) => None,
    };

    let resources = comments
        .into_iter()
        .map(|comment| {
            let author = authors.get(&comment.author_id).ok_or_else(|| {
                laravel::Error::msg(format!(
                    "Comment {} has no author {}.",
                    comment.id, comment.author_id
                ))
            })?;

            let mut profile = Map::new();
            profile.insert("username".to_owned(), Value::from(author.username.clone()));
            profile.insert("bio".to_owned(), Value::from(author.bio.clone()));
            profile.insert("image".to_owned(), Value::from(author.image.clone()));
            if let Some(following) = &following {
                profile.insert(
                    "following".to_owned(),
                    Value::from(following.contains(&author.id)),
                );
            }

            let mut resource = Map::new();
            resource.insert("id".to_owned(), Value::from(comment.id));
            resource.insert("createdAt".to_owned(), json_date(comment.created_at));
            resource.insert("updatedAt".to_owned(), json_date(comment.updated_at));
            resource.insert("body".to_owned(), Value::from(comment.body));
            resource.insert("author".to_owned(), Value::Object(profile));

            Ok(Value::Object(resource))
        })
        .collect::<laravel::Result<Vec<Value>>>()?;

    let mut body = Map::new();
    body.insert("comments".to_owned(), Value::Array(resources));

    Ok(Json(body).into_response())
}

/// `Model::serializeDate()`: Carbon's `toJSON()`, in UTC with microseconds.
fn json_date(timestamp: Option<Timestamp>) -> Value {
    timestamp.map_or(Value::Null, |timestamp| {
        Value::from(timestamp.strftime("%Y-%m-%dT%H:%M:%S.%6fZ").to_string())
    })
}

/// `Handler::register()`'s answer to a `ModelNotFoundException`: `models.resource.404`.
fn model_not_found() -> Response {
    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from("Resource not found."));

    (StatusCode::NOT_FOUND, Json(body)).into_response()
}
