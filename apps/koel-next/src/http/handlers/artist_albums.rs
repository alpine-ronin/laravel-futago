use futago_laravel::identity;
use laravel::http::StatusCode;
use laravel::prelude::*;

/// `Route::apiResource('artists.albums', ArtistAlbumController::class)` behind `auth`: Koel's
/// `Handler` answers a guest with its own body, and a signed-in user reaches `show`, a method
/// `ArtistAlbumController` lacks, so Laravel renders the error as its non-debug JSON, pretty-printed.
pub async fn show(request: Request) -> Response {
    let (status, body) = if identity::user_id(&request).is_ok() {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "{\n    \"message\": \"Server Error\"\n}",
        )
    } else {
        (StatusCode::UNAUTHORIZED, r#"{"error":"Unauthenticated."}"#)
    };

    (status, body).with_header("content-type", "application/json")
}
