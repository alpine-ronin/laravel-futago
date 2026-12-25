use std::time::Duration;

use futago_laravel::php_response::PhpJson;
use laravel::db;
use laravel::http::StatusCode;
use laravel::prelude::*;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::http::guards;

/// `PasskeyService::CEREMONY_TTL_SECONDS`.
const CEREMONY_TTL: Duration = Duration::from_secs(300);
/// The `passkeys.timeout` default of `laravel/passkeys`.
const TIMEOUT_MILLISECONDS: i64 = 60_000;
const BASE64_URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// `Passkey\LoginOptionsController`, a public route: `PasskeyService::generateLoginOptions()`,
/// whose options are also kept in the cache for `login::store` under the login token.
pub async fn show(request: Request) -> laravel::Result<Response> {
    // PHP's `throttle` middleware resolves the user, so a bearer token whose id part is not an
    // integer fails the request.
    guards::user_id(&request).await?;

    let options = object([
        ("challenge", Value::from(base64_url_encode(&challenge()))),
        ("timeout", Value::from(TIMEOUT_MILLISECONDS)),
        ("rpId", Value::from(relying_party_id())),
        // Without a user, the browser offers the passkeys it knows for the site.
        ("allowCredentials", Value::Array(Vec::new())),
        ("userVerification", Value::from("required")),
    ]);
    let login_token = laravel::str::random(32);

    laravel::cache::put(
        &login_options_cache_key(&login_token).await?,
        &options,
        CEREMONY_TTL,
    )
    .await?;

    let body = object([
        ("options", options),
        ("login_token", Value::from(login_token)),
    ]);
    Ok(PhpJson(StatusCode::OK, body).into_response())
}

/// `cache_key('passkey login options', $loginToken)`, the key `login::store` reads: an MD5
/// PostgreSQL computes.
async fn login_options_cache_key(login_token: &str) -> laravel::Result<String> {
    let plain_key = format!("koel-hash:passkey login options.{login_token}");
    db::query!("SELECT md5({plain_key})")
        .select_one_as::<String>()
        .await?
        .ok_or_else(|| laravel::Error::msg("PostgreSQL computed no MD5"))
}

/// `random_bytes(32)`: the SHA-256 of 64 random alphanumeric characters (about 380 bits).
fn challenge() -> [u8; 32] {
    Sha256::digest(laravel::str::random(64).as_bytes()).into()
}

/// `Passkeys::relyingPartyId()`: the host of `APP_URL`, as `parse_url(config('app.url'),
/// PHP_URL_HOST)` reads it.
fn relying_party_id() -> String {
    let url = &laravel::config().app.url;
    let authority = url.split_once("://").map_or(url.as_str(), |(_, rest)| rest);
    let authority = authority.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    if host.starts_with('[') {
        return host
            .split_inclusive(']')
            .next()
            .unwrap_or_default()
            .to_owned();
    }
    host.split(':').next().unwrap_or_default().to_owned()
}

/// `Base64UrlSafe::encodeUnpadded()`.
fn base64_url_encode(bytes: &[u8]) -> String {
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let triple = chunk.iter().enumerate().fold(0u32, |acc, (index, byte)| {
            acc | (u32::from(*byte) << (16 - 8 * index))
        });
        for index in 0..=chunk.len() {
            let sextet = (triple >> (18 - 6 * index)) & 0x3f;
            encoded.push(char::from(BASE64_URL[sextet as usize]));
        }
    }
    encoded
}

fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Object(Map::from_iter(
        fields.map(|(key, value)| (key.to_owned(), value)),
    ))
}
