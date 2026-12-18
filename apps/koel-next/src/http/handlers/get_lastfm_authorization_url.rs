use laravel::http::StatusCode;
use laravel::prelude::*;

use crate::http::guards;

/// `GetLastfmAuthorizationUrlController` behind `auth`. A guest gets Koel's `Handler` 401 first;
/// for a signed-in user, `LastfmService::enabled()` is false because koel-next has no
/// `koel.services.lastfm` key and secret, so `abort_unless` raises the 501 before any connect
/// state is cached, and Laravel renders it as its non-debug JSON, pretty-printed.
pub async fn show(request: Request) -> laravel::Result<Response> {
    if guards::user_id(&request).await?.is_none() {
        return Ok(
            (StatusCode::UNAUTHORIZED, "{\"error\":\"Unauthenticated.\"}")
                .with_header("content-type", "application/json"),
        );
    }

    Ok((
        StatusCode::NOT_IMPLEMENTED,
        "{\n    \"message\": \"Koel is not configured to use with Last.fm yet.\"\n}",
    )
        .with_header("content-type", "application/json"))
}
