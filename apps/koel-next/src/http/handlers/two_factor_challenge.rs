use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::time::Duration;

use futago_laravel::form_request::wrapped_input;
use futago_laravel::legacy_rate_limiter::{RateLimiter, sha1_hex};
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php;
use laravel::db;
use laravel::http::StatusCode;
use laravel::prelude::*;
use serde_json::{Map, Value};
use subtle::ConstantTimeEq as _;

use super::profile::{php_json_response, php_truthy_str, unauthenticated};
use crate::http::guards;
use crate::models::user::{self as users, AuditContext, TwoFactor};

/// `Cache::forever()`, which laravel-rust's cache lacks: ten years.
const FOREVER: Duration = Duration::from_secs(10 * 365 * 24 * 60 * 60);

const BASE32_ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// The seconds a one-time password lasts.
const TOTP_PERIOD: i64 = 30;

/// The validated fields.
struct Challenge {
    login_token: String,
    code: String,
}

/// `TwoFactorChallengeController`, a public route: a wrong code leaves the login token usable, a
/// right one spends it, even when the user can't log in.
pub async fn store(request: Request) -> laravel::Result<Response> {
    // PHP's `throttle` middleware resolves the user, so a bearer token whose id part is not an
    // integer fails the request.
    let signed_in_id = guards::user_id(&request).await?;

    let challenge = match validated(&request) {
        Ok(challenge) => challenge,
        Err(errors) => return Ok(validation_failed(&errors)),
    };
    let cache_key = login_token_cache_key(&challenge.login_token).await?;
    let Some(user_id) = cached_user_id(&cache_key).await? else {
        return Ok(invalid_credentials());
    };
    let (Some(mut two_factor), Some(is_pending_deletion)) = (
        users::two_factor(user_id).await?,
        users::is_pending_deletion(user_id).await?,
    ) else {
        return Ok(exception_response(
            StatusCode::NOT_FOUND,
            &format!("No query results for model [App\\Models\\User] {user_id}"),
        ));
    };

    let audit = AuditContext {
        user_id: signed_in_id,
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    match verify(user_id, &mut two_factor, &challenge.code, &audit).await {
        Ok(true) => {}
        Ok(false) => return Ok(invalid_credentials()),
        Err(error) => {
            laravel::report(error);
            return Ok(exception_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Server Error",
            ));
        }
    }

    forget_login_token(&cache_key).await?;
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

/// `cache_key('two-factor login token', $loginToken)`, an MD5 PostgreSQL computes. The text goes as
/// hex: any token may be sent, and PostgreSQL refuses a NUL in a string.
async fn login_token_cache_key(login_token: &str) -> laravel::Result<String> {
    let plain_key = hex::encode(format!("koel-hash:two-factor login token.{login_token}"));
    db::query!("SELECT md5(decode({plain_key}, 'hex'))")
        .select_one_as::<String>()
        .await?
        .ok_or_else(|| laravel::Error::msg("PostgreSQL computed no MD5"))
}

/// `AuthenticationService::decryptUserIdFromCache()`, `None` for an unknown, expired or unreadable
/// login token. As long as the PHP app is there, the tokens are in its file cache; without it, in
/// this app's cache.
async fn cached_user_id(cache_key: &str) -> laravel::Result<Option<i64>> {
    let Some(config) = legacy_session::config() else {
        return Ok(laravel::cache::get::<String>(cache_key)
            .await?
            .and_then(|encrypted| laravel::crypt::decrypt::<i64>(&encrypted).ok()));
    };

    Ok(legacy_cached_string(config, cache_key)?
        .and_then(|encrypted| config.decrypt(&encrypted))
        .and_then(|serialized| match php::unserialize(&serialized) {
            Ok(php::Value::Int(user_id)) => Some(user_id),
            _ => None,
        }))
}

async fn forget_login_token(cache_key: &str) -> laravel::Result<()> {
    match legacy_session::config() {
        Some(config) => RateLimiter::new(config).clear(cache_key)?,
        None => {
            laravel::cache::forget(cache_key).await?;
        }
    }

    Ok(())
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

/// `TwoFactorAuthenticator::verify()`: a one-time password, or a recovery code, which is consumed
/// in a save of its own, with its own audit.
async fn verify(
    user_id: i64,
    two_factor: &mut TwoFactor,
    code: &str,
    audit: &AuditContext,
) -> laravel::Result<bool> {
    if let Some(secret) = two_factor.secret()?.filter(|secret| php_truthy_str(secret))
        && verify_totp(&secret, code, laravel::now().timestamp().as_second())?
    {
        return Ok(true);
    }

    let mut recovery_codes = two_factor.recovery_codes()?;
    let code = normalize_recovery_code(code);
    let Some(index) = recovery_codes
        .iter()
        .position(|stored| stored.as_str() == Some(code.as_str()))
    else {
        return Ok(false);
    };
    recovery_codes.remove(index);
    users::save_recovery_codes(user_id, two_factor, Value::Array(recovery_codes), audit).await?;
    Ok(true)
}

/// `TwoFactorAuthenticator::normalizeRecoveryCode()`, whose `\s` is ASCII only and includes the
/// vertical tab.
fn normalize_recovery_code(code: &str) -> String {
    let characters: Vec<char> = code
        .chars()
        .filter(|character| !matches!(character, ' ' | '\t'..='\r'))
        .collect();
    characters
        .chunks(4)
        .map(String::from_iter)
        .collect::<Vec<_>>()
        .join(" ")
}

/// `TwoFactorAuth::verifyCode()`: the current password, the previous or the next one. All three
/// are compared whichever matches, against timing attacks.
fn verify_totp(secret: &str, code: &str, timestamp: i64) -> laravel::Result<bool> {
    let key = base32_decode(secret)?;
    let slice = timestamp.div_euclid(TOTP_PERIOD);
    let is_valid = [slice - 1, slice, slice + 1]
        .into_iter()
        .map(|slice| totp(&key, slice).as_bytes().ct_eq(code.as_bytes()))
        .fold(subtle::Choice::from(0), |valid, matches| valid | matches);
    Ok(is_valid.into())
}

/// RFC 6238 with SHA-1 and 6 digits.
fn totp(key: &[u8], slice: i64) -> String {
    let hash = hmac_sha1(key, &slice.to_be_bytes());
    let offset = usize::from(hash[19] & 0x0f);
    let value = u32::from_be_bytes([
        hash[offset],
        hash[offset + 1],
        hash[offset + 2],
        hash[offset + 3],
    ]);
    format!("{:06}", (value & 0x7fff_ffff) % 1_000_000)
}

/// `TwoFactorAuth::base32Decode()`: `=` is skipped anywhere, and so are the last bits when they
/// don't make a byte.
fn base32_decode(secret: &str) -> laravel::Result<Vec<u8>> {
    let mut decoded = Vec::with_capacity(secret.len() * 5 / 8);
    let (mut buffer, mut bits) = (0_u32, 0);
    for character in secret.bytes().filter(|character| *character != b'=') {
        let Some(value) = (0_u32..)
            .zip(BASE32_ALPHABET)
            .find_map(|(value, letter)| (*letter == character).then_some(value))
        else {
            return Err(laravel::Error::msg("Invalid base32 string"));
        };
        buffer = (buffer << 5) | value;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            decoded.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Ok(decoded)
}

/// RFC 2104 HMAC over SHA-1.
fn hmac_sha1(key: &[u8], message: &[u8]) -> [u8; 20] {
    let mut block = [0_u8; 64];
    if key.len() > block.len() {
        block[..20].copy_from_slice(&sha1(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }

    let mut inner = block.map(|byte| byte ^ 0x36).to_vec();
    inner.extend_from_slice(message);
    let mut outer = block.map(|byte| byte ^ 0x5c).to_vec();
    outer.extend_from_slice(&sha1(&inner));
    sha1(&outer)
}

/// FIPS 180-4 SHA-1. The `sha1` crate is not a dependency of this app, and
/// `futago_laravel::legacy_rate_limiter::sha1_hex` only takes UTF-8, which an HMAC block is not.
fn sha1(message: &[u8]) -> [u8; 20] {
    let mut padded = message.to_vec();
    padded.push(0x80);
    padded.resize(padded.len().next_multiple_of(64), 0);
    if padded.len() < message.len() + 9 {
        padded.resize(padded.len() + 64, 0);
    }
    let length_at = padded.len() - 8;
    padded[length_at..].copy_from_slice(&(message.len() as u64 * 8).to_be_bytes());

    let mut state: [u32; 5] = [
        0x6745_2301,
        0xefcd_ab89,
        0x98ba_dcfe,
        0x1032_5476,
        0xc3d2_e1f0,
    ];
    for block in padded.as_chunks::<64>().0 {
        let mut words = [0_u32; 80];
        for (word, bytes) in words.iter_mut().zip(block.as_chunks::<4>().0) {
            *word = u32::from_be_bytes(*bytes);
        }
        for i in 16..80 {
            words[i] = (words[i - 3] ^ words[i - 8] ^ words[i - 14] ^ words[i - 16]).rotate_left(1);
        }

        let [mut a, mut b, mut c, mut d, mut e] = state;
        for (round, word) in words.into_iter().enumerate() {
            let (mixed, constant) = match round {
                0..20 => ((b & c) | (!b & d), 0x5a82_7999),
                20..40 => (b ^ c ^ d, 0x6ed9_eba1),
                40..60 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6_u32),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(mixed)
                .wrapping_add(e)
                .wrapping_add(constant)
                .wrapping_add(word);
            (a, b, c, d, e) = (next, a, b.rotate_left(30), c, d);
        }
        for (total, value) in state.iter_mut().zip([a, b, c, d, e]) {
            *total = total.wrapping_add(value);
        }
    }

    let mut hash = [0_u8; 20];
    for (bytes, value) in hash.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        *bytes = value.to_be_bytes();
    }
    hash
}

/// `TwoFactorChallengeRequest`: the validated fields, or the message of each field that failed.
fn validated(request: &Request) -> Result<Challenge, Vec<(&'static str, String)>> {
    let login_token = validated_string(request, "login_token", "login token");
    let code = validated_string(request, "code", "code");

    match (login_token, code) {
        (Ok(login_token), Ok(code)) => Ok(Challenge { login_token, code }),
        (login_token, code) => Err([("login_token", login_token.err()), ("code", code.err())]
            .into_iter()
            .filter_map(|(field, message)| Some((field, message?)))
            .collect()),
    }
}

/// A field that is `required` then `string`; a failed `required` stops the field's other rules.
fn validated_string(request: &Request, field: &str, label: &str) -> Result<String, String> {
    let mut input = wrapped_input(request, field);
    if input.is_empty() {
        return Err(format!("The {label} field is required."));
    }

    match input.remove("0") {
        Some(Value::String(value)) if !is_array(request, field) => Ok(value),
        _ => Err(format!("The {label} must be a string.")),
    }
}

/// Whether the field is an array, which `wrapped_input()` makes look like a lone scalar. The body's
/// field wins over the query string's.
fn is_array(request: &Request, field: &str) -> bool {
    let content_type = request.header("content-type").unwrap_or_default();
    let body = request
        .content()
        .map(|bytes| bytes.as_ref())
        .unwrap_or_default();

    let from_body = if content_type.contains("/json") || content_type.contains("+json") {
        serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|input| {
                input
                    .get(field)
                    .map(|value| value.is_array() || value.is_object())
            })
    } else if content_type
        .to_ascii_lowercase()
        .starts_with("application/x-www-form-urlencoded")
    {
        last_is_array(&String::from_utf8_lossy(body), field)
    } else {
        None
    };

    from_body
        .or_else(|| last_is_array(request.uri().query().unwrap_or_default(), field))
        .unwrap_or(false)
}

/// Whether the last `field` of URL-encoded input is a `field[…]`, `None` when it has no `field`.
fn last_is_array(input: &str, field: &str) -> Option<bool> {
    input.rsplit('&').find_map(|pair| {
        let name = pair.split('=').next().unwrap_or_default();
        let name = name
            .replace("%5B", "[")
            .replace("%5b", "[")
            .replace("%5D", "]")
            .replace("%5d", "]");
        match name.strip_prefix(field)? {
            "" => Some(false),
            rest => (rest.starts_with('[') && rest.contains(']')).then_some(true),
        }
    })
}

/// Laravel's `ValidationException` rendered as JSON, one message per field.
fn validation_failed(errors: &[(&str, String)]) -> Response {
    let first = errors.first().map_or("", |(_, message)| message);
    let message = match errors.len() {
        0 | 1 => first.to_owned(),
        2 => format!("{first} (and 1 more error)"),
        count => format!("{first} (and {} more errors)", count - 1),
    };
    let fields = errors
        .iter()
        .map(|(field, message)| ((*field).to_owned(), Value::from(vec![message.as_str()])));

    let body = Map::from_iter([
        ("message".to_owned(), Value::from(message)),
        ("errors".to_owned(), Value::Object(fields.collect())),
    ]);
    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &Value::Object(body))
}

fn invalid_credentials() -> Response {
    exception_response(StatusCode::UNAUTHORIZED, "Invalid credentials")
}

/// Laravel's non-debug exception JSON, pretty-printed: `json_api::model_not_found`'s compact body
/// does not match it byte for byte.
fn exception_response(status: StatusCode, message: &str) -> Response {
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    (status, body).with_header("content-type", "application/json")
}

#[cfg(test)]
mod tests {
    use futago_laravel::legacy_rate_limiter::sha1_hex;

    use super::*;

    /// RFC 6238's `12345678901234567890`.
    const SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

    #[test]
    fn sha1_pads_every_message_length_like_the_shared_one() {
        for length in 0..200 {
            let message = "a".repeat(length);
            assert_eq!(
                hex::encode(sha1(message.as_bytes())),
                sha1_hex(&message),
                "{length} bytes",
            );
        }
    }

    #[test]
    fn hmac_sha1_hashes_a_key_longer_than_a_block() {
        // RFC 2202, test case 6.
        let hash = hmac_sha1(
            &[0xaa; 80],
            b"Test Using Larger Than Block-Size Key - Hash Key First",
        );
        assert_eq!(
            hex::encode(hash),
            "aa4ae5e15272d00e95705637ce8a3b55ed402112"
        );
    }

    #[test]
    fn one_time_passwords_match_rfc_6238_one_period_early_or_late() {
        for (timestamp, code, is_valid) in [
            (1_111_111_109, "081804", true),
            (20_000_000_000, "353130", true),
            // The code of the period from 30 to 59.
            (0, "287082", true),
            (89, "287082", true),
            (90, "287082", false),
            (59, "87082", false),
        ] {
            assert_eq!(
                verify_totp(SECRET, code, timestamp).unwrap(),
                is_valid,
                "{code} at {timestamp}"
            );
        }
    }
}
