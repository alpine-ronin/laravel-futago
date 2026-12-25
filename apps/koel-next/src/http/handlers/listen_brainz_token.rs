use futago_laravel::form_request::wrapped_input;
use laravel::config::Section;
use laravel::http::{NoContent, StatusCode, client};
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::{
    ProfileConfig, current_user_resource, php_json_response, php_truthy_str, unauthenticated,
};
use super::remote::KoelGlobals;
use crate::http::guards;
use crate::models::user::{self, AuditContext, SignedInUser};

/// `config('koel.services.listenbrainz')`.
#[derive(Clone, Section)]
pub struct ListenBrainzConfig {
    #[env("LISTENBRAINZ_API_ENDPOINT", default = "https://api.listenbrainz.org")]
    endpoint: String,
}

/// `ListenBrainzTokenController::store()` behind `auth`: `SetListenBrainzTokenRequest` asks
/// ListenBrainz whether it accepts the token, so that an invalid one is never stored.
pub async fn store(
    listen_brainz: Section<ListenBrainzConfig>,
    koel: Section<KoelGlobals>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    let token = match token_input(&request) {
        Ok(token) => token,
        Err(message) => return Ok(token_error(message)),
    };
    let is_valid = match validate_token(&listen_brainz, &token).await {
        Ok(is_valid) => is_valid,
        Err(error) => {
            laravel::report(error);
            false
        }
    };
    if !is_valid {
        return Ok(token_error("Invalid ListenBrainz token."));
    }

    set_user_token(&koel, &profile, &request, user_id, Some(token)).await
}

/// `ListenBrainzTokenController::destroy()` behind `auth`.
pub async fn destroy(
    koel: Section<KoelGlobals>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    set_user_token(&koel, &profile, &request, user_id, None).await
}

/// `ListenBrainzService::setUserToken()`, then an empty answer. Stored preferences that
/// `UserPreferences::fromArray()` refuses fail the request before anything is saved.
async fn set_user_token(
    koel: &KoelGlobals,
    profile: &ProfileConfig,
    request: &Request,
    user_id: i64,
    token: Option<String>,
) -> laravel::Result<Response> {
    let Some(signed_in) = user::signed_in(user_id).await? else {
        return Ok(unauthenticated());
    };

    let stored = signed_in.preferences.clone();
    let mut preferences = match normalized_preferences(signed_in, koel, profile) {
        Ok(preferences) => preferences,
        Err(error) => {
            laravel::report(error);
            return Ok((
                StatusCode::INTERNAL_SERVER_ERROR,
                "{\n    \"message\": \"Server Error\"\n}",
            )
                .with_header("content-type", "application/json"));
        }
    };
    preferences.insert("listenbrainz_token".to_owned(), Value::from(token));

    let audit = AuditContext {
        user_id: Some(user_id),
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    user::save_preferences(user_id, stored.as_deref(), preferences, &audit).await?;

    Ok(NoContent.into_response())
}

/// `ListenBrainzService::validateToken()`. An error status is no failure by itself: only the
/// body's `valid` counts.
async fn validate_token(config: &ListenBrainzConfig, token: &str) -> laravel::Result<bool> {
    let endpoint = config.endpoint.trim_end_matches(['/', ' ']);
    let response = client::get(format!("{endpoint}/1/validate-token"))
        .header("accept", "application/json")
        .header("authorization", format!("Token {token}"))
        .timeout(30.seconds())
        .await?;
    if response.text().is_empty() {
        return Ok(false);
    }

    let body: Value = response.json()?;
    // `(bool)` on what `json_decode()` makes of `valid`: an object is true, even an empty one.
    Ok(match &body["valid"] {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(string) => php_truthy_str(string),
        Value::Array(items) => !items.is_empty(),
        Value::Object(_) => true,
    })
}

/// `token` is `required` then `string`, and the first failure stops the field's other rules.
fn token_input(request: &Request) -> Result<String, &'static str> {
    let mut input = wrapped_input(request, "token");
    if input.is_empty() {
        return Err("The token field is required.");
    }
    match input.remove("0") {
        Some(Value::String(token)) if !token_is_array(request) => Ok(token),
        _ => Err("The token must be a string."),
    }
}

/// Whether `token` is an array, which `wrapped_input()` makes look like a lone string. The body's
/// `token` wins over the query string's.
fn token_is_array(request: &Request) -> bool {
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
                    .get("token")
                    .map(|token| token.is_array() || token.is_object())
            })
    } else if content_type
        .to_ascii_lowercase()
        .starts_with("application/x-www-form-urlencoded")
    {
        last_token_is_array(&String::from_utf8_lossy(body))
    } else {
        None
    };

    from_body
        .or_else(|| last_token_is_array(request.uri().query().unwrap_or_default()))
        .unwrap_or(false)
}

/// Whether the last `token` of URL-encoded input is a `token[…]`, `None` when it has none.
fn last_token_is_array(input: &str) -> Option<bool> {
    input.rsplit('&').find_map(|pair| {
        let name = pair.split('=').next().unwrap_or_default();
        let name = name
            .replace("%5B", "[")
            .replace("%5b", "[")
            .replace("%5D", "]")
            .replace("%5d", "]");
        match name.strip_prefix("token")? {
            "" => Some(false),
            rest => (rest.starts_with('[') && rest.contains(']')).then_some(true),
        }
    })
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

/// Laravel's `ValidationException` for `token`, rendered as JSON.
fn token_error(message: &str) -> Response {
    let errors = Map::from_iter([("token".to_owned(), Value::from(vec![message]))]);
    let body = Map::from_iter([
        ("message".to_owned(), Value::from(message)),
        ("errors".to_owned(), Value::Object(errors)),
    ]);
    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &Value::Object(body))
}
