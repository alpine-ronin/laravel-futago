use laravel::http::StatusCode;
use laravel::prelude::*;

/// `AuthorizeDropboxController` is `#[RequiresPlus]`: on the community license
/// `RestrictPlusFeatures` calls `abort(404)` before the controller runs, for a guest or a signed-in
/// user alike, so the Dropbox redirect is never built and Laravel renders the empty-message 404 as
/// its non-debug JSON, pretty-printed.
pub async fn show() -> Response {
    (StatusCode::NOT_FOUND, "{\n    \"message\": \"\"\n}")
        .with_header("content-type", "application/json")
}
