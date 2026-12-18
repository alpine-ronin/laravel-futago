use futago_laravel::identity;
use laravel::db;
use laravel::http::StatusCode;
use laravel::prelude::*;

/// `Route::apiResource('playlist-folders.playlists', PlaylistFolderPlaylistController::class)`
/// behind `auth`: Koel's `Handler` answers a guest with its own body, and a signed-in user
/// reaches `index`, a method `PlaylistFolderPlaylistController` lacks, so Laravel renders the
/// error as its non-debug JSON, pretty-printed, whether the folder exists or not.
pub async fn index(request: Request) -> laravel::Result<Response> {
    let Ok(user_id) = identity::user_id(&request) else {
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
