use futago_laravel::legacy_rate_limiter::{RateLimiter, sha1_hex};
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php;
use laravel::http::{NoContent, StatusCode};
use laravel::prelude::*;
use laravel::validation::{Rule, Rules, ValidationError};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use super::profile::{php_json_response, php_truthy_str};
use crate::http::guards;
use crate::models::user::{self as users, AuditContext, EmailChangeUser};

/// The signed link's query string. Everything is optional, so that PHP's own errors answer.
#[laravel::query]
struct SignedLink {
    email: Option<String>,
    current: Option<String>,
    token: Option<String>,
    expires: Option<String>,
    signature: Option<String>,
}

/// What `ConfirmEmailChangeRequest` validated.
struct ConfirmedChange {
    email: String,
    current: String,
    token: String,
}

/// `ConfirmEmailChangeController`, a public route: `SubstituteBindings` answers a missing user
/// before `signed:relative` checks the link, then `ConfirmEmailChangeRequest` validates the query
/// string alone, so an address in the body is ignored.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let public_id = request.route("user").unwrap_or_default();
    let Some(user) = users::find_for_email_change(public_id).await? else {
        return Ok(exception_response(
            StatusCode::NOT_FOUND,
            &format!("No query results for model [App\\Models\\User] {public_id}"),
        ));
    };

    let link: SignedLink = request.query().await?;
    if !has_valid_relative_signature(&request, &link) {
        return Ok(exception_response(
            StatusCode::FORBIDDEN,
            "Invalid signature.",
        ));
    }
    let change = match validated(link).await? {
        Ok(change) => change,
        Err(errors) => return Ok(validation_failed(&errors)),
    };

    if user.sso_provider.as_deref().is_some_and(php_truthy_str)
        || !is_latest_request(&user, &change.token).await?
        || !hash_equals(&fingerprint(&user.email), &change.current)
    {
        return Ok(exception_response(StatusCode::FORBIDDEN, ""));
    }
    if users::find_id_by_email(&change.email).await?.is_some() {
        return Ok(exception_response(StatusCode::CONFLICT, ""));
    }

    let audit = AuditContext {
        user_id: guards::user_id(&request).await?,
        url: normalized_full_url(&request),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    users::change_email(&user, &change.email, &audit).await?;
    forget_latest_request(&user).await?;

    Ok(NoContent.into_response())
}

/// `UrlGenerator::hasValidSignature($request, absolute: false)`. laravel-rust's
/// `ValidateSignature` can't be used: it checks absolute URLs only, and would answer before the
/// missing user's 404.
fn has_valid_relative_signature(request: &Request, link: &SignedLink) -> bool {
    let Some(signature) = &link.signature else {
        return false;
    };

    let query = request.uri().query().unwrap_or_default();
    let signed_query = query
        .split('&')
        .filter(|parameter| parameter.split('=').next() != Some("signature"))
        .collect::<Vec<_>>()
        .join("&");
    let url = format!("/{}?{signed_query}", request.path().trim_matches('/'));
    let url = url.trim_end_matches('?');

    let app = &laravel::config().app;
    let is_signed = app
        .key
        .iter()
        .chain(&app.previous_keys)
        .filter(|key| !key.is_empty())
        .any(|key| {
            let expected = hex::encode(users::hmac_sha256(key.as_bytes(), url.as_bytes()));
            hash_equals(&expected, signature)
        });

    is_signed && !has_expired(link.expires.as_deref())
}

/// The reverse of `UrlGenerator::signatureHasNotExpired()`: a link without `expires` never does.
fn has_expired(expires: Option<&str>) -> bool {
    expires.is_some_and(|expires| {
        expires.parse::<i64>().map_or(true, |expires| {
            laravel::now().timestamp().as_second() > expires
        })
    })
}

/// `ConfirmEmailChangeRequest`: the validated fields, or the message of each field that failed.
async fn validated(
    link: SignedLink,
) -> laravel::Result<Result<ConfirmedChange, Vec<(&'static str, &'static str)>>> {
    let mut errors = Vec::new();
    match &link.email {
        None => errors.push(("email", "The email field is required.")),
        Some(email) if !valid_email(email).await? => {
            errors.push(("email", "The email must be a valid email address."));
        }
        Some(_) => {}
    }
    if link.current.is_none() {
        errors.push(("current", "The current field is required."));
    }
    if link.token.is_none() {
        errors.push(("token", "The token field is required."));
    }

    Ok(match (link.email, link.current, link.token) {
        (Some(email), Some(current), Some(token)) if errors.is_empty() => Ok(ConfirmedChange {
            email,
            current,
            token,
        }),
        _ => Err(errors),
    })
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

/// Whether `token` is the one of the last link sent. As long as the PHP app is there, it sends the
/// links and keeps their token in its file cache; without it, the token is in this app's cache.
async fn is_latest_request(user: &EmailChangeUser, token: &str) -> laravel::Result<bool> {
    let key = &user.latest_request_cache_key;
    let latest_token = match legacy_session::config() {
        Some(config) => legacy_cached_string(config, key)?,
        None => laravel::cache::get::<String>(key).await?,
    };

    Ok(latest_token.is_some_and(|latest_token| hash_equals(&latest_token, token)))
}

async fn forget_latest_request(user: &EmailChangeUser) -> laravel::Result<()> {
    let key = &user.latest_request_cache_key;
    match legacy_session::config() {
        Some(config) => RateLimiter::new(config).clear(key)?,
        None => {
            laravel::cache::forget(key).await?;
        }
    }

    Ok(())
}

/// `Cache::get($key)` on the PHP app's `file` store, for a string: 10 digits of expiry, then the
/// serialized value.
fn legacy_cached_string(config: &LegacyConfig, key: &str) -> laravel::Result<Option<String>> {
    let hash = sha1_hex(key);
    let path = config
        .cache()
        .join(&hash[..2])
        .join(&hash[2..4])
        .join(&hash);
    let contents = match std::fs::read(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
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

/// `EmailChangeService::fingerprint()`.
fn fingerprint(email: &str) -> String {
    hex::encode(Sha256::digest(email.to_ascii_lowercase().as_bytes()))
}

fn hash_equals(known: &str, given: &str) -> bool {
    bool::from(known.as_bytes().ct_eq(given.as_bytes()))
}

/// `$request->fullUrl()`, whose query string Symfony sorts by name: the signature comes before the
/// token, unlike in the link. The signed parameters are already encoded as Symfony does.
fn normalized_full_url(request: &Request) -> String {
    let mut parameters: Vec<&str> = request
        .uri()
        .query()
        .unwrap_or_default()
        .split('&')
        .filter(|parameter| !parameter.is_empty())
        .collect();
    parameters.sort_by_key(|parameter| parameter.split('=').next());

    format!("{}?{}", request.url(), parameters.join("&"))
}

/// Laravel's non-debug exception JSON, pretty-printed: `json_api::model_not_found`'s compact body
/// does not match it byte for byte.
fn exception_response(status: StatusCode, message: &str) -> Response {
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    (status, body).with_header("content-type", "application/json")
}

/// Laravel's `ValidationException` rendered as JSON, its message counting the errors after the
/// first one.
fn validation_failed(errors: &[(&str, &str)]) -> Response {
    let first = errors.first().map_or("", |(_, message)| *message);
    let message = match errors.len() {
        0 | 1 => first.to_owned(),
        2 => format!("{first} (and 1 more error)"),
        count => format!("{first} (and {} more errors)", count - 1),
    };
    let fields = errors
        .iter()
        .map(|(field, message)| ((*field).to_owned(), Value::from(vec![*message])));

    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from(message));
    body.insert("errors".to_owned(), Value::Object(fields.collect()));

    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &Value::Object(body))
}
