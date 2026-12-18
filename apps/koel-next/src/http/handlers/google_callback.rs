use laravel::http::StatusCode;
use laravel::prelude::*;

/// `GoogleCallbackController` is `#[RequiresPlus]`: on the community license
/// `RestrictPlusFeatures` calls `abort(404)` before the controller runs, for a guest or a signed-in
/// user alike, so Socialite never reads the callback and no user is created or signed in. Laravel
/// renders the empty-message 404 as its non-debug JSON, pretty-printed.
pub async fn show() -> Response {
    (StatusCode::NOT_FOUND, "{\n    \"message\": \"\"\n}")
        .with_header("content-type", "application/json")
}
