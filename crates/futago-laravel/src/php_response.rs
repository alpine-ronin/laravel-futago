//! Typed responses for a body PHP sends as it is: a `JsonResponse` built from an array, or a
//! plain string. A handler returns these instead of an inline string or a `json!` body, and the
//! convention check accepts them.

use laravel::http::StatusCode;
use laravel::prelude::*;
use serde_json::Value;

/// A Laravel `JsonResponse`: `json_encode($data)` with its default flags, so `/` is written `\/`
/// and every non-ASCII character as `\uXXXX`, with `content-type: application/json`. Floats
/// are written as `serde_json` writes them, which can differ from PHP's `serialize_precision`.
pub struct PhpJson(pub StatusCode, pub Value);

impl IntoResponse for PhpJson {
    fn into_response(self) -> Response {
        (self.0, json_encode(&self.1)).with_header("content-type", "application/json")
    }
}

/// A plain string returned from a Laravel route or `response($text)`: Symfony sends it with
/// `content-type: text/html; charset=UTF-8`.
pub struct PhpText(pub StatusCode, pub String);

impl IntoResponse for PhpText {
    fn into_response(self) -> Response {
        (self.0, self.1).with_header("content-type", "text/html; charset=UTF-8")
    }
}

/// `json_encode($value)` with PHP's default flags.
pub fn json_encode(value: &Value) -> String {
    let encoded = value.to_string();
    let mut php = String::with_capacity(encoded.len());
    // `/` and non-ASCII characters only occur inside JSON strings, so no string tracking is needed.
    for character in encoded.chars() {
        match character {
            '/' => php.push_str("\\/"),
            character if character.is_ascii() => php.push(character),
            character => {
                let mut units = [0; 2];
                for unit in character.encode_utf16(&mut units) {
                    php.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    php
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn encodes_slashes_and_non_ascii_as_php_does() {
        assert_eq!(
            json_encode(&json!(["https://koel.test/a", "Café 🎵", null])),
            r#"["https:\/\/koel.test\/a","Caf\u00e9 \ud83c\udfb5",null]"#
        );
        assert_eq!(json_encode(&json!(["\n\"\u{1f}"])), r#"["\n\"\u001f"]"#);
    }

    #[test]
    fn responses_carry_php_content_types() {
        let json = PhpJson(StatusCode::CREATED, json!({"token": "a/b"})).into_response();
        assert_eq!(json.status(), StatusCode::CREATED);
        assert_eq!(json.headers()["content-type"], "application/json");

        let text = PhpText(StatusCode::OK, "OK".to_owned()).into_response();
        assert_eq!(text.headers()["content-type"], "text/html; charset=UTF-8");
    }
}
