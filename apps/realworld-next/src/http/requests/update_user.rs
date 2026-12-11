use futago_laravel::cast::php_size;
use futago_laravel::form_request::{regex_matches, valid_url};
use laravel::model::Column;
use serde_json::{Map, Value};

use super::new_user::{USERNAME_PATTERN, php_numeric_or_string, unique_binding, valid_email};
use super::validation::ValidationErrors;
use crate::models::User;

/// `UpdateUserRequest`'s validated input: a field the request left out is `None`.
#[derive(Debug)]
pub struct UpdateUserRequest {
    pub username: Option<String>,
    pub email: Option<String>,
    pub bio: Option<Option<String>>,
    pub image: Option<Option<String>>,
}

impl UpdateUserRequest {
    /// `UpdateUserRequest::rules()`, every field `sometimes`; `username` and `email` are unique
    /// among the other users.
    pub async fn validate(
        data: &Map<String, Value>,
        user_id: i64,
    ) -> laravel::Result<Result<Self, ValidationErrors>> {
        let mut errors = ValidationErrors::default();

        if let Some(username) = validatable(data, "username") {
            if !username.is_string() {
                errors.add("username", "The username must be a string.");
            }
            if php_size(username) > 255 {
                errors.add(
                    "username",
                    "The username must not be greater than 255 characters.",
                );
            }
            let matches = match php_numeric_or_string(username) {
                Some(subject) => regex_matches(USERNAME_PATTERN, &subject).await?,
                None => false,
            };
            if !matches {
                errors.add("username", "The username format is invalid.");
            }
            if taken_by_another(User::username, username, user_id).await? {
                errors.add("username", "The username has already been taken.");
            }
        }

        if let Some(email) = validatable(data, "email") {
            if !email.is_string() {
                errors.add("email", "The email must be a string.");
            }
            let valid = match email.as_str() {
                Some(email) => valid_email(email).await?,
                None => false,
            };
            if !valid {
                errors.add("email", "The email must be a valid email address.");
            }
            if php_size(email) > 255 {
                errors.add(
                    "email",
                    "The email must not be greater than 255 characters.",
                );
            }
            if taken_by_another(User::email, email, user_id).await? {
                errors.add("email", "The email has already been taken.");
            }
        }

        if let Some(bio) = validatable(data, "bio").filter(|bio| !bio.is_null())
            && !bio.is_string()
        {
            errors.add("bio", "The bio must be a string.");
        }

        if let Some(image) = validatable(data, "image").filter(|image| !image.is_null()) {
            if !image.is_string() {
                errors.add("image", "The image must be a string.");
            }
            let valid = match image.as_str() {
                Some(image) => valid_url(image).await?,
                None => false,
            };
            if !valid {
                errors.add("image", "The image must be a valid URL.");
            }
        }

        if !errors.is_empty() {
            return Ok(Err(errors));
        }

        let text = |name: &str| {
            data.get(name)
                .map(|value| value.as_str().map(str::to_owned))
        };
        Ok(Ok(Self {
            username: text("username").flatten(),
            email: text("email").flatten(),
            bio: text("bio"),
            image: text("image"),
        }))
    }

    /// `empty($request->validated())`.
    pub fn is_empty(&self) -> bool {
        self.username.is_none()
            && self.email.is_none()
            && self.bio.is_none()
            && self.image.is_none()
    }
}

/// The value the field's rules run on: `sometimes` skips a missing field, and Laravel skips
/// non-implicit rules for a string PHP's `trim()` empties.
fn validatable<'a>(data: &'a Map<String, Value>, attribute: &str) -> Option<&'a Value> {
    data.get(attribute).filter(|value| match value {
        Value::String(string) => !string
            .trim_matches([' ', '\t', '\n', '\r', '\0', '\u{b}'])
            .is_empty(),
        _ => true,
    })
}

/// `Rule::unique('users', $column)->ignore($user->getKey())`.
async fn taken_by_another(
    column: Column<User, String>,
    value: &Value,
    user_id: i64,
) -> laravel::Result<bool> {
    let Some(binding) = unique_binding(value) else {
        return Ok(false);
    };

    Ok(User::query()
        .filter(column.eq(binding))
        .filter(User::id.ne(user_id))
        .first()
        .await?
        .is_some())
}
