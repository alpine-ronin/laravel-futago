use laravel::http::StatusCode;
use laravel::prelude::*;
use serde_json::Value;

use crate::http::guards;
use crate::models::theme;

/// `ThemeController::index` behind `auth`. A guest gets Koel's `Handler` 401 first; for a
/// signed-in user, the controller is `#[RequiresPlus]`, so on the community license
/// `RestrictPlusFeatures` calls `abort(404)` before `ThemeRepository::getAllByUser` runs, and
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

/// `ThemeController::destroy` behind `auth`. A guest gets Koel's `Handler` 401 first; for a
/// signed-in user, `SubstituteBindings` answers a missing theme with the `ModelNotFoundException`
/// 404. The controller is `#[RequiresPlus]`, so on the community license `RestrictPlusFeatures`
/// then calls `abort(404)` before `authorize('own')` and `ThemeService::deleteTheme` run: no theme
/// is ever deleted.
pub async fn destroy(request: Request) -> laravel::Result<Response> {
    if guards::user_id(&request).await?.is_none() {
        return Ok(
            (StatusCode::UNAUTHORIZED, "{\"error\":\"Unauthenticated.\"}")
                .with_header("content-type", "application/json"),
        );
    }

    let theme_id = request.route("theme").unwrap_or_default();
    let message = if theme::exists(theme_id).await? {
        String::new()
    } else {
        format!("No query results for model [App\\Models\\Theme] {theme_id}")
    };

    // Laravel's non-debug exception JSON is pretty-printed: `json_api::model_not_found`'s compact
    // body does not match it byte for byte.
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    Ok((StatusCode::NOT_FOUND, body).with_header("content-type", "application/json"))
}
