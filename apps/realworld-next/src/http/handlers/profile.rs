use laravel::auth::RequestGuard;
use laravel::db;
use laravel::http::StatusCode;
use laravel::prelude::*;
use serde_json::{Map, Value};

use crate::http::guards::JwtGuard;
use crate::models::User;

/// `ProfileController::show()`: a public profile, with `following` only for authenticated viewers.
pub async fn show(
    Params(username): Params<String>,
    guard: Inject<JwtGuard>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(profile) = User::query()
        .filter(User::username.eq(username))
        .first()
        .await?
    else {
        return Ok(model_not_found());
    };

    let viewer = guard.user(&request).await?;
    let mut resource = Map::new();
    resource.insert("username".to_owned(), Value::from(profile.username));
    resource.insert("bio".to_owned(), Value::from(profile.bio));
    resource.insert("image".to_owned(), Value::from(profile.image));

    if let Some(viewer) = viewer {
        let viewer_id = viewer.id;
        let profile_id = profile.id;
        let following = !db::query!(
            "select follower_id from author_follower \
             where author_id = {viewer_id} and follower_id = {profile_id}"
        )
        .select_as::<i64>()
        .await?
        .is_empty();
        resource.insert("following".to_owned(), Value::from(following));
    }

    let mut body = Map::new();
    body.insert("profile".to_owned(), Value::Object(resource));

    Ok(Json(body).into_response())
}

/// `ProfileController::follow()`: `$profile->followers()->syncWithoutDetaching($viewer)` stores
/// the viewer as `author_id` and the profile as `follower_id`, then answers the profile followed.
pub async fn follow(
    Params(username): Params<String>,
    Authenticated(viewer): Authenticated<User>,
) -> laravel::Result<Response> {
    let Some(profile) = User::query()
        .filter(User::username.eq(username))
        .first()
        .await?
    else {
        return Ok(model_not_found());
    };

    let viewer_id = viewer.id;
    let profile_id = profile.id;
    db::query!(
        "insert into author_follower (author_id, follower_id) \
         select {viewer_id}, {profile_id} where not exists ( \
         select 1 from author_follower \
         where author_id = {viewer_id} and follower_id = {profile_id})"
    )
    .insert()
    .await?;

    let mut resource = Map::new();
    resource.insert("username".to_owned(), Value::from(profile.username));
    resource.insert("bio".to_owned(), Value::from(profile.bio));
    resource.insert("image".to_owned(), Value::from(profile.image));
    resource.insert("following".to_owned(), Value::from(true));

    let mut body = Map::new();
    body.insert("profile".to_owned(), Value::Object(resource));

    Ok(Json(body).into_response())
}

/// `ProfileController::unfollow()`: `$profile->followers()->detach($viewer)` removes the row with
/// the viewer as `author_id` and the profile as `follower_id`, then answers the profile unfollowed.
pub async fn unfollow(
    Params(username): Params<String>,
    Authenticated(viewer): Authenticated<User>,
) -> laravel::Result<Response> {
    let Some(profile) = User::query()
        .filter(User::username.eq(username))
        .first()
        .await?
    else {
        return Ok(model_not_found());
    };

    let viewer_id = viewer.id;
    let profile_id = profile.id;
    db::query!(
        "delete from author_follower \
         where author_id = {viewer_id} and follower_id = {profile_id}"
    )
    .delete()
    .await?;

    let mut resource = Map::new();
    resource.insert("username".to_owned(), Value::from(profile.username));
    resource.insert("bio".to_owned(), Value::from(profile.bio));
    resource.insert("image".to_owned(), Value::from(profile.image));
    resource.insert("following".to_owned(), Value::from(false));

    let mut body = Map::new();
    body.insert("profile".to_owned(), Value::Object(resource));

    Ok(Json(body).into_response())
}

fn model_not_found() -> Response {
    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from("Resource not found."));

    (StatusCode::NOT_FOUND, Json(body)).into_response()
}
