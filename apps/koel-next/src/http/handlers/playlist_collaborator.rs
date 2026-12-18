use laravel::db;
use laravel::http::StatusCode;
use laravel::prelude::*;
use serde_json::Value;

use crate::http::guards;

/// `PlaylistCollaboratorController::index` behind `auth`. A guest gets Koel's `Handler` 401
/// first; for a signed-in user, `SubstituteBindings` resolves `{playlist}` by `id`, so a missing
/// playlist gets the `ModelNotFoundException` 404. The controller is `#[RequiresPlus]`, so on the
/// community license `RestrictPlusFeatures` then calls `abort(404)` before `authorize('collaborate')`
/// and `PlaylistCollaborationService::getCollaborators` run.
pub async fn index(request: Request) -> laravel::Result<Response> {
    if guards::user_id(&request).await?.is_none() {
        return Ok(
            (StatusCode::UNAUTHORIZED, "{\"error\":\"Unauthenticated.\"}")
                .with_header("content-type", "application/json"),
        );
    }

    let playlist_id = request.route("playlist").unwrap_or_default().to_owned();
    let playlist_exists = db::query!("SELECT id FROM playlists WHERE id = {playlist_id}")
        .select_one_as::<String>()
        .await?
        .is_some();
    let message = if playlist_exists {
        String::new()
    } else {
        format!("No query results for model [App\\Models\\Playlist] {playlist_id}")
    };

    Ok((StatusCode::NOT_FOUND, exception_json(&message))
        .with_header("content-type", "application/json"))
}

/// Laravel's non-debug exception JSON: `JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES |
/// JSON_UNESCAPED_UNICODE`, which `futago_laravel::json_api::model_not_found`'s compact body
/// does not match byte for byte.
fn exception_json(message: &str) -> String {
    format!("{{\n    \"message\": {}\n}}", Value::from(message))
}
