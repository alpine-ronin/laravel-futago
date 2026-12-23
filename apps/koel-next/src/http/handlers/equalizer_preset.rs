use laravel::config::Section;
use laravel::http::{NoContent, StatusCode};
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::{ProfileConfig, current_user_resource, unauthenticated};
use super::remote::KoelGlobals;
use crate::http::guards;
use crate::models::user::{self, AuditContext, SignedInUser};

/// `EqualizerPresetController::destroy` behind `auth`: an unknown id is no error, and the
/// normalized preferences are saved either way.
pub async fn destroy(
    koel: Section<KoelGlobals>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    let preset_id = request.route("id").unwrap_or_default();
    let audit = AuditContext {
        user_id: Some(user_id),
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    let updated = user::update_preferences(user_id, &audit, |user| {
        without_preset(user, preset_id, &koel, &profile)
    })
    .await;
    if let Err(error) = updated {
        laravel::report(error);
        return Ok((
            StatusCode::INTERNAL_SERVER_ERROR,
            "{\n    \"message\": \"Server Error\"\n}",
        )
            .with_header("content-type", "application/json"));
    }

    Ok(NoContent.into_response())
}

/// `$user->preferences->toArray()`, with its secrets decrypted, without the preset of that id.
fn without_preset(
    mut user: SignedInUser,
    preset_id: &str,
    koel: &KoelGlobals,
    profile: &ProfileConfig,
) -> laravel::Result<Map<String, Value>> {
    // PHP never decrypts the Subsonic API key here, so an unreadable one must not fail the request.
    user.subsonic_api_key = None;

    let Value::Object(mut preferences) =
        current_user_resource(user, koel, profile)?["preferences"].take()
    else {
        return Err(laravel::Error::msg("UserResource has no preferences"));
    };
    if let Some(Value::Array(presets)) = preferences.get_mut("equalizer_presets") {
        presets.retain(|preset| preset["id"] != preset_id);
    }
    Ok(preferences)
}
