use laravel::prelude::*;

/// `Route::get('ping', static fn () => null)`: Laravel answers a `null` return with an empty
/// `200` whose content type is HTML.
pub async fn show() -> Response {
    "".with_header("content-type", "text/html; charset=utf-8")
}
