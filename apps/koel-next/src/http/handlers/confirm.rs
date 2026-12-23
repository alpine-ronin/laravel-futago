use futago_laravel::form_request::wrapped_input;
use laravel::config::Section;
use laravel::http::StatusCode;
use laravel::mail::{self, Mailable, Message};
use laravel::prelude::*;
use serde_json::{Map, Value};
use subtle::ConstantTimeEq as _;

use super::profile::{php_json_response, php_truthy_str, unauthenticated};
use super::remote::{APP_NAME, KoelGlobals};
use crate::http::guards;
use crate::models::user::{self, AuditContext, TwoFactor};

/// `TwoFactorAuthenticator::RECOVERY_CODE_COUNT`.
const RECOVERY_CODE_COUNT: usize = 8;

/// `RecoveryCodeFactory::generateCode()`'s length, without its spaces.
const RECOVERY_CODE_LENGTH: usize = 32;

const BASE32_ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// The seconds a one-time password lasts.
const TOTP_PERIOD: i64 = 30;

/// The `TwoFactorEnabled` mail, with the community edition's branding.
#[derive(Debug, Clone)]
pub struct TwoFactorEnabled {
    pub name: String,
}

impl Mailable for TwoFactorEnabled {
    fn build(&self) -> laravel::Result<Message> {
        let enabled =
            format!("Two-factor authentication was turned on for your {APP_NAME} account.");
        let unexpected = "If this wasn't expected, change your password right away.";

        Ok(Message::new()
            .subject("Two-factor authentication was turned on")
            .html(format!(
                "<!DOCTYPE html>\n<html lang=\"en\">\n<head><meta charset=\"utf-8\"></head>\n<body>\n\
                 <p>Hey {},</p>\n<p>{enabled}</p>\n<p>{unexpected}</p>\n</body>\n</html>\n",
                escape(&self.name)
            ))
            .text(format!(
                "Hey {},\n\n{enabled}\n\n{unexpected}\n",
                self.name
            )))
    }
}

/// `TwoFactor\ConfirmController`: `auth` answers a guest, then `#[DisabledInDemo]` refuses everyone
/// but admins, then `CodeBearingRequest` validates the code.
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

    let code = match validated_code(&request) {
        Ok(code) => code,
        Err(message) => return Ok(validation_failed(message)),
    };
    let Some(mut two_factor) = user::two_factor(user_id).await? else {
        return Ok(unauthenticated());
    };
    let audit = AuditContext {
        user_id: Some(user_id),
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };

    match confirm(user_id, &mut two_factor, &code, &audit).await {
        Ok(Some(codes)) => Ok(php_json_response(
            StatusCode::OK,
            &object([("recovery_codes", Value::from(codes))]),
        )),
        Ok(None) => Ok(php_json_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            &object([("message", Value::from("Invalid code."))]),
        )),
        Err(error) => {
            laravel::report(error);
            Ok(exception_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Server Error",
            ))
        }
    }
}

/// The new recovery codes of the user, whose two-factor is now on, `None` when the code is invalid.
async fn confirm(
    user_id: i64,
    two_factor: &mut TwoFactor,
    code: &str,
    audit: &AuditContext,
) -> laravel::Result<Option<Vec<String>>> {
    if !verify(user_id, two_factor, code, audit).await? {
        return Ok(None);
    }

    let codes: Vec<String> = (0..RECOVERY_CODE_COUNT)
        .map(|_| generate_recovery_code())
        .collect();
    user::confirm_two_factor(user_id, two_factor, Value::from(codes.as_slice()), audit).await?;
    notify_two_factor_enabled(two_factor).await;
    Ok(Some(codes))
}

/// `SecurityNoticeService::notifyTwoFactorEnabled()`: nothing without a real mailer, and a failure
/// is only reported. Sent now, as on Koel's `sync` queue.
async fn notify_two_factor_enabled(user: &TwoFactor) {
    if ["", "log", "array"].contains(&laravel::config().mail.default.as_str()) {
        return;
    }

    let notice = TwoFactorEnabled {
        name: user.name.clone(),
    };
    if let Err(error) = mail::to(&user.email).send(notice).await {
        laravel::report(error);
    }
}

/// `TwoFactorAuthenticator::verify()`: a one-time password, or a recovery code, which is consumed
/// in a save of its own, with its own audit.
async fn verify(
    user_id: i64,
    two_factor: &mut TwoFactor,
    code: &str,
    audit: &AuditContext,
) -> laravel::Result<bool> {
    if let Some(secret) = two_factor.secret()?.filter(|secret| php_truthy_str(secret))
        && verify_totp(&secret, code, laravel::now().timestamp().as_second())?
    {
        return Ok(true);
    }

    let mut recovery_codes = two_factor.recovery_codes()?;
    let code = normalize_recovery_code(code);
    let Some(index) = recovery_codes
        .iter()
        .position(|stored| stored.as_str() == Some(code.as_str()))
    else {
        return Ok(false);
    };
    recovery_codes.remove(index);
    user::save_recovery_codes(user_id, two_factor, Value::Array(recovery_codes), audit).await?;
    Ok(true)
}

fn generate_recovery_code() -> String {
    in_groups_of_four(&laravel::str::random(RECOVERY_CODE_LENGTH).to_ascii_uppercase())
}

/// `TwoFactorAuthenticator::normalizeRecoveryCode()`, whose `\s` is ASCII only and includes the
/// vertical tab.
fn normalize_recovery_code(code: &str) -> String {
    let code: String = code
        .chars()
        .filter(|character| !matches!(character, ' ' | '\t'..='\r'))
        .collect();
    in_groups_of_four(&code)
}

fn in_groups_of_four(code: &str) -> String {
    let characters: Vec<char> = code.chars().collect();
    characters
        .chunks(4)
        .map(String::from_iter)
        .collect::<Vec<_>>()
        .join(" ")
}

/// `TwoFactorAuth::verifyCode()`: the current password, the previous or the next one. All three
/// are compared whichever matches, against timing attacks.
fn verify_totp(secret: &str, code: &str, timestamp: i64) -> laravel::Result<bool> {
    let key = base32_decode(secret)?;
    let slice = timestamp.div_euclid(TOTP_PERIOD);
    let is_valid = [slice - 1, slice, slice + 1]
        .into_iter()
        .map(|slice| totp(&key, slice).as_bytes().ct_eq(code.as_bytes()))
        .fold(subtle::Choice::from(0), |valid, matches| valid | matches);
    Ok(is_valid.into())
}

/// RFC 6238 with SHA-1 and 6 digits.
fn totp(key: &[u8], slice: i64) -> String {
    let hash = hmac_sha1(key, &slice.to_be_bytes());
    let offset = usize::from(hash[19] & 0x0f);
    let value = u32::from_be_bytes([
        hash[offset],
        hash[offset + 1],
        hash[offset + 2],
        hash[offset + 3],
    ]);
    format!("{:06}", (value & 0x7fff_ffff) % 1_000_000)
}

/// `TwoFactorAuth::base32Decode()`: `=` is skipped anywhere, and so are the last bits when they
/// don't make a byte.
fn base32_decode(secret: &str) -> laravel::Result<Vec<u8>> {
    let mut decoded = Vec::with_capacity(secret.len() * 5 / 8);
    let (mut buffer, mut bits) = (0_u32, 0);
    for character in secret.bytes().filter(|character| *character != b'=') {
        let Some(value) = (0_u32..)
            .zip(BASE32_ALPHABET)
            .find_map(|(value, letter)| (*letter == character).then_some(value))
        else {
            return Err(laravel::Error::msg("Invalid base32 string"));
        };
        buffer = (buffer << 5) | value;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            decoded.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Ok(decoded)
}

/// RFC 2104 HMAC over SHA-1.
fn hmac_sha1(key: &[u8], message: &[u8]) -> [u8; 20] {
    let mut block = [0_u8; 64];
    if key.len() > block.len() {
        block[..20].copy_from_slice(&sha1(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }

    let mut inner = block.map(|byte| byte ^ 0x36).to_vec();
    inner.extend_from_slice(message);
    let mut outer = block.map(|byte| byte ^ 0x5c).to_vec();
    outer.extend_from_slice(&sha1(&inner));
    sha1(&outer)
}

/// FIPS 180-4 SHA-1. The `sha1` crate is not a dependency of this app, and
/// `futago_laravel::legacy_rate_limiter::sha1_hex` only takes UTF-8, which an HMAC block is not.
fn sha1(message: &[u8]) -> [u8; 20] {
    let mut padded = message.to_vec();
    padded.push(0x80);
    padded.resize(padded.len().next_multiple_of(64), 0);
    if padded.len() < message.len() + 9 {
        padded.resize(padded.len() + 64, 0);
    }
    let length_at = padded.len() - 8;
    padded[length_at..].copy_from_slice(&(message.len() as u64 * 8).to_be_bytes());

    let mut state: [u32; 5] = [
        0x6745_2301,
        0xefcd_ab89,
        0x98ba_dcfe,
        0x1032_5476,
        0xc3d2_e1f0,
    ];
    for block in padded.as_chunks::<64>().0 {
        let mut words = [0_u32; 80];
        for (word, bytes) in words.iter_mut().zip(block.as_chunks::<4>().0) {
            *word = u32::from_be_bytes(*bytes);
        }
        for i in 16..80 {
            words[i] = (words[i - 3] ^ words[i - 8] ^ words[i - 14] ^ words[i - 16]).rotate_left(1);
        }

        let [mut a, mut b, mut c, mut d, mut e] = state;
        for (round, word) in words.into_iter().enumerate() {
            let (mixed, constant) = match round {
                0..20 => ((b & c) | (!b & d), 0x5a82_7999),
                20..40 => (b ^ c ^ d, 0x6ed9_eba1),
                40..60 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6_u32),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(mixed)
                .wrapping_add(e)
                .wrapping_add(constant)
                .wrapping_add(word);
            (a, b, c, d, e) = (next, a, b.rotate_left(30), c, d);
        }
        for (total, value) in state.iter_mut().zip([a, b, c, d, e]) {
            *total = total.wrapping_add(value);
        }
    }

    let mut hash = [0_u8; 20];
    for (bytes, value) in hash.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        *bytes = value.to_be_bytes();
    }
    hash
}

/// `CodeBearingRequest`: `code` is `required` then `string`; a failed `required` stops the field's
/// other rules.
fn validated_code(request: &Request) -> Result<String, &'static str> {
    let mut input = wrapped_input(request, "code");
    if input.is_empty() {
        return Err("The code field is required.");
    }

    match input.remove("0") {
        Some(Value::String(code)) if !code_is_array(request) => Ok(code),
        _ => Err("The code must be a string."),
    }
}

/// Whether `code` is an array, which `wrapped_input()` makes look like a lone scalar. The body's
/// `code` wins over the query string's.
fn code_is_array(request: &Request) -> bool {
    let content_type = request.header("content-type").unwrap_or_default();
    let body = request
        .content()
        .map(|bytes| bytes.as_ref())
        .unwrap_or_default();

    let from_body = if content_type.contains("/json") || content_type.contains("+json") {
        serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|input| {
                input
                    .get("code")
                    .map(|code| code.is_array() || code.is_object())
            })
    } else if content_type
        .to_ascii_lowercase()
        .starts_with("application/x-www-form-urlencoded")
    {
        last_code_is_array(&String::from_utf8_lossy(body))
    } else {
        None
    };

    from_body
        .or_else(|| last_code_is_array(request.uri().query().unwrap_or_default()))
        .unwrap_or(false)
}

/// Whether the last `code` of URL-encoded input is a `code[…]`, `None` when it has no `code`.
fn last_code_is_array(input: &str) -> Option<bool> {
    input.rsplit('&').find_map(|pair| {
        let name = pair.split('=').next().unwrap_or_default();
        let name = name
            .replace("%5B", "[")
            .replace("%5b", "[")
            .replace("%5D", "]")
            .replace("%5d", "]");
        match name.strip_prefix("code")? {
            "" => Some(false),
            rest => (rest.starts_with('[') && rest.contains(']')).then_some(true),
        }
    })
}

/// Laravel's `ValidationException` rendered as JSON for the `code` field.
fn validation_failed(message: &str) -> Response {
    let body = object([
        ("message", Value::from(message)),
        ("errors", object([("code", Value::from(vec![message]))])),
    ]);
    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &body)
}

fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Object(Map::from_iter(
        fields.map(|(key, value)| (key.to_owned(), value)),
    ))
}

/// Laravel's non-debug exception JSON, pretty-printed.
fn exception_response(status: StatusCode, message: &str) -> Response {
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    (status, body).with_header("content-type", "application/json")
}

/// Blade's `{{ }}`: `htmlspecialchars()` with `ENT_QUOTES`.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#039;")
}

#[cfg(test)]
mod tests {
    use futago_laravel::legacy_rate_limiter::sha1_hex;

    use super::*;

    /// RFC 6238's `12345678901234567890`.
    const SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

    #[test]
    fn sha1_pads_every_message_length_like_the_shared_one() {
        for length in 0..200 {
            let message = "a".repeat(length);
            assert_eq!(
                hex::encode(sha1(message.as_bytes())),
                sha1_hex(&message),
                "{length} bytes",
            );
        }
    }

    #[test]
    fn hmac_sha1_hashes_a_key_longer_than_a_block() {
        // RFC 2202, test case 6.
        let hash = hmac_sha1(
            &[0xaa; 80],
            b"Test Using Larger Than Block-Size Key - Hash Key First",
        );
        assert_eq!(
            hex::encode(hash),
            "aa4ae5e15272d00e95705637ce8a3b55ed402112"
        );
    }

    #[test]
    fn one_time_passwords_match_rfc_6238_one_period_early_or_late() {
        for (timestamp, code, is_valid) in [
            (1_111_111_109, "081804", true),
            (20_000_000_000, "353130", true),
            // The code of the period from 30 to 59.
            (0, "287082", true),
            (89, "287082", true),
            (90, "287082", false),
            (59, "87082", false),
        ] {
            assert_eq!(
                verify_totp(SECRET, code, timestamp).unwrap(),
                is_valid,
                "{code} at {timestamp}"
            );
        }
    }
}
