use std::collections::{HashMap, HashSet};

use futago_laravel::bearer::BearerGuard;
use futago_laravel::cast::php_string_to_int;
use futago_laravel::form_request::wrapped_input;
use futago_laravel::json_api::{json_date, model_not_found};
use laravel::db;
use laravel::http::StatusCode;
use laravel::model::create;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Map, Value};

use super::RESOURCE_NOT_FOUND;
use crate::http::guards::JwtGuard;
use crate::http::requests::validation::{ValidationErrorResponse, ValidationErrors};
use crate::models::{Article, Comment, User};

#[derive(db::FromRow)]
struct CommentRow {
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
        return Ok(model_not_found(RESOURCE_NOT_FOUND));
    };

    // `$article->comments`: the `hasMany` query, without an `ORDER BY` as in PHP.
    let article_id = article.id;
    let comments = db::query!(
        "select id, author_id, body, created_at, updated_at from comments \
         where article_id = {article_id}"
    )
    .select_as::<CommentRow>()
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

    let viewer = guard.user_for_request(&request).await?;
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

/// `CommentsController::create()`: validates `NewCommentRequest` before the controller runs, then
/// answers `404` for an unknown slug, else stores the `auth:api` user's comment and answers `201`
/// with `CommentResource`.
pub async fn create(
    Authenticated(viewer): Authenticated<User>,
    Params(slug): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let data = wrapped_input(&request, "comment");
    // `body` is `required|string`; a failed `required` skips `string`.
    let mut errors = ValidationErrors::default();
    let comment_body = match errors.required(&data, "body") {
        Some(Value::String(body)) => body.clone(),
        Some(_) => {
            errors.add("body", "The body must be a string.");
            return Ok(ValidationErrorResponse::from(errors).into_response());
        }
        None => return Ok(ValidationErrorResponse::from(errors).into_response()),
    };

    let Some(article) = Article::query()
        .filter(Article::slug.eq(slug))
        .first()
        .await?
    else {
        return Ok(model_not_found(RESOURCE_NOT_FOUND));
    };

    // Eloquent formats fresh timestamps with the PostgreSQL grammar's `Y-m-d H:i:s`.
    let now = Timestamp::from_second(laravel::now().timestamp().as_second())
        .map_err(|error| laravel::Error::msg(error.to_string()))?;
    let comment = create!(Comment {
        article_id: article.id,
        author_id: viewer.id,
        body: comment_body,
        created_at: now,
        updated_at: now,
    })
    .await?;

    // `$comment->author` is the viewer, so `ProfileResource` always has `following`.
    let viewer_id = viewer.id;
    let following = db::query!(
        "select exists(select 1 from author_follower \
         where author_id = {viewer_id} and follower_id = {viewer_id})"
    )
    .scalar::<bool>()
    .await?
    .unwrap_or(false);

    let mut profile = Map::new();
    profile.insert("username".to_owned(), Value::from(viewer.username));
    profile.insert("bio".to_owned(), Value::from(viewer.bio));
    profile.insert("image".to_owned(), Value::from(viewer.image));
    profile.insert("following".to_owned(), Value::from(following));

    let mut resource = Map::new();
    resource.insert("id".to_owned(), Value::from(comment.id));
    resource.insert("createdAt".to_owned(), json_date(comment.created_at));
    resource.insert("updatedAt".to_owned(), json_date(comment.updated_at));
    resource.insert("body".to_owned(), Value::from(comment.body));
    resource.insert("author".to_owned(), Value::Object(profile));

    let mut body = Map::new();
    body.insert("comment".to_owned(), Value::Object(resource));

    Ok((StatusCode::CREATED, Json(body)).into_response())
}

/// `CommentsController::delete()`: `404` for an unknown slug or a comment of another article,
/// `403` unless `CommentPolicy::delete()` finds the `auth:api` user is the comment's author.
pub async fn delete(
    Authenticated(viewer): Authenticated<User>,
    Params((slug, id)): Params<(String, String)>,
) -> laravel::Result<Response> {
    let Some(article) = Article::query()
        .filter(Article::slug.eq(slug))
        .first()
        .await?
    else {
        return Ok(model_not_found(RESOURCE_NOT_FOUND));
    };

    // `$article->comments()->findOrFail((int) $id)`.
    let Some(comment) = Comment::query()
        .filter(Comment::article_id.eq(article.id))
        .filter(Comment::id.eq(php_string_to_int(&id)))
        .first()
        .await?
    else {
        return Ok(model_not_found(RESOURCE_NOT_FOUND));
    };

    if comment.author_id != viewer.id {
        let mut body = Map::new();
        body.insert(
            "message".to_owned(),
            Value::from("This action is unauthorized."),
        );
        return Ok((StatusCode::FORBIDDEN, Json(body)).into_response());
    }

    comment.delete().await?;

    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from("Comment deleted."));

    Ok(Json(body).into_response())
}
