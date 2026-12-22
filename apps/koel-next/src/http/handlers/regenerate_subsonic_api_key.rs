use laravel::config::Section;
use laravel::http::StatusCode;
use laravel::prelude::*;
use serde_json::Value;

use super::profile::{ProfileConfig, current_user_resource, php_json_response, unauthenticated};
use super::remote::KoelGlobals;
use crate::http::guards;
use crate::models::user;

/// `RegenerateSubsonicApiKeyController` behind `auth`: a new Subsonic API key, then the refreshed
/// user's `UserResource`.
pub async fn store(
    koel: Section<KoelGlobals>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    match regenerate(user_id, &koel, &profile).await {
        Ok(Some(resource)) => Ok(php_json_response(StatusCode::OK, &resource)),
        Ok(None) => Ok(unauthenticated()),
        Err(error) => {
            laravel::report(error);
            Ok((
                StatusCode::INTERNAL_SERVER_ERROR,
                "{\n    \"message\": \"Server Error\"\n}",
            )
                .with_header("content-type", "application/json"))
        }
    }
}

/// The resource is built after the key is saved: when it fails, the new key stays, as in PHP.
async fn regenerate(
    user_id: i64,
    koel: &KoelGlobals,
    profile: &ProfileConfig,
) -> laravel::Result<Option<Value>> {
    user::regenerate_subsonic_api_key(user_id).await?;

    match user::signed_in(user_id).await? {
        Some(user) => current_user_resource(user, koel, profile).map(Some),
        None => Ok(None),
    }
}
