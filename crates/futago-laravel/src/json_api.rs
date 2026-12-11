//! What a Laravel JSON API answers for every resource: Eloquent's date format and the
//! `ModelNotFoundException` body.

use laravel::http::StatusCode;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Map, Value};

/// `Model::serializeDate()`: Carbon's `toJSON()`, in UTC with microseconds.
pub fn json_date(timestamp: Option<Timestamp>) -> Value {
    timestamp.map_or(Value::Null, |timestamp| {
        Value::from(timestamp.strftime("%Y-%m-%dT%H:%M:%S.%6fZ").to_string())
    })
}

/// The JSON answer to a `ModelNotFoundException` that the app's `Handler::register()` renders
/// with its own message, such as RealWorld's `models.resource.404`, "Resource not found.".
pub fn model_not_found(message: &str) -> Response {
    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from(message));

    (StatusCode::NOT_FOUND, Json(body)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_serialize_like_carbon_to_json() {
        let timestamp: Timestamp = "2021-05-23T15:08:28.5Z".parse().unwrap();

        assert_eq!(json_date(Some(timestamp)), Value::from("2021-05-23T15:08:28.500000Z"));
        assert_eq!(json_date(None), Value::Null);
    }
}
