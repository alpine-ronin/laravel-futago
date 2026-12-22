use laravel::http::StatusCode;
use laravel::prelude::*;

use crate::http::guards;

/// `POST /api/artists` reaches `store`, which `ArtistController` lacks too: see [`destroy`].
pub async fn store(request: Request) -> laravel::Result<Response> {
    missing_action(request).await
}

/// `Route::apiResource('artists', ArtistController::class)` behind `auth`: Koel's `Handler`
/// answers a guest with its own body, and a signed-in user reaches `destroy`, a method
/// `ArtistController` lacks, so no artist is bound and Laravel renders the error as its non-debug
/// JSON, pretty-printed.
pub async fn destroy(request: Request) -> laravel::Result<Response> {
    missing_action(request).await
}

async fn missing_action(request: Request) -> laravel::Result<Response> {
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
