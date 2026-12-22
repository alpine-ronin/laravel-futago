use laravel::config::Section;
use laravel::http::{NoContent, StatusCode};
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::{ProfileConfig, current_user_resource, unauthenticated};
use super::remote::KoelGlobals;
use crate::http::guards;
use crate::models::user::{self, AuditContext, SignedInUser};

/// `DisconnectFromLastfmController` behind `auth`: `LastfmService::setUserSessionKey($user, null)`,
/// whether Last.fm is configured or not. Stored preferences that `UserPreferences::fromArray()`
/// refuses fail the request before anything is saved.
pub async fn destroy(
    koel: Section<KoelGlobals>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };
    let Some(signed_in) = user::signed_in(user_id).await? else {
        return Ok(unauthenticated());
    };

    let stored = signed_in.preferences.clone();
    let mut preferences = match normalized_preferences(signed_in, &koel, &profile) {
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
    preferences.insert("lastfm_session_key".to_owned(), Value::Null);

    let audit = AuditContext {
        user_id: Some(user_id),
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    user::save_preferences(user_id, stored.as_deref(), preferences, &audit).await?;

    Ok(NoContent.into_response())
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
