use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::time::Duration;

use futago_laravel::cast::php_number_string;
use futago_laravel::legacy_rate_limiter::{RateLimiter, sha1_hex};
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php;
use laravel::config::Section;
use laravel::db;
use laravel::hash::MAX_PASSWORD_BYTES;
use laravel::http::StatusCode;
use laravel::prelude::*;
use laravel::validation::{Rule, Rules, ValidationError};
use serde_json::{Map, Value};

use super::profile::{php_json_response, unauthenticated};
use crate::http::guards;
use crate::models::user::{self as users, AuditContext, LoginUser};

/// `Cache::forever()`, which laravel-rust's cache lacks: ten years.
const FOREVER: Duration = Duration::from_secs(10 * 365 * 24 * 60 * 60);

/// The expiry PHP's `file` store writes for `Cache::forever()`.
const FOREVER_EXPIRY: i64 = 9_999_999_999;

/// How long a two-factor login token lives, in seconds.
const LOGIN_TOKEN_SECONDS: u32 = 5 * 60;

/// The hashes of Koel's default `hashing.bcrypt.rounds`, where laravel-rust's default is 12.
const DEFAULT_ROUNDS_PREFIX: &str = "$2y$10$";

/// Whether the bcrypt rounds are configured, or left to each app's default.
#[derive(Clone, Section)]
pub struct BcryptRounds {
    #[env("BCRYPT_ROUNDS")]
    configured: Option<u32>,
}

/// The fields of the query string, which `$request->input()` falls back to.
#[laravel::query]
struct QueryFields {
    email: Option<Value>,
    password: Option<Value>,
}

/// The validated fields.
struct Credentials {
    email: String,
    password: Value,
}

/// `LoginWithCredentialsController`, a public route: the API and audio tokens, or the token of the
/// two-factor challenge.
pub async fn store(rounds: Section<BcryptRounds>, request: Request) -> laravel::Result<Response> {
    // PHP's `throttle` middleware resolves the user, so a bearer token whose id part is not an
    // integer fails the request.
    let signed_in_id = guards::user_id(&request).await?;

    let credentials = match validated(&request).await? {
        Ok(credentials) => credentials,
        Err(errors) => return Ok(validation_failed(&errors)),
    };
    let Some(password) = php_string(&credentials.password) else {
        // `authenticate(string $email, string $password)`.
        return Ok(exception_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Server Error",
        ));
    };

    let Some((user, hash)) = authenticate(&credentials.email, &password).await? else {
        return Ok(exception_response(
            StatusCode::UNAUTHORIZED,
            "Invalid credentials",
        ));
    };
    if needs_rehash(&hash, rounds.configured) {
        let audit = AuditContext {
            user_id: signed_in_id,
            url: request.full_url(),
            ip_address: request.ip().to_string(),
            user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
        };
        rehash(&user, &password, &audit).await?;
    }

    if user.has_two_factor {
        let login_token = generate_two_factor_login_token(user.id).await?;
        return Ok(json_object([
            ("two_factor", Value::Bool(true)),
            ("login_token", Value::from(login_token)),
        ]));
    }
    if user.is_pending_deletion {
        return Ok(unauthenticated());
    }

    let api_token = users::create_token(user.id, r#"["*"]"#).await?;
    let audio_token = users::create_token(user.id, r#"["audio"]"#).await?;
    remember_audio_token(&api_token, &audio_token).await?;

    Ok(json_object([
        ("token", Value::from(api_token)),
        ("audio-token", Value::from(audio_token)),
    ]))
}

/// The user with these credentials and its password's hash.
async fn authenticate(email: &str, password: &str) -> laravel::Result<Option<(LoginUser, String)>> {
    let Some(mut user) = users::find_for_login(email).await? else {
        return Ok(None);
    };
    let Some(hash) = user.password.take() else {
        return Ok(None);
    };

    Ok(laravel::hash::check(password, &hash)
        .await
        .then_some((user, hash)))
}

/// `Hash::needsRehash()`. Without configured rounds the PHP app hashes with 10 and this one with
/// 12: either is current, or the two would replace each other's hashes at every login.
fn needs_rehash(hash: &str, configured_rounds: Option<u32>) -> bool {
    let is_php_default = configured_rounds.is_none() && hash.starts_with(DEFAULT_ROUNDS_PREFIX);
    !is_php_default && laravel::hash::needs_rehash(hash)
}

/// Saves the password with a new hash, then what `UserObserver::updated()` does of a changed
/// password. bcrypt ignores the bytes after the 72nd; when a character straddles that limit no
/// `str` gives the hash PHP would store, so the old one, still valid, is kept.
async fn rehash(user: &LoginUser, password: &str, audit: &AuditContext) -> laravel::Result<()> {
    let limit = password.len().min(MAX_PASSWORD_BYTES);
    let Some(password) = password.get(..limit) else {
        return Ok(());
    };
    let hash = laravel::hash::make(password).await?.into_string();
    users::save_password(user.id, &hash, audit).await?;

    let key = &user.latest_email_change_cache_key;
    match legacy_session::config() {
        Some(config) => RateLimiter::new(config).clear(key)?,
        None => {
            laravel::cache::forget(key).await?;
        }
    }

    Ok(())
}

/// `AuthenticationService::generateTwoFactorLoginToken()`. As long as the PHP app is there, the
/// token goes to its file cache, where its two-factor challenge reads it; without it, to this
/// app's cache.
async fn generate_two_factor_login_token(user_id: i64) -> laravel::Result<String> {
    let token = laravel::str::random(32);
    let plain_key = format!("koel-hash:two-factor login token.{token}");
    let key = db::query!("SELECT md5({plain_key})")
        .select_one_as::<String>()
        .await?
        .ok_or_else(|| laravel::Error::msg("PostgreSQL computed no MD5"))?;

    match legacy_session::config() {
        Some(config) => {
            let encrypted = config.encrypt(&php::serialize(&php::Value::Int(user_id)));
            let expiry = laravel::now().timestamp().as_second() + i64::from(LOGIN_TOKEN_SECONDS);
            legacy_cache_put(config, &key, &encrypted, expiry)?;
        }
        None => {
            let encrypted = laravel::crypt::encrypt(user_id)?;
            let lifetime = Duration::from_secs(u64::from(LOGIN_TOKEN_SECONDS));
            laravel::cache::put(&key, &encrypted, lifetime).await?;
        }
    }

    Ok(token)
}

/// `Cache::forever("app.composite-tokens.$apiToken", $audioToken)`, in this app's cache for its
/// logout routes, and in the PHP app's for the password change it still serves.
async fn remember_audio_token(api_token: &str, audio_token: &str) -> laravel::Result<()> {
    let key = format!("app.composite-tokens.{api_token}");
    laravel::cache::put(&key, audio_token, FOREVER).await?;

    if let Some(config) = legacy_session::config()
        && let Err(error) = legacy_cache_put(config, &key, audio_token, FOREVER_EXPIRY)
    {
        laravel::report(error);
    }

    Ok(())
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

/// `LoginWithCredentialsRequest`: the validated fields, or the message of each field that failed.
/// The fields don't go through `form_request::wrapped_input`, which trims the password.
async fn validated(
    request: &Request,
) -> laravel::Result<Result<Credentials, Vec<(&'static str, &'static str)>>> {
    let mut body: Map<String, Value> = request.parse()?;
    let query: QueryFields = request.query().await?;
    let email = body.remove("email").or(query.email).unwrap_or(Value::Null);
    let password = body
        .remove("password")
        .or(query.password)
        .unwrap_or(Value::Null);

    let mut errors = Vec::new();
    let email = match email {
        email if is_blank(&email) => {
            errors.push(("email", "The email field is required."));
            None
        }
        Value::String(email) if valid_email(&email).await? => Some(email),
        _ => {
            errors.push(("email", "The email must be a valid email address."));
            None
        }
    };
    if is_blank(&password) {
        errors.push(("password", "The password field is required."));
    }

    Ok(match email {
        Some(email) if errors.is_empty() => Ok(Credentials { email, password }),
        _ => Err(errors),
    })
}

/// What `required` refuses. A password isn't trimmed, but `required` does refuse a blank one.
fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(string) => string
            .chars()
            .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\0' | '\x0B')),
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        Value::Bool(_) | Value::Number(_) => false,
    }
}

async fn valid_email(email: &str) -> laravel::Result<bool> {
    let input = Map::from_iter([("email".to_owned(), Value::from(email))]);

    match Rules::new()
        .field("email", [Rule::email()])
        .validate(&input)
        .await
    {
        Ok(()) => Ok(true),
        Err(ValidationError::Invalid(_)) => Ok(false),
        Err(ValidationError::Failed(error)) => Err(error),
    }
}

/// A value passed to a `string` parameter without strict types, `None` for a `TypeError`.
fn php_string(value: &Value) -> Option<String> {
    match value {
        Value::String(string) => Some(string.clone()),
        Value::Number(number) => Some(php_number_string(number)),
        Value::Bool(true) => Some("1".to_owned()),
        Value::Bool(false) => Some(String::new()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

/// Laravel's `ValidationException` rendered as JSON, one message per field.
fn validation_failed(errors: &[(&str, &str)]) -> Response {
    let first = errors.first().map_or("", |(_, message)| message);
    let message = match errors.len() {
        0 | 1 => first.to_owned(),
        2 => format!("{first} (and 1 more error)"),
        count => format!("{first} (and {} more errors)", count - 1),
    };
    let fields = errors
        .iter()
        .map(|(field, message)| ((*field).to_owned(), Value::from(vec![*message])));

    let body = Map::from_iter([
        ("message".to_owned(), Value::from(message)),
        ("errors".to_owned(), Value::Object(fields.collect())),
    ]);
    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &Value::Object(body))
}

fn json_object<const N: usize>(fields: [(&str, Value); N]) -> Response {
    let body = Map::from_iter(fields.map(|(key, value)| (key.to_owned(), value)));
    php_json_response(StatusCode::OK, &Value::Object(body))
}

/// Laravel's non-debug exception JSON, pretty-printed: `json_api::model_not_found`'s compact body
/// does not match it byte for byte.
fn exception_response(status: StatusCode, message: &str) -> Response {
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    (status, body).with_header("content-type", "application/json")
}
