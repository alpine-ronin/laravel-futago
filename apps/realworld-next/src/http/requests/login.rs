use serde_json::{Map, Value};

use super::new_user::valid_email;
use super::validation::ValidationErrors;

/// `LoginRequest::rules()`: `email` is `required|string|email`, `password` `required|string`.
pub async fn validate_login(
    data: &Map<String, Value>,
) -> laravel::Result<Result<(String, String), ValidationErrors>> {
    let mut errors = ValidationErrors::default();

    if let Some(email) = errors.required(data, "email") {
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
    }

    if let Some(password) = errors.required(data, "password")
        && !password.is_string()
    {
        errors.add("password", "The password must be a string.");
    }

    if !errors.is_empty() {
        return Ok(Err(errors));
    }

    let field = |name: &str| data[name].as_str().unwrap_or_default().to_owned();
    Ok(Ok((field("email"), field("password"))))
}
