use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::time::Duration;

use futago_laravel::legacy_rate_limiter::sha1_hex;
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php;
use futago_laravel::php_response::PhpJson;
use laravel::db;
use laravel::http::StatusCode;
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::unauthenticated;
use crate::http::guards;

/// How long a one-time token lives, in seconds.
const TOKEN_SECONDS: u32 = 10 * 60;

/// `GetOneTimeTokenController` behind `auth`: a token `login_with_one_time_token::store` trades for
/// a session of the signed-in user.
pub async fn show(request: Request) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    let token = generate_one_time_token(user_id).await?;
    let body = Map::from_iter([("token".to_owned(), Value::from(token))]);
    Ok(PhpJson(StatusCode::OK, Value::Object(body)).into_response())
}

/// `AuthenticationService::generateOneTimeToken()`. As long as the PHP app is there, the token goes
/// to its file cache, where both apps' `/me/otp` read it; without it, to this app's cache.
async fn generate_one_time_token(user_id: i64) -> laravel::Result<String> {
    let token = laravel::str::random(24);
    let plain_key = format!("koel-hash:one-time token.{token}");
    let key = db::query!("SELECT md5({plain_key})")
        .select_one_as::<String>()
        .await?
        .ok_or_else(|| laravel::Error::msg("PostgreSQL computed no MD5"))?;

    match legacy_session::config() {
        Some(config) => {
            let encrypted = config.encrypt(&php::serialize(&php::Value::Int(user_id)));
            let expiry = laravel::now().timestamp().as_second() + i64::from(TOKEN_SECONDS);
            legacy_cache_put(config, &key, &encrypted, expiry)?;
        }
        None => {
            let encrypted = laravel::crypt::encrypt(user_id)?;
            let lifetime = Duration::from_secs(u64::from(TOKEN_SECONDS));
            laravel::cache::put(&key, &encrypted, lifetime).await?;
        }
    }

    Ok(token)
}

/// `Cache::put()` of a string on the PHP app's `file` store: the 10-digit expiry, then the
/// serialized value.
fn legacy_cache_put(config: &LegacyConfig, key: &str, value: &str, expiry: i64) -> io::Result<()> {
    let hash = sha1_hex(key);
    let directory = config.cache().join(&hash[..2]).join(&hash[2..4]);
    fs::create_dir_all(&directory)?;

    let mut contents = format!("{expiry:010}").into_bytes();
    contents.extend(php::serialize(&php::Value::from(value)));

    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(&hash))?;
    file.lock()?;
    file.set_len(0)?;
    file.write_all(&contents)
}
