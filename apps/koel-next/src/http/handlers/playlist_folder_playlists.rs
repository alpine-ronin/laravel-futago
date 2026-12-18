use laravel::db;
use laravel::http::StatusCode;
use laravel::prelude::*;

use crate::http::guards;

/// `Route::apiResource('playlist-folders.playlists', PlaylistFolderPlaylistController::class)`
/// behind `auth`: Koel's `Handler` answers a guest with its own body, and a signed-in user
/// reaches `index`, a method `PlaylistFolderPlaylistController` lacks, so Laravel renders the
/// error as its non-debug JSON, pretty-printed, whether the folder exists or not.
pub async fn index(request: Request) -> laravel::Result<Response> {
    missing_controller_method(request).await
}

/// Same resource route as `index`: `show` is missing from `PlaylistFolderPlaylistController`
/// too, so neither the folder nor the playlist is ever resolved.
pub async fn show(request: Request) -> laravel::Result<Response> {
    missing_controller_method(request).await
}

async fn missing_controller_method(request: Request) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };
    let signed_in = db::query!("SELECT id::bigint FROM users WHERE id = {user_id}")
        .select_one_as::<i64>()
        .await?
        .is_some();
    if !signed_in {
        return Ok(unauthenticated());
    }

    Ok((
        StatusCode::INTERNAL_SERVER_ERROR,
        "{\n    \"message\": \"Server Error\"\n}",
    )
        .with_header("content-type", "application/json"))
}

fn unauthenticated() -> Response {
    (StatusCode::UNAUTHORIZED, r#"{"error":"Unauthenticated."}"#)
        .with_header("content-type", "application/json")
}
