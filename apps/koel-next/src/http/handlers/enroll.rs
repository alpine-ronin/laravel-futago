use std::fmt::Write as _;

use laravel::config::Section;
use laravel::http::StatusCode;
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::{php_json_response, unauthenticated};
use super::remote::{APP_NAME, KoelGlobals};
use crate::http::guards;
use crate::models::user::{self, AuditContext};

/// The length of `TwoFactorAuth::createSecret()`: 160 bits, 5 per base32 character.
const SECRET_LENGTH: usize = 32;

/// `TwoFactor\EnrollController`: `auth` answers a guest before `#[DisabledInDemo]` refuses everyone
/// but admins. Enrolling again before confirming replaces the secret.
pub async fn store(koel: Section<KoelGlobals>, request: Request) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };
    if koel.demo && user::role(user_id).await? != "admin" {
        return Ok(exception_response(
            StatusCode::FORBIDDEN,
            "This action is disabled in demo mode.",
        ));
    }

    let Some(two_factor) = user::two_factor(user_id).await? else {
        return Ok(unauthenticated());
    };
    if two_factor.confirmed {
        return Ok(exception_response(StatusCode::UNPROCESSABLE_ENTITY, ""));
    }

    let secret = create_secret();
    let audit = AuditContext {
        user_id: Some(user_id),
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    user::enroll_two_factor(user_id, &two_factor, &secret, &audit).await?;

    let body = Value::Object(Map::from_iter([(
        "provisioning_uri".to_owned(),
        Value::from(provisioning_uri(&two_factor.email, &secret)),
    )]));
    Ok(php_json_response(StatusCode::OK, &body))
}

/// `TwoFactorAuth::createSecret()`. Keeping only the base32 characters of a uniform alphanumeric
/// string leaves each of the 32 equally likely.
fn create_secret() -> String {
    let mut secret = String::with_capacity(SECRET_LENGTH);
    while secret.len() < SECRET_LENGTH {
        let missing = SECRET_LENGTH - secret.len();
        secret.extend(
            laravel::str::random(2 * SECRET_LENGTH)
                .chars()
                .filter(|character| matches!(character, 'A'..='Z' | '2'..='7'))
                .take(missing),
        );
    }
    secret
}

/// `TwoFactorAuth::getQRText()` with the library's default period, algorithm and digits.
fn provisioning_uri(email: &str, secret: &str) -> String {
    format!(
        "otpauth://totp/{}?secret={secret}&issuer={}&period=30&algorithm=SHA1&digits=6",
        raw_url_encode(email),
        raw_url_encode(APP_NAME),
    )
}

/// PHP's `rawurlencode()`: `A-Z a-z 0-9 - _ . ~` stay, the rest is `%XX`.
fn raw_url_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// Laravel's non-debug exception JSON, pretty-printed.
fn exception_response(status: StatusCode, message: &str) -> Response {
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    (status, body).with_header("content-type", "application/json")
}
