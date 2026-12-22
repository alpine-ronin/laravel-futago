use laravel::db;
use laravel::http::NoContent;
use laravel::prelude::*;
use sha2::{Digest, Sha256};

use crate::http::guards;

/// `LogoutController`, a public route: always an empty 204, whether the bearer token exists or
/// not. `rescue()` reports a failed deletion without failing the request.
pub async fn destroy(request: Request) -> laravel::Result<Response> {
    // PHP's `throttle` middleware resolves the user outside `rescue()`, so a token whose id part
    // is not an integer fails the request.
    guards::user_id(&request).await?;

    // `Request::bearerToken()` stops at the first comma.
    let token = request
        .bearer_token()
        .and_then(|token| token.split(',').next());
    if let Some(token) = token
        && let Err(error) = delete_composite_token(token).await
    {
        laravel::report(error);
    }

    Ok(NoContent.into_response())
}

/// `TokenManager::deleteCompositionToken()`: the API token and the audio token created with it.
async fn delete_composite_token(api_token: &str) -> laravel::Result<()> {
    let cache_key = format!("app.composite-tokens.{api_token}");
    let audio_token = laravel::cache::get::<String>(&cache_key).await?;

    if let Some(audio_token) = audio_token.filter(|token| !token.is_empty()) {
        delete_token(&audio_token).await?;
        laravel::cache::forget(&cache_key).await?;
    }

    delete_token(api_token).await
}

/// `PersonalAccessToken::findToken($plainTextToken)?->delete()`.
async fn delete_token(token: &str) -> laravel::Result<()> {
    match token.split_once('|') {
        Some((id, plain_text)) => {
            let id: i64 = id.trim().parse().map_err(|_| {
                laravel::Error::msg("the id part of a personal access token is not an integer")
            })?;
            let hash = hex::encode(Sha256::digest(plain_text.as_bytes()));
            db::query!("DELETE FROM personal_access_tokens WHERE id = {id} AND token = {hash}")
                .delete()
                .await?;
        }
        None => {
            let hash = hex::encode(Sha256::digest(token.as_bytes()));
            db::query!("DELETE FROM personal_access_tokens WHERE token = {hash}")
                .delete()
                .await?;
        }
    }

    Ok(())
}
