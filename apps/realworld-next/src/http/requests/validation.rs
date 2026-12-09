use laravel::http::StatusCode;
use laravel::prelude::*;
use serde_json::{Map, Value};

#[derive(Debug, Default)]
pub struct ValidationErrors(Map<String, Value>);

impl ValidationErrors {
    /// The `required` rule; a missing or failed field skips its other rules.
    pub fn required<'a>(
        &mut self,
        data: &'a Map<String, Value>,
        attribute: &str,
    ) -> Option<&'a Value> {
        let value = data.get(attribute).filter(|value| php_required(value));
        if value.is_none() {
            self.add(attribute, &format!("The {attribute} field is required."));
        }

        value
    }

    pub fn add(&mut self, attribute: &str, message: &str) {
        let messages = self
            .0
            .entry(attribute.to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(messages) = messages
            && !messages
                .iter()
                .any(|existing| existing.as_str() == Some(message))
        {
            messages.push(Value::from(message));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// `validateRequired()`: not null, not a string PHP's `trim()` empties, not an empty array.
fn php_required(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(string) => !string
            .trim_matches([' ', '\t', '\n', '\r', '\0', '\u{b}'])
            .is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::Bool(_) | Value::Number(_) => true,
    }
}

/// The 422 body: `message`, then `errors`.
pub struct ValidationErrorResponse {
    pub message: String,
    pub errors: Map<String, Value>,
}

impl ValidationErrorResponse {
    /// A `422` a controller builds itself, with `trans('validation.invalid')` as its message.
    pub fn invalid(errors: ValidationErrors) -> Self {
        Self {
            message: "The given data was invalid.".to_owned(),
            errors: errors.0,
        }
    }
}

impl From<ValidationErrors> for ValidationErrorResponse {
    /// `message` is `ValidationException::summarize()`.
    fn from(errors: ValidationErrors) -> Self {
        let messages: Vec<&str> = errors
            .0
            .values()
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let message = match messages.split_first() {
            None => "The given data was invalid.".to_owned(),
            Some((first, [])) => (*first).to_owned(),
            Some((first, [_])) => format!("{first} (and 1 more error)"),
            Some((first, rest)) => format!("{first} (and {} more errors)", rest.len()),
        };

        Self {
            message,
            errors: errors.0,
        }
    }
}

impl IntoResponse for ValidationErrorResponse {
    fn into_response(self) -> Response {
        let mut body = Map::new();
        body.insert("message".to_owned(), Value::from(self.message));
        body.insert("errors".to_owned(), Value::Object(self.errors));

        (StatusCode::UNPROCESSABLE_ENTITY, Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn messages_are_kept_once_per_attribute() {
        let mut errors = ValidationErrors::default();
        errors.add("password", "The password must be a string.");
        errors.add("password", "The password must be a string.");
        errors.add("password", "The password must be at least 8 characters.");

        let response = ValidationErrorResponse::from(errors);
        assert_eq!(
            response.message,
            "The password must be a string. (and 1 more error)"
        );
        assert_eq!(
            Value::Object(response.errors),
            json!({ "password": [
                "The password must be a string.",
                "The password must be at least 8 characters.",
            ] })
        );
    }
}
