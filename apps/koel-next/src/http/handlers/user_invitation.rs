use futago_laravel::form_request::wrapped_input;
use futago_laravel::json_api::model_not_found;
use laravel::config::Section;
use laravel::db;
use laravel::http::StatusCode;
use laravel::prelude::*;
use laravel::time::ToSpan;
use serde_json::{Map, Value};

use super::profile::{ProfileConfig, avatar_field, php_json_response, php_truthy_str};
use super::remote::KoelGlobals;

/// `User::INVITATION_LIFETIME_DAYS`.
const INVITATION_LIFETIME_DAYS: i64 = 7;

/// `Relation::getMorphClass()` of `App\Models\User`, which Koel's morph map leaves out.
const USER_MORPH_TYPE: &str = "App\\Models\\User";

/// The role `HasUserAttributes::role()` falls back to.
const DEFAULT_ROLE: &str = "user";

#[derive(db::FromRow)]
struct UserProspect {
    id: i64,
    public_id: Option<String>,
    name: String,
    email: String,
    avatar: Option<String>,
    invitation_token: Option<String>,
}

/// `UserInvitationController::get`: the prospect a still valid invitation token belongs to, as
/// `UserProspectResource`. The route is public, outside `auth`.
pub async fn show(
    koel: Section<KoelGlobals>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let token = match token(&request) {
        Ok(token) => token,
        Err(message) => return Ok(validation_failed(message)),
    };

    let cutoff = laravel::now()
        .checked_sub(INVITATION_LIFETIME_DAYS.days())?
        .strftime("%Y-%m-%d %H:%M:%S")
        .to_string();
    let Some(user) = db::query!(
        "SELECT id, public_id, name, email, avatar, invitation_token FROM users \
         WHERE invitation_token = {token} AND invited_at >= CAST({cutoff} AS timestamp) \
         ORDER BY id LIMIT 1"
    )
    .select_one_as::<UserProspect>()
    .await?
    else {
        return Ok(model_not_found("The invitation token is invalid."));
    };

    let role = role(user.id).await?;
    let avatar = avatar_field(user.avatar.as_deref(), &user.email, &koel, &profile);
    let is_prospect = user.invitation_token.as_deref().is_some_and(php_truthy_str);

    let mut fields = Map::new();
    for (key, value) in [
        ("type", Value::from("users")),
        ("id", Value::from(user.public_id)),
        ("name", Value::from(user.name)),
        ("email", Value::from(user.email)),
        ("avatar", avatar),
        ("role", Value::from(role)),
        ("is_prospect", Value::Bool(is_prospect)),
    ] {
        fields.insert(key.to_owned(), value);
    }

    Ok(php_json_response(StatusCode::OK, &Value::Object(fields)))
}

/// `HasUserAttributes::role()`: the user's sole Spatie role as `App\Enums\Acl\Role`, `user` when it
/// has none or an unknown one. `sole()` fails on several roles.
async fn role(user_id: i64) -> laravel::Result<String> {
    let names = db::query!(
        "SELECT roles.name FROM roles \
         JOIN model_has_roles ON model_has_roles.role_id = roles.id \
         WHERE model_has_roles.model_type = {USER_MORPH_TYPE} AND model_has_roles.model_id = {user_id}"
    )
    .select_as::<String>()
    .await?;

    match names.as_slice() {
        [name] if ["admin", "manager", DEFAULT_ROLE, "guest"].contains(&name.as_str()) => {
            Ok(name.clone())
        }
        [] | [_] => Ok(DEFAULT_ROLE.to_owned()),
        _ => Err(laravel::Error::msg(format!(
            "{} items were found.",
            names.len()
        ))),
    }
}

/// `GetUserInvitationRequest`: `token` is `required` then `string`; a failed `required` stops
/// the field's other rules.
fn token(request: &Request) -> Result<String, &'static str> {
    let input = wrapped_input(request, "token");
    if input.is_empty() {
        return Err("The token field is required.");
    }
    match input.get("0") {
        Some(Value::String(token)) if input.len() == 1 && !token_is_array(request) => {
            Ok(token.clone())
        }
        _ => Err("The token must be a string."),
    }
}

/// Whether `token` is an array, which `Arr::wrap()` makes look like a lone string: a JSON body's
/// array, or a `token[…]` key in the query string or a form body.
fn token_is_array(request: &Request) -> bool {
    let content_type = request.header("content-type").unwrap_or_default();
    let body = request
        .content()
        .map(|bytes| bytes.as_ref())
        .unwrap_or_default();

    if content_type.contains("/json") || content_type.contains("+json") {
        if let Ok(Value::Object(fields)) = serde_json::from_slice::<Value>(body) {
            if let Some(token) = fields.get("token") {
                return !token.is_string();
            }
        }
    } else if content_type
        .to_ascii_lowercase()
        .starts_with("application/x-www-form-urlencoded")
        && has_token_array_key(body)
    {
        return true;
    }

    has_token_array_key(request.uri().query().unwrap_or_default().as_bytes())
}

/// Whether a `parse_str()` input has a `token[…]` key.
fn has_token_array_key(input: &[u8]) -> bool {
    input.split(|byte| *byte == b'&').any(|pair| {
        let key = pair.split(|byte| *byte == b'=').next().unwrap_or_default();
        let key = percent_decode(key);
        let key = key.trim_start_matches(' ');
        key.strip_prefix("token[")
            .is_some_and(|rest| rest.contains(']'))
    })
}

/// `urldecode()`: `+` is a space and `%XX` a byte.
fn percent_decode(input: &[u8]) -> String {
    let mut decoded = Vec::with_capacity(input.len());
    let mut index = 0;
    while index < input.len() {
        let hex = input
            .get(index + 1..index + 3)
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match (input[index], hex) {
            (b'%', Some(byte)) => {
                decoded.push(byte);
                index += 3;
            }
            (b'+', _) => {
                decoded.push(b' ');
                index += 1;
            }
            (byte, _) => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// Laravel's `ValidationException` rendered as JSON for the `token` field.
fn validation_failed(message: &str) -> Response {
    let mut errors = Map::new();
    errors.insert("token".to_owned(), Value::from(vec![message]));
    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from(message));
    body.insert("errors".to_owned(), Value::Object(errors));

    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &Value::Object(body))
}
