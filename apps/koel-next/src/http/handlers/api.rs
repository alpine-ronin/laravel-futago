use laravel::http::StatusCode;
use laravel::prelude::*;

use crate::http::guards;

/// `Route::get('ping', static fn () => null)`: Laravel answers a `null` return with an empty
/// `200` whose content type is HTML.
pub async fn show() -> Response {
    "".with_header("content-type", "text/html; charset=utf-8")
}

/// `Route::apiResource('songs', SongController::class)` behind `auth`: Koel's `Handler` answers a
/// guest with its own body, and a signed-in user reaches `store`, a method `SongController` lacks,
/// so Laravel renders the error as its non-debug JSON, pretty-printed.
pub async fn store(request: Request) -> laravel::Result<Response> {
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
