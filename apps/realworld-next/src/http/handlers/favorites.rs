use laravel::db;
use laravel::http::StatusCode;
use laravel::prelude::*;
use serde_json::{Map, Value};

use crate::http::resources::article::ArticleResource;
use crate::models::{Article, User};

/// `FavoritesController::add()`: `$user->favorites()->syncWithoutDetaching($article)` stores the
/// `article_favorite` row once, without touching the article, then answers `ArticleResource`.
pub async fn add(
    Authenticated(viewer): Authenticated<User>,
    Params(slug): Params<String>,
) -> laravel::Result<Response> {
    let Some(article) = Article::query()
        .filter(Article::slug.eq(slug))
        .first()
        .await?
    else {
        return Ok(model_not_found());
    };

    let viewer_id = viewer.id;
    let article_id = article.id;
    db::query!(
        "insert into article_favorite (article_id, user_id) \
         select {article_id}, {viewer_id} where not exists ( \
         select 1 from article_favorite \
         where article_id = {article_id} and user_id = {viewer_id})"
    )
    .insert()
    .await?;

    let mut articles = ArticleResource::collect(vec![article], Some(&viewer)).await?;
    let mut body = Map::new();
    body.insert("article".to_owned(), Value::Object(articles.remove(0)));

    Ok(Json(body).into_response())
}

/// `FavoritesController::remove()`: `$user->favorites()->detach($article)` deletes the viewer's
/// `article_favorite` row if any, without touching the article, then answers `ArticleResource`.
pub async fn remove(
    Authenticated(viewer): Authenticated<User>,
    Params(slug): Params<String>,
) -> laravel::Result<Response> {
    let Some(article) = Article::query()
        .filter(Article::slug.eq(slug))
        .first()
        .await?
    else {
        return Ok(model_not_found());
    };

    let viewer_id = viewer.id;
    let article_id = article.id;
    db::query!(
        "delete from article_favorite \
         where user_id = {viewer_id} and article_id = {article_id}"
    )
    .delete()
    .await?;

    let mut articles = ArticleResource::collect(vec![article], Some(&viewer)).await?;
    let mut body = Map::new();
    body.insert("article".to_owned(), Value::Object(articles.remove(0)));

    Ok(Json(body).into_response())
}

/// `Handler::register()`'s answer to a `ModelNotFoundException`: `models.resource.404`.
fn model_not_found() -> Response {
    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from("Resource not found."));

    (StatusCode::NOT_FOUND, Json(body)).into_response()
}
