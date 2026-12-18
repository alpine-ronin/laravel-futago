use laravel::http::StatusCode;
use laravel::prelude::*;

use crate::http::guards;

/// `FetchSubfoldersController::__invoke` behind `auth`. A guest gets Koel's `Handler` 401 first;
/// for a signed-in user, the controller is `#[RequiresPlus]`, so on the community license
/// `RestrictPlusFeatures` calls `abort(404)` before `FolderRepository` or `MediaBrowser` run, and
/// Laravel renders the empty-message 404 as its non-debug JSON, pretty-printed.
pub async fn index(request: Request) -> laravel::Result<Response> {
    if guards::user_id(&request).await?.is_none() {
        return Ok(
            (StatusCode::UNAUTHORIZED, "{\"error\":\"Unauthenticated.\"}")
                .with_header("content-type", "application/json"),
        );
    }

    Ok((StatusCode::NOT_FOUND, "{\n    \"message\": \"\"\n}")
        .with_header("content-type", "application/json"))
}
