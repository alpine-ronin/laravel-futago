use std::{fs, io};

use futago_laravel::cast::php_number_string;
use futago_laravel::form_request::wrapped_input;
use futago_laravel::legacy_rate_limiter::{RateLimiter, sha1_hex};
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php;
use laravel::config::Section;
use laravel::db;
use laravel::http::{StatusCode, client};
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::{ProfileConfig, current_user_resource, php_json_response, php_truthy_str};
use super::remote::KoelGlobals;
use crate::http::guards;
use crate::models::user::{self as users, AuditContext, SignedInUser};

/// `LastfmConnector`'s base URL joined with `GetSessionKeyRequest`'s endpoint.
const LASTFM_ENDPOINT: &str = "https://ws.audioscrobbler.com/2.0/";

/// `view('lastfm.callback')`.
const CALLBACK_PAGE: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
    <title>Authentication successful!</title>
    <meta charset="utf-8">
    <style>
        body {
            font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif, "Apple Color Emoji", "Segoe UI Emoji", "Segoe UI Symbol";
        }
    </style>
</head>
<body>
<h3>Perfecto!</h3>

<p>Koel has successfully connected to your Last.fm account and is now restarting for the exciting features.</p>
<p>This window will automatically close in 3 seconds.</p>

<script>
    window.opener.onbeforeunload = function () {
    }

    window.opener.location.reload(false)

    window.setTimeout(function () {
        window.close()
    }, 3000)
</script>

</body>
</html>
"#;

/// `config('koel.services.lastfm')`.
#[derive(Clone, Section)]
pub struct LastfmConfig {
    #[env("LASTFM_API_KEY")]
    key: Option<String>,
    #[env("LASTFM_API_SECRET")]
    secret: Option<String>,
}

/// `LastfmController::callback()`, a public route: the user is the one who started the flow and got
/// the `state`, whoever is signed in.
pub async fn show(
    lastfm: Section<LastfmConfig>,
    koel: Section<KoelGlobals>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let missing: Vec<&str> = ["token", "state"]
        .into_iter()
        .filter(|field| wrapped_input(&request, field).is_empty())
        .collect();
    if !missing.is_empty() {
        return Ok(required_errors(&missing));
    }

    match connect(&lastfm, &koel, &profile, &request).await {
        Ok(response) => Ok(response),
        Err(error) => {
            laravel::report(error);
            Ok(exception_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Server Error",
            ))
        }
    }
}

/// Spends the state, then exchanges the token for a session key and stores it. A failed exchange
/// spends the state too.
async fn connect(
    lastfm: &LastfmConfig,
    koel: &KoelGlobals,
    profile: &ProfileConfig,
    request: &Request,
) -> laravel::Result<Response> {
    let state = string_input(request, "state")?;
    let user = match pull_connect_state(&state).await? {
        Some(user_id) => users::signed_in(user_id).await?.map(|user| (user_id, user)),
        None => None,
    };
    let Some((user_id, user)) = user else {
        return Ok(exception_response(
            StatusCode::FORBIDDEN,
            "Invalid or expired state.",
        ));
    };

    let token = string_input(request, "token")?;
    let session_key = session_key(lastfm, &token).await?;
    let Some(session_key) = session_key.filter(|key| php_truthy_str(key)) else {
        return Ok(exception_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Invalid token key.",
        ));
    };

    let stored = user.preferences.clone();
    let mut preferences = normalized_preferences(user, koel, profile)?;
    preferences.insert("lastfm_session_key".to_owned(), Value::from(session_key));
    let audit = AuditContext {
        user_id: guards::user_id(request).await?,
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    users::save_preferences(user_id, stored.as_deref(), preferences, &audit).await?;

    Ok((StatusCode::OK, CALLBACK_PAGE).with_header("content-type", "text/html; charset=utf-8"))
}

/// An input passed to a `string` parameter.
///
/// # Errors
///
/// Fails on an array, which is a `TypeError` in PHP.
fn string_input(request: &Request, field: &str) -> laravel::Result<String> {
    match wrapped_input(request, field).remove("0") {
        Some(Value::String(string)) if !is_query_array(request, field) => Ok(string),
        Some(Value::Number(number)) => Ok(php_number_string(&number)),
        _ => Err(laravel::Error::msg(format!("{field} must be a string"))),
    }
}

/// Whether the last `field` of the query string is a `field[…]`, which `wrapped_input()` makes look
/// like a lone string.
fn is_query_array(request: &Request, field: &str) -> bool {
    let query = request.uri().query().unwrap_or_default();
    query
        .rsplit('&')
        .find_map(|pair| {
            let name = pair.split('=').next().unwrap_or_default();
            let name = name.replace("%5B", "[").replace("%5b", "[");
            match name.strip_prefix(field)? {
                "" => Some(false),
                rest => rest.starts_with('[').then_some(true),
            }
        })
        .unwrap_or(false)
}

/// `Cache::pull(cache_key('lastfm connect state', $state))`: the id of the user who started the
/// flow. As long as the PHP app is there, it issues the states and keeps them in its file cache;
/// without it, they are in this app's cache.
async fn pull_connect_state(state: &str) -> laravel::Result<Option<i64>> {
    let key = md5(&format!("koel-hash:lastfm connect state.{state}")).await?;
    let Some(config) = legacy_session::config() else {
        return laravel::cache::pull::<i64>(&key).await;
    };

    let user_id = match legacy_cached(config, &key)? {
        Some(php::Value::Int(user_id)) => Some(user_id),
        _ => None,
    };
    if user_id.is_some() {
        RateLimiter::new(config).clear(&key)?;
    }
    Ok(user_id)
}

/// `Cache::get($key)` on the PHP app's `file` store: 10 digits of expiry, then the serialized value.
fn legacy_cached(config: &LegacyConfig, key: &str) -> laravel::Result<Option<php::Value>> {
    let hash = sha1_hex(key);
    let path = config
        .cache()
        .join(&hash[..2])
        .join(&hash[2..4])
        .join(&hash);
    let contents = match fs::read(path) {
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

    Ok(is_fresh.then(|| php::unserialize(value).ok()).flatten())
}

/// `LastfmService::getSessionKey()`: Last.fm's `auth.getSession`, signed as `LastfmAuthenticator`
/// does. An error status is no failure by itself: its body just has no session.
async fn session_key(lastfm: &LastfmConfig, token: &str) -> laravel::Result<Option<String>> {
    let (Some(key), Some(secret)) = (&lastfm.key, &lastfm.secret) else {
        return Err(laravel::Error::msg(
            "koel.services.lastfm is not configured",
        ));
    };

    // The parameters sorted by name, without `format`.
    let signature = md5(&format!(
        "api_key{key}methodauth.getSessiontoken{token}{secret}"
    ))
    .await?;
    let response = client::get(LASTFM_ENDPOINT)
        .header("accept", "application/json")
        .timeout(30.seconds())
        .query([
            ("method", "auth.getSession"),
            ("token", token),
            ("format", "json"),
            ("api_key", key),
            ("api_sig", &signature),
        ])
        .await?;
    if response.text().is_empty() {
        return Ok(None);
    }

    let body: Value = response.json()?;
    match &body["session"]["key"] {
        Value::Null | Value::Bool(false) => Ok(None),
        Value::Bool(true) => Ok(Some("1".to_owned())),
        Value::Number(number) => Ok(Some(php_number_string(number))),
        Value::String(key) => Ok(Some(key.clone())),
        Value::Array(_) | Value::Object(_) => {
            Err(laravel::Error::msg("Last.fm's session key is not a string"))
        }
    }
}

/// `$user->preferences->toArray()`, with its secrets decrypted, as `UserResource` shows it.
fn normalized_preferences(
    mut user: SignedInUser,
    koel: &KoelGlobals,
    profile: &ProfileConfig,
) -> laravel::Result<Map<String, Value>> {
    // PHP never decrypts the Subsonic API key here, so an unreadable one must not fail the request.
    user.subsonic_api_key = None;

    match current_user_resource(user, koel, profile)?["preferences"].take() {
        Value::Object(preferences) => Ok(preferences),
        _ => Err(laravel::Error::msg("UserResource has no preferences")),
    }
}

/// PHP's `md5()`, computed by PostgreSQL. The text goes as hex: any input may be sent, and
/// PostgreSQL refuses a NUL in a string.
async fn md5(text: &str) -> laravel::Result<String> {
    let encoded = hex::encode(text);
    db::query!("SELECT md5(decode({encoded}, 'hex'))")
        .select_one_as::<String>()
        .await?
        .ok_or_else(|| laravel::Error::msg("PostgreSQL computed no MD5"))
}

/// `LastfmCallbackRequest`'s `ValidationException`, for the `missing` ones of its two fields.
fn required_errors(missing: &[&str]) -> Response {
    let required = |field: &str| format!("The {field} field is required.");
    let first = required(missing[0]);
    let message = match missing.len() {
        1 => first,
        _ => format!("{first} (and 1 more error)"),
    };
    let errors = missing
        .iter()
        .map(|field| ((*field).to_owned(), Value::from(vec![required(field)])));

    let body = Map::from_iter([
        ("message".to_owned(), Value::from(message)),
        ("errors".to_owned(), Value::Object(errors.collect())),
    ]);
    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &Value::Object(body))
}

/// Laravel's non-debug exception JSON, pretty-printed.
fn exception_response(status: StatusCode, message: &str) -> Response {
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    (status, body).with_header("content-type", "application/json")
}
