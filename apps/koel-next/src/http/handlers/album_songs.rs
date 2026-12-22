use laravel::http::StatusCode;
use laravel::prelude::*;

use crate::http::guards;

/// `Route::apiResource('albums.songs', AlbumSongController::class)` behind `auth`: Koel's
/// `Handler` answers a guest with its own body, and a signed-in user reaches `show`, a method
/// `AlbumSongController` lacks, so Laravel renders the error as its non-debug JSON, pretty-printed.
pub async fn show(request: Request) -> laravel::Result<Response> {
    let (status, body) = if guards::user_id(&request).await?.is_some() {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "{\n    \"message\": \"Server Error\"\n}",
        )
    } else {
        (StatusCode::UNAUTHORIZED, r#"{"error":"Unauthenticated."}"#)
    };

    Ok((status, body).with_header("content-type", "application/json"))
}

/// `store` is missing from `AlbumSongController` too, so it answers exactly like `show`.
pub async fn store(request: Request) -> laravel::Result<Response> {
    show(request).await
}

/// `destroy` is missing from `AlbumSongController` too, so it answers exactly like `show`.
pub async fn destroy(request: Request) -> laravel::Result<Response> {
    show(request).await
}
