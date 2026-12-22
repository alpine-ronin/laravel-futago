use laravel::config::Section;
use laravel::db::{self, col};
use laravel::http::{NoContent, StatusCode};
use laravel::prelude::*;
use sha2::{Digest, Sha256};

use super::profile::unauthenticated;
use super::remote::KoelGlobals;
use crate::http::guards;
use crate::models::user;

/// `LogOutOtherSessionsController`: `auth` answers a guest before `#[DisabledInDemo]` refuses
/// everyone but admins.
pub async fn destroy(koel: Section<KoelGlobals>, request: Request) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };
    if koel.demo && user::role(user_id).await? != "admin" {
        return Ok((
            StatusCode::FORBIDDEN,
            "{\n    \"message\": \"This action is disabled in demo mode.\"\n}",
        )
            .with_header("content-type", "application/json"));
    }

    let Some(token) = bearer_token(&request) else {
        return Ok(unauthenticated());
    };
    destroy_other_sessions(user_id, token).await?;

    Ok(NoContent.into_response())
}

/// `TokenManager::destroyOtherSessions()`: every token of the user except the API token in use and
/// the audio token created with it.
async fn destroy_other_sessions(user_id: i64, api_token: &str) -> laravel::Result<()> {
    let cache_key = format!("app.composite-tokens.{api_token}");
    let audio_token = laravel::cache::get::<String>(&cache_key).await?;

    let mut current_ids = Vec::with_capacity(2);
    current_ids.extend(find_token_id(api_token).await?);
    if let Some(audio_token) = audio_token.filter(|token| !token.is_empty() && token != "0") {
        current_ids.extend(find_token_id(&audio_token).await?);
    }

    db::table("personal_access_tokens")
        .filter(
            col("tokenable_type").eq("App\\Models\\User")
                & col("tokenable_id").eq(user_id)
                & col("id").is_not_in(&current_ids),
        )
        .delete()
        .await?;

    Ok(())
}

/// `PersonalAccessToken::findToken($plainTextToken)?->getKey()`.
async fn find_token_id(token: &str) -> laravel::Result<Option<i64>> {
    let Some((id, plain_text)) = token.split_once('|') else {
        let hash = hex::encode(Sha256::digest(token.as_bytes()));
        return db::query!("SELECT id FROM personal_access_tokens WHERE token = {hash} LIMIT 1")
            .select_one_as::<i64>()
            .await;
    };

    let id: i64 = id.trim().parse().map_err(|_| {
        laravel::Error::msg("the id part of a personal access token is not an integer")
    })?;
    let hash = hex::encode(Sha256::digest(plain_text.as_bytes()));
    db::query!("SELECT id FROM personal_access_tokens WHERE id = {id} AND token = {hash}")
        .select_one_as::<i64>()
        .await
}

/// PHP's `Request::bearerToken()`, read as `guards::user_id()` does. The framework's
/// `bearer_token()` refuses some headers the guard accepts, and a token read differently here
/// would delete the session in use.
fn bearer_token(request: &Request) -> Option<&str> {
    let header = request.header("authorization")?;
    let position = header.to_ascii_lowercase().rfind("bearer ")?;

    header[position + "bearer ".len()..].split(',').next()
}
