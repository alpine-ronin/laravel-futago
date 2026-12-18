use laravel::config::Section;
use laravel::http::StatusCode;
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::{
    ProfileConfig, avatar_field, current_user_resource, php_json_response, php_truthy_str,
    unauthenticated,
};
use super::remote::KoelGlobals;
use crate::http::guards;
use crate::models::user::{self as users, OrganizationUser};

/// `Permission::MANAGE_USERS`.
const MANAGE_USERS: &str = "manage users";

/// `UserController::index`: behind `auth`, `authorize('manage', User::class)`, then
/// `UserResource::collection()` of every user of the signed-in user's organization.
pub async fn index(
    koel: Section<KoelGlobals>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(current_user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };
    let Some(organization_id) = users::organization_id(current_user_id).await? else {
        return Ok(unauthenticated());
    };

    if !users::has_permission_to(current_user_id, MANAGE_USERS).await? {
        return Ok(forbidden());
    }

    let organization_users = users::all_in_organization(&organization_id).await?;
    let mut roles = users::roles_in_organization(&organization_id).await?;
    let current_role_level = users::role_level(&users::role(current_user_id).await?);

    let mut resources = Vec::with_capacity(organization_users.len());
    for user in organization_users {
        if user.id == current_user_id {
            let current_user = users::signed_in(current_user_id)
                .await?
                .ok_or_else(|| laravel::Error::msg("The signed-in user vanished."))?;
            resources.push(current_user_resource(current_user, &koel, &profile)?);
            continue;
        }

        let role = users::sole_role(roles.remove(&user.id).unwrap_or_default())?;
        let can_update_or_destroy = current_role_level >= users::role_level(&role);
        resources.push(other_user_resource(
            user,
            role,
            can_update_or_destroy,
            &koel,
            &profile,
        ));
    }

    Ok(php_json_response(StatusCode::OK, &Value::Array(resources)))
}

/// `UserResource::toArray()` for a user other than the signed-in one: the fields behind
/// `when($isCurrentUser)` are left out. `UserPolicy::update` and `destroy` both reduce to
/// `canManage` here, the permission and the organization being already checked.
fn other_user_resource(
    user: OrganizationUser,
    role: String,
    can_update_or_destroy: bool,
    koel: &KoelGlobals,
    profile: &ProfileConfig,
) -> Value {
    let mut permissions = Map::new();
    permissions.insert("edit".to_owned(), Value::Bool(can_update_or_destroy));
    permissions.insert("delete".to_owned(), Value::Bool(can_update_or_destroy));

    let avatar = avatar_field(user.avatar.as_deref(), &user.email, koel, profile);
    let is_prospect = user.invitation_token.as_deref().is_some_and(php_truthy_str);
    let is_admin = role == "admin";

    let mut fields = Map::new();
    for (key, value) in [
        ("type", Value::from("users")),
        ("id", Value::from(user.public_id)),
        ("name", Value::from(user.name)),
        ("email", Value::from(user.email)),
        ("avatar", avatar),
        ("is_prospect", Value::Bool(is_prospect)),
        ("sso_provider", Value::from(user.sso_provider)),
        ("sso_id", Value::from(user.sso_id)),
        ("is_admin", Value::Bool(is_admin)),
        ("role", Value::from(role)),
        ("permissions", Value::Object(permissions)),
    ] {
        fields.insert(key.to_owned(), value);
    }
    Value::Object(fields)
}

/// Laravel's `AuthorizationException` rendered as JSON.
fn forbidden() -> Response {
    let mut body = Map::new();
    body.insert(
        "message".to_owned(),
        Value::from("This action is unauthorized."),
    );
    php_json_response(StatusCode::FORBIDDEN, &Value::Object(body))
}
