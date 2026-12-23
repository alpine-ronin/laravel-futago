use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::time::Duration;

use futago_laravel::cast::php_number_string;
use futago_laravel::form_request::wrapped_input;
use futago_laravel::legacy_rate_limiter::{RateLimiter, sha1_hex};
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php;
use laravel::db;
use laravel::http::StatusCode;
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::{php_json_response, unauthenticated};
use crate::http::guards;
use crate::models::user as users;

/// `Cache::forever()`, which laravel-rust's cache lacks: ten years.
const FOREVER: Duration = Duration::from_secs(10 * 365 * 24 * 60 * 60);

/// `LoginWithOneTimeTokenController`, a public route: `loginViaOneTimeToken()` consumes the token
/// before it looks its user up, so a token whose user can't log in is spent too.
pub async fn store(request: Request) -> laravel::Result<Response> {
    // PHP's `throttle` middleware resolves the user, so a bearer token whose id part is not an
    // integer fails the request.
    guards::user_id(&request).await?;

    let Some(token) = token_input(&request) else {
        return Ok(exception_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Server Error",
        ));
    };
    let Some(user_id) = consume_one_time_token(&token).await? else {
        return Ok(exception_response(
            StatusCode::UNAUTHORIZED,
            "Invalid credentials",
        ));
    };
    let Some(is_pending_deletion) = users::is_pending_deletion(user_id).await? else {
        return Ok(exception_response(
            StatusCode::NOT_FOUND,
            &format!("No query results for model [App\\Models\\User] {user_id}"),
        ));
    };
    if is_pending_deletion {
        return Ok(unauthenticated());
    }

    let api_token = users::create_token(user_id, r#"["*"]"#).await?;
    let audio_token = users::create_token(user_id, r#"["audio"]"#).await?;
    remember_audio_token(&api_token, &audio_token).await?;

    let body = Map::from_iter([
        ("token".to_owned(), Value::from(api_token)),
        ("audio-token".to_owned(), Value::from(audio_token)),
    ]);
    Ok(php_json_response(StatusCode::OK, &Value::Object(body)))
}

/// `(string) $request->input('token')`, `None` for an array, whose conversion PHP refuses.
fn token_input(request: &Request) -> Option<String> {
    if token_is_array(request) {
        return None;
    }

    Some(match wrapped_input(request, "token").remove("0") {
        Some(Value::String(token)) => token,
        Some(Value::Number(token)) => php_number_string(&token),
        Some(Value::Bool(true)) => "1".to_owned(),
        _ => String::new(),
    })
}

/// Whether `token` is an array, which `Arr::wrap()` makes look like a lone string: a JSON body's
/// array or object, or a `token[…]` name in a form body or the query string. The body's wins.
fn token_is_array(request: &Request) -> bool {
    let body = request
        .content()
        .map(|bytes| bytes.as_ref())
        .unwrap_or_default();
    if let Ok(Value::Object(fields)) = serde_json::from_slice::<Value>(body)
        && let Some(token) = fields.get("token")
    {
        return token.is_array() || token.is_object();
    }

    let query = request.uri().query().unwrap_or_default();
    [String::from_utf8_lossy(body).as_ref(), query]
        .into_iter()
        .find_map(last_token_is_array)
        .unwrap_or(false)
}

/// Whether the last `token` of URL-encoded input is a `token[…]`, `None` when it has no `token`.
fn last_token_is_array(input: &str) -> Option<bool> {
    input.rsplit('&').find_map(|pair| {
        let name = pair.split('=').next().unwrap_or_default();
        let name = name.replace("%5B", "[").replace("%5b", "[");
        match name.strip_prefix("token")? {
            "" => Some(false),
            rest => rest.starts_with('[').then_some(true),
        }
    })
}

/// The id of the user the token logs in, forgetting the token; `None` for an unknown, expired or
/// unreadable one. As long as the PHP app is there, it issues the tokens and keeps them in its
/// file cache; without it, they are in this app's cache.
async fn consume_one_time_token(token: &str) -> laravel::Result<Option<i64>> {
    let key = one_time_token_cache_key(token).await?;

    let Some(config) = legacy_session::config() else {
        let user_id = laravel::cache::get::<String>(&key)
            .await?
            .and_then(|encrypted| laravel::crypt::decrypt::<i64>(&encrypted).ok());
        if user_id.is_some() {
            laravel::cache::forget(&key).await?;
        }
        return Ok(user_id);
    };

    let user_id = legacy_cached_string(config, &key)?
        .and_then(|encrypted| config.decrypt(&encrypted))
        .and_then(|serialized| match php::unserialize(&serialized) {
            Ok(php::Value::Int(user_id)) => Some(user_id),
            _ => None,
        });
    if user_id.is_some() {
        RateLimiter::new(config).clear(&key)?;
    }
    Ok(user_id)
}

/// `cache_key('one-time token', $token)`, an MD5 PostgreSQL computes. The text goes as hex: any
/// token may be sent, and PostgreSQL refuses a NUL in a string.
async fn one_time_token_cache_key(token: &str) -> laravel::Result<String> {
    let plain_key = hex::encode(format!("koel-hash:one-time token.{token}"));
    db::query!("SELECT md5(decode({plain_key}, 'hex'))")
        .select_one_as::<String>()
        .await?
        .ok_or_else(|| laravel::Error::msg("PostgreSQL computed no MD5"))
}

/// `Cache::forever("app.composite-tokens.$apiToken", $audioToken)`, in this app's cache for its
/// logout routes, and in the PHP app's for the password change it still serves.
async fn remember_audio_token(api_token: &str, audio_token: &str) -> laravel::Result<()> {
    let key = format!("app.composite-tokens.{api_token}");
    laravel::cache::put(&key, audio_token, FOREVER).await?;

    if let Some(config) = legacy_session::config()
        && let Err(error) = legacy_cache_forever(config, &key, audio_token)
    {
        laravel::report(error);
    }

    Ok(())
}

fn legacy_cache_path(config: &LegacyConfig, key: &str) -> PathBuf {
    let hash = sha1_hex(key);
    config
        .cache()
        .join(&hash[..2])
        .join(&hash[2..4])
        .join(&hash)
}

/// `Cache::get($key)` on the PHP app's `file` store, for a string: 10 digits of expiry, then the
/// serialized value.
fn legacy_cached_string(config: &LegacyConfig, key: &str) -> laravel::Result<Option<String>> {
    let contents = match fs::read(legacy_cache_path(config, key)) {
        Ok(contents) => contents,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };

    let Some((expiry, value)) = contents.split_at_checked(10) else {
        return Ok(None);
    };
    let is_fresh = std::str::from_utf8(expiry)
        .ok()
        .and_then(|expiry| expiry.parse::<i64>().ok())
        .is_some_and(|expiry| laravel::now().timestamp().as_second() < expiry);
    if !is_fresh {
        return Ok(None);
    }

    Ok(php::unserialize(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned)))
}

/// `Cache::forever()` on the PHP app's `file` store: the furthest 10-digit expiry, then the
/// serialized value.
fn legacy_cache_forever(config: &LegacyConfig, key: &str, value: &str) -> io::Result<()> {
    let path = legacy_cache_path(config, key);
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)?;
    }

    let mut contents = b"9999999999".to_vec();
    contents.extend(php::serialize(&php::Value::from(value)));

    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    file.lock()?;
    file.set_len(0)?;
    file.write_all(&contents)
}

/// Laravel's non-debug exception JSON, pretty-printed: `json_api::model_not_found`'s compact body
/// does not match it byte for byte.
fn exception_response(status: StatusCode, message: &str) -> Response {
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    (status, body).with_header("content-type", "application/json")
}
