use std::time::Duration;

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

#[derive(db::FromRow)]
struct Passkey {
    credential_id: String,
}

/// `ConfirmationOptionsController`: `PasskeyService::generateConfirmationOptions($user)` behind
/// `auth`, the `PublicKeyCredentialRequestOptions` of `GenerateVerificationOptions` as
/// `WebAuthn::toBrowserArray()` gives them, also kept in the cache for the confirmation.
pub async fn show(request: Request) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    let passkeys = db::query!("SELECT credential_id FROM passkeys WHERE user_id = {user_id}")
        .select_as::<Passkey>()
        .await?;
    let allow_credentials = passkeys
        .iter()
        .map(|passkey| credential_descriptor(&passkey.credential_id))
        .collect::<laravel::Result<Vec<_>>>()?;

    let mut options = Map::new();
    for (key, value) in [
        ("challenge", Value::from(base64_url_encode(&challenge()))),
        ("timeout", Value::from(TIMEOUT_MILLISECONDS)),
        ("rpId", Value::from(relying_party_id())),
        ("allowCredentials", Value::Array(allow_credentials)),
        ("userVerification", Value::from("required")),
    ] {
        options.insert(key.to_owned(), value);
    }
    let options = Value::Object(options);

    laravel::cache::put(
        &format!("passkey confirmation options.{user_id}"),
        &options,
        CEREMONY_TTL,
    )
    .await?;

    Ok(PhpJson(StatusCode::OK, options).into_response())
}

/// Koel's `Handler` answer to a guest on an `auth` route.
fn unauthenticated() -> Response {
    let mut body = Map::new();
    body.insert("error".to_owned(), Value::from("Unauthenticated."));
    PhpJson(StatusCode::UNAUTHORIZED, Value::Object(body)).into_response()
}

/// A Laravel `JsonResponse`. Every string here is ASCII without `/`, which `json_encode` and
/// `serde_json` write alike.
struct PhpJson(StatusCode, Value);

impl IntoResponse for PhpJson {
    fn into_response(self) -> Response {
        (self.0, self.1.to_string()).with_header("content-type", "application/json")
    }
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

/// `PublicKeyCredentialDescriptorNormalizer` of a descriptor made from
/// `Base64UrlSafe::decodeNoPadding($passkey->credential_id)`, which throws on padding or a
/// character outside the alphabet.
fn credential_descriptor(credential_id: &str) -> laravel::Result<Value> {
    let id = base64_url_decode(credential_id)
        .ok_or_else(|| laravel::Error::msg("a passkey credential_id is not unpadded base64url"))?;
    let mut descriptor = Map::new();
    descriptor.insert("type".to_owned(), Value::from("public-key"));
    descriptor.insert("id".to_owned(), Value::from(base64_url_encode(&id)));
    Ok(Value::Object(descriptor))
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

/// `Base64UrlSafe::decodeNoPadding()`: `None` for padding, a character outside the alphabet or
/// a length no encoding has.
fn base64_url_decode(encoded: &str) -> Option<Vec<u8>> {
    if encoded.len() % 4 == 1 {
        return None;
    }
    let mut bytes = Vec::with_capacity(encoded.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0;
    for character in encoded.bytes() {
        let sextet = BASE64_URL.iter().position(|&symbol| symbol == character)?;
        buffer = (buffer << 6) | sextet as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(bytes)
}
