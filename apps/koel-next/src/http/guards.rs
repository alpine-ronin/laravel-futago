//! Koel's default `api` guard: Sanctum 4 with no stateful guard and no expiration, the token
//! read by `AuthServiceProvider`'s `getAccessTokenFromRequestUsing` callback, and Koel's
//! `PersonalAccessToken` model, which skips a save that only refreshes a recent `last_used_at`.

use laravel::db;
use laravel::prelude::*;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// `config('auth.providers.users.model')`; Koel's morph map leaves `User` out, so tokens carry
/// the class name.
const USER_MODEL: &str = "App\\Models\\User";

/// The signed-in user's id, or `None` for a guest: Sanctum's `Guard::__invoke()` on the request's
/// bearer token. Valid tokens get their `last_used_at` refreshed, as PHP does.
///
/// Koel also reads the token from the `api_token` or `t` query parameter on the `song.play`,
/// `radio.stream`, `songs.download` and `iTunes.viewSong` routes; this function does not.
///
/// # Errors
///
/// Fails when the database does, or when the token's id part is not an integer, which makes
/// PostgreSQL refuse PHP's `find($id)`.
pub async fn user_id(request: &Request) -> laravel::Result<Option<i64>> {
    let Some(token) = bearer_token(request).filter(|token| !php_empty(token)) else {
        return Ok(None);
    };
    let Some(access_token) = find_token(token).await? else {
        return Ok(None);
    };

    let now = laravel::now().timestamp().as_microsecond();
    if access_token
        .expires_at
        .is_some_and(|expires_at| i128::from(expires_at) * 1_000_000 < i128::from(now))
        || access_token.tokenable_type != USER_MODEL
    {
        return Ok(None);
    }
    let user_id = access_token.tokenable_id;
    let user_exists = db::query!("SELECT id::bigint FROM users WHERE id = {user_id}")
        .select_one_as::<i64>()
        .await?
        .is_some();
    if !user_exists {
        return Ok(None);
    }

    let recently_used = access_token.last_used_at.is_some_and(|last_used_at| {
        i128::from(last_used_at) * 1_000_000 > i128::from(now) - 60_000_000
    });
    if !recently_used {
        let (id, seconds) = (access_token.id, now.div_euclid(1_000_000));
        db::query!(
            "UPDATE personal_access_tokens \
             SET last_used_at = to_timestamp({seconds}) AT TIME ZONE 'UTC', \
             updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' WHERE id = {id}"
        )
        .update()
        .await?;
    }

    Ok(Some(user_id))
}

#[derive(db::FromRow)]
struct AccessToken {
    id: i64,
    tokenable_type: String,
    tokenable_id: i64,
    token: String,
    expires_at: Option<i64>,
    last_used_at: Option<i64>,
}

/// `PersonalAccessToken::findToken()`: `<id>|<plain text>` by id then `hash_equals`, any other
/// token by its hash.
async fn find_token(token: &str) -> laravel::Result<Option<AccessToken>> {
    let Some((id, plain_text)) = token.split_once('|') else {
        let hash = sha256_hex(token);
        return db::query!(
            "SELECT id, tokenable_type, tokenable_id::bigint AS tokenable_id, token, \
             extract(epoch FROM expires_at)::bigint AS expires_at, \
             extract(epoch FROM last_used_at)::bigint AS last_used_at \
             FROM personal_access_tokens WHERE token = {hash} LIMIT 1"
        )
        .select_one_as::<AccessToken>()
        .await;
    };

    let id: i64 = id.trim().parse().map_err(|_| {
        laravel::Error::msg(format!(
            "invalid input syntax for type bigint: \"{id}\" (personal_access_tokens.id)"
        ))
    })?;
    let found = db::query!(
        "SELECT id, tokenable_type, tokenable_id::bigint AS tokenable_id, token, \
             extract(epoch FROM expires_at)::bigint AS expires_at, \
             extract(epoch FROM last_used_at)::bigint AS last_used_at \
             FROM personal_access_tokens WHERE id = {id}"
    )
    .select_one_as::<AccessToken>()
    .await?;

    let hash = sha256_hex(plain_text);
    Ok(found
        .filter(|access_token| bool::from(access_token.token.as_bytes().ct_eq(hash.as_bytes()))))
}

/// `Request::bearerToken()`: what follows the last `Bearer ` (any case) of the `Authorization`
/// header, up to the first comma.
fn bearer_token(request: &Request) -> Option<&str> {
    let header = request.header("authorization")?;
    let position = header.to_ascii_lowercase().rfind("bearer ")?;
    let token = &header[position + "bearer ".len()..];

    Some(token.split_once(',').map_or(token, |(token, _)| token))
}

fn sha256_hex(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

/// PHP's `empty()` on a string.
fn php_empty(value: &str) -> bool {
    value.is_empty() || value == "0"
}
