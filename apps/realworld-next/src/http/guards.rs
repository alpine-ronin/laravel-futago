//! `App\Auth\JwtGuard`, the PHP app's default `api` guard: it accepts the tokens that
//! `App\Jwt\Generator` signs, so a token PHP issued authenticates on both apps.

use hmac::{Hmac, KeyInit, Mac};
use laravel::auth::RequestGuard;
use laravel::container::singleton;
use laravel::prelude::*;
use serde_json::{Map, Value};
use sha2::Sha256;

use crate::models::User;

#[singleton]
pub struct JwtGuard;

impl RequestGuard for JwtGuard {
    type User = User;

    /// `JwtGuard::user()`: the token's subject, or `None` when the request carries no token or a
    /// token that doesn't parse, isn't signed with `APP_KEY`, has the wrong headers or expired.
    async fn user(&self, request: &Request) -> laravel::Result<Option<User>> {
        let Some(token) = token_for_request(request) else {
            return Ok(None);
        };
        let Some(jwt) = Jwt::parse(&token) else {
            return Ok(None);
        };

        let Some(key) = laravel::config().app.key.clone() else {
            return Err(laravel::Error::msg("No APP_KEY specified."));
        };
        let now = laravel::now().timestamp().as_microsecond();
        if !jwt.is_signed_with(key.as_bytes()) || !jwt.has_valid_headers() || !jwt.is_unexpired(now)
        {
            return Ok(None);
        }

        let Some(id) = jwt.subject_id() else {
            return Ok(None);
        };

        User::find(id).await
    }
}

/// `getTokenForRequest()`: the `Authorization: Token` header, then the `token` query parameter.
/// PHP falls back to a `token` body field last; a request guard can't read the body.
/// `App\Jwt\Generator::token()`. Carbon's `addSeconds()` moves `$now` too, so `iat` equals `exp`.
pub fn issue_token(user_id: i64) -> laravel::Result<String> {
    let Some(key) = laravel::config().app.key.clone() else {
        return Err(laravel::Error::msg("No APP_KEY specified."));
    };
    let expires_at = laravel::now().timestamp().as_second() + jwt_expiration();
    let data = format!(
        "{}.{}",
        php_base64_encode(br#"{"alg":"HS256","typ":"JWT"}"#),
        php_base64_encode(
            format!(r#"{{"sub":{user_id},"iat":{expires_at},"exp":{expires_at}}}"#).as_bytes()
        ),
    );

    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("HMAC accepts any key");
    mac.update(data.as_bytes());

    Ok(format!(
        "{data}.{}",
        php_base64_encode(hex::encode(mac.finalize().into_bytes()).as_bytes())
    ))
}

/// `config('jwt.expiration')`: `(int) env('JWT_EXPIRATION', 3600)`.
fn jwt_expiration() -> i64 {
    let Ok(value) = std::env::var("JWT_EXPIRATION") else {
        return 3600;
    };
    let value = match value.to_ascii_lowercase().as_str() {
        "true" | "(true)" => return 1,
        "false" | "(false)" | "empty" | "(empty)" | "null" | "(null)" => return 0,
        _ => value,
    };
    let value = value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(&value);

    php_string_to_int(value)
}

fn token_for_request(request: &Request) -> Option<String> {
    let header = request
        .header("authorization")
        .and_then(|value| value.strip_prefix("Token "))
        .filter(|token| !php_empty(token));
    if let Some(token) = header {
        return Some(token.to_owned());
    }

    request.uri().query().and_then(query_token)
}

/// The last `token` query value after PHP's `TrimStrings` and `ConvertEmptyStringsToNull`.
fn query_token(query: &str) -> Option<String> {
    let value = form_urlencoded::parse(query.as_bytes())
        .filter(|(key, _)| key == "token")
        .last()?
        .1;
    let trimmed = value.trim_matches(|c: char| c.is_whitespace() || c == '\u{FEFF}');

    (!php_empty(trimmed)).then(|| trimmed.to_owned())
}

/// PHP's `empty()` on a string.
fn php_empty(value: &str) -> bool {
    value.is_empty() || value == "0"
}

/// `App\Jwt\Token` as `App\Jwt\Parser` builds it.
#[derive(Debug)]
struct Jwt {
    header: Map<String, Value>,
    claims: Map<String, Value>,
    signature: Vec<u8>,
}

impl Jwt {
    /// `Parser::parse()`: three strict-base64 parts, the first two JSON arrays. The header is
    /// merged over the default `{"alg":"HS256","typ":"JWT"}`, as `Token`'s constructor does.
    fn parse(token: &str) -> Option<Self> {
        let parts: Vec<&str> = token.split('.').collect();
        let [header, claims, signature] = parts.as_slice() else {
            return None;
        };

        let header = php_base64_decode(header)?;
        let claims = php_base64_decode(claims)?;
        let signature = php_base64_decode(signature)?;

        let mut merged = Map::new();
        merged.insert("alg".to_owned(), Value::from("HS256"));
        merged.insert("typ".to_owned(), Value::from("JWT"));
        merged.extend(json_array(&header)?);

        Some(Self {
            header: merged,
            claims: json_array(&claims)?,
            signature,
        })
    }

    /// `Validator`'s `hash_equals(Generator::signature($token), $signature)`: the hex HMAC-SHA256,
    /// keyed with the `APP_KEY` string itself, of the re-encoded header and claims.
    fn is_signed_with(&self, key: &[u8]) -> bool {
        let data = format!(
            "{}.{}",
            php_base64_encode(php_json_encode_map(&self.header).as_bytes()),
            php_base64_encode(php_json_encode_map(&self.claims).as_bytes()),
        );

        // Only lowercase hex can equal PHP's `hash_hmac` output; decoding it lets `verify_slice`
        // compare in constant time.
        let lowercase_hex = self.signature.len() == 64
            && self
                .signature
                .iter()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte));
        let Some(signature) = lowercase_hex
            .then(|| hex::decode(&self.signature).ok())
            .flatten()
        else {
            return false;
        };

        let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key");
        mac.update(data.as_bytes());
        mac.verify_slice(&signature).is_ok()
    }

    fn has_valid_headers(&self) -> bool {
        self.header.get("alg") == Some(&Value::from("HS256"))
            && self.header.get("typ") == Some(&Value::from("JWT"))
    }

    /// A zero `exp` is refused; otherwise `exp`, at second precision, must not be before now,
    /// which Carbon reads with microseconds.
    fn is_unexpired(&self, now_microseconds: i64) -> bool {
        let expires_at = self.claims.get("exp").map_or(0, php_int);

        expires_at != 0 && i128::from(expires_at) * 1_000_000 >= i128::from(now_microseconds)
    }

    /// The `sub` claim as a user id. PHP binds a string subject as is, so a non-numeric one makes
    /// PostgreSQL fail there; such a token needs `APP_KEY` to be signed, so here it is refused.
    fn subject_id(&self) -> Option<i64> {
        match self.claims.get("sub")? {
            Value::Number(number) => number.as_i64(),
            Value::String(subject) => subject.parse().ok(),
            _ => None,
        }
    }
}

/// `json_decode($part, true)` when it yields an array: a JSON object, or a list keyed `0..n`.
fn json_array(bytes: &[u8]) -> Option<Map<String, Value>> {
    match serde_json::from_slice(bytes).ok()? {
        Value::Object(map) => Some(map),
        Value::Array(items) => Some(
            items
                .into_iter()
                .enumerate()
                .map(|(index, item)| (index.to_string(), item))
                .collect(),
        ),
        _ => None,
    }
}

/// `base64_decode($value, true)`: the standard alphabet; spaces, tabs and line breaks skipped;
/// padding optional but, when present, complete and last; leftover bits ignored.
fn php_base64_decode(value: &str) -> Option<Vec<u8>> {
    let mut decoded = Vec::with_capacity(value.len() * 3 / 4);
    let (mut buffer, mut bits, mut symbols, mut padding) = (0_u32, 0_u32, 0_usize, 0_usize);

    for byte in value.bytes() {
        let sextet = match byte {
            b'=' => {
                padding += 1;
                continue;
            }
            b' ' | b'\t' | b'\r' | b'\n' => continue,
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        if padding > 0 {
            return None;
        }

        symbols += 1;
        buffer = (buffer << 6) | u32::from(sextet);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            decoded.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }

    if symbols % 4 == 1 || (padding > 0 && (padding > 2 || (symbols + padding) % 4 != 0)) {
        return None;
    }

    Some(decoded)
}

fn php_base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let triple = chunk
            .iter()
            .enumerate()
            .fold(0_u32, |triple, (index, byte)| {
                triple | (u32::from(*byte) << (16 - 8 * index))
            });
        for index in 0..4 {
            if index <= chunk.len() {
                encoded.push(char::from(
                    ALPHABET[(triple >> (18 - 6 * index)) as usize & 63],
                ));
            } else {
                encoded.push('=');
            }
        }
    }

    encoded
}

/// `json_encode()` with no flags, as `Collection::toJson()` calls it on a decoded array.
fn php_json_encode_map(map: &Map<String, Value>) -> String {
    let is_list = map
        .keys()
        .enumerate()
        .all(|(index, key)| *key == index.to_string());
    let mut encoded = String::new();

    if is_list {
        encoded.push('[');
        for (index, value) in map.values().enumerate() {
            if index > 0 {
                encoded.push(',');
            }
            php_json_encode_value(value, &mut encoded);
        }
        encoded.push(']');
    } else {
        encoded.push('{');
        for (index, (key, value)) in map.iter().enumerate() {
            if index > 0 {
                encoded.push(',');
            }
            php_json_encode_string(key, &mut encoded);
            encoded.push(':');
            php_json_encode_value(value, &mut encoded);
        }
        encoded.push('}');
    }

    encoded
}

fn php_json_encode_value(value: &Value, encoded: &mut String) {
    match value {
        Value::Null => encoded.push_str("null"),
        Value::Bool(flag) => encoded.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => match number.as_f64().filter(|_| number.is_f64()) {
            Some(float) => encoded.push_str(&php_float(float)),
            None => encoded.push_str(&number.to_string()),
        },
        Value::String(string) => php_json_encode_string(string, encoded),
        Value::Array(items) => {
            encoded.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    encoded.push(',');
                }
                php_json_encode_value(item, encoded);
            }
            encoded.push(']');
        }
        Value::Object(map) => encoded.push_str(&php_json_encode_map(map)),
    }
}

/// A float as `json_encode` writes it with `serialize_precision = -1`.
fn php_float(float: f64) -> String {
    if float.fract() == 0.0 && float.abs() < 1e15 {
        return format!("{float:.0}");
    }

    let shortest = format!("{float:e}");
    let (mantissa, exponent) = shortest.split_once('e').expect("`{:e}` has an exponent");
    let exponent: i32 = exponent.parse().expect("`{:e}` writes a decimal exponent");
    if (-5..15).contains(&exponent) {
        return format!("{float}");
    }

    let mantissa = if mantissa.contains('.') {
        mantissa.to_owned()
    } else {
        format!("{mantissa}.0")
    };
    format!(
        "{mantissa}e{}{}",
        if exponent < 0 { '-' } else { '+' },
        exponent.abs()
    )
}

/// A string as `json_encode` writes it: `/` escaped, non-ASCII as lowercase `\u` UTF-16 units.
fn php_json_encode_string(string: &str, encoded: &mut String) {
    encoded.push('"');
    for character in string.chars() {
        match character {
            '"' => encoded.push_str("\\\""),
            '\\' => encoded.push_str("\\\\"),
            '/' => encoded.push_str("\\/"),
            '\u{8}' => encoded.push_str("\\b"),
            '\u{c}' => encoded.push_str("\\f"),
            '\n' => encoded.push_str("\\n"),
            '\r' => encoded.push_str("\\r"),
            '\t' => encoded.push_str("\\t"),
            ' '..='~' => encoded.push(character),
            _ => {
                let mut units = [0_u16; 2];
                for unit in character.encode_utf16(&mut units) {
                    encoded.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    encoded.push('"');
}

/// PHP's `(int)` cast.
fn php_int(value: &Value) -> i64 {
    match value {
        Value::Null => 0,
        Value::Bool(flag) => i64::from(*flag),
        Value::Number(number) => number
            .as_i64()
            .unwrap_or_else(|| number.as_f64().map_or(0, |float| float as i64)),
        Value::String(string) => php_string_to_int(string),
        Value::Array(items) => i64::from(!items.is_empty()),
        Value::Object(map) => i64::from(!map.is_empty()),
    }
}

/// `(int)` on a string: its leading numeric part after whitespace, read as a float when it has a
/// fraction or an exponent.
fn php_string_to_int(string: &str) -> i64 {
    let trimmed = string.trim_start_matches([' ', '\t', '\n', '\r', '\u{b}', '\u{c}']);
    let bytes = trimmed.as_bytes();
    let digits_from = |start: usize| {
        bytes[start..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count()
            + start
    };

    let mut end = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let integer_end = digits_from(end);
    let mut has_digits = integer_end > end;
    end = integer_end;
    let mut is_float = false;

    if bytes.get(end) == Some(&b'.') {
        let fraction_end = digits_from(end + 1);
        if has_digits || fraction_end > end + 1 {
            has_digits = true;
            is_float = true;
            end = fraction_end;
        }
    }
    if has_digits && matches!(bytes.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let exponent_end = digits_from(end + 1 + sign);
        if exponent_end > end + 1 + sign {
            is_float = true;
            end = exponent_end;
        }
    }
    if !has_digits {
        return 0;
    }

    let number = &trimmed[..end];
    if is_float {
        number.parse::<f64>().map_or(0, |float| float as i64)
    } else {
        number
            .parse::<i64>()
            .unwrap_or_else(|_| number.parse::<f64>().map_or(0, |float| float as i64))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const HEADER: &str = r#"{"alg":"HS256","typ":"JWT"}"#;

    fn sign(header: &str, claims: &str, key: &str) -> String {
        let data = format!(
            "{}.{}",
            php_base64_encode(header.as_bytes()),
            php_base64_encode(claims.as_bytes())
        );
        let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).unwrap();
        mac.update(data.as_bytes());

        format!(
            "{data}.{}",
            php_base64_encode(hex::encode(mac.finalize().into_bytes()).as_bytes())
        )
    }

    #[test]
    fn base64_decode_follows_php_strict_mode() {
        let decode =
            |value| php_base64_decode(value).map(|bytes| String::from_utf8(bytes).unwrap());

        assert_eq!(decode("YQ").as_deref(), Some("a"));
        assert_eq!(decode("Y Q==").as_deref(), Some("a"));
        assert_eq!(decode("YQ==\n").as_deref(), Some("a"));
        assert_eq!(decode("YR==").as_deref(), Some("a"));
        for refused in ["YQ=", "YQ==YQ==", "Y-Q=", "=YQ", "YQ===", "Y"] {
            assert_eq!(decode(refused), None, "{refused}");
        }
    }

    #[test]
    fn base64_encode_pads_like_php() {
        assert_eq!(php_base64_encode(b"a"), "YQ==");
        assert_eq!(php_base64_encode(b"ab"), "YWI=");
        assert_eq!(php_base64_encode(b"abc"), "YWJj");
    }

    #[test]
    fn json_encode_matches_php_default_flags() {
        let value = json!({
            "a": "\u{e9}/\u{1}\u{1F600}",
            "b": 1.0,
            "c": [],
            "d": {},
            "e": 0.1,
            "f": 1e25,
        });
        let Value::Object(map) = value else {
            unreachable!()
        };

        // `json_decode(..., true)` turns `{}` into an empty array, which PHP writes back as `[]`.
        assert_eq!(
            php_json_encode_map(&map),
            concat!(
                r#"{"a":""#,
                r"\u00e9\/\u0001\ud83d\ude00",
                r#"","b":1,"c":[],"d":[],"e":0.1,"f":1.0e+25}"#
            )
        );
    }

    #[test]
    fn int_cast_reads_the_leading_number() {
        for (value, expected) in [
            (json!("12abc"), 12),
            (json!(" 12"), 12),
            (json!("1e3"), 1000),
            (json!(1.9e3), 1900),
            (json!("0x1A"), 0),
            (json!(true), 1),
            (json!([1]), 1),
            (json!(null), 0),
        ] {
            assert_eq!(php_int(&value), expected, "{value}");
        }
    }

    #[test]
    fn query_token_is_trimmed_and_empty_is_absent() {
        assert_eq!(query_token("token=+abc+&x=1").as_deref(), Some("abc"));
        assert_eq!(query_token("token=a&token=b").as_deref(), Some("b"));
        assert_eq!(query_token("token=0"), None);
        assert_eq!(query_token("token=%20"), None);
        assert_eq!(query_token("other=a"), None);
    }

    #[test]
    fn a_signed_token_verifies_and_a_tampered_one_does_not() {
        let token = sign(HEADER, r#"{"sub":3,"iat":200,"exp":200}"#, "base64:key");
        let jwt = Jwt::parse(&token).unwrap();

        assert!(jwt.is_signed_with(b"base64:key"));
        assert!(!jwt.is_signed_with(b"base64:other"));
        assert!(jwt.has_valid_headers());
        assert_eq!(jwt.subject_id(), Some(3));
        assert!(jwt.is_unexpired(200_000_000));
        assert!(!jwt.is_unexpired(200_000_001));

        let other = sign(HEADER, r#"{"sub":4,"iat":200,"exp":200}"#, "base64:key");
        let forged = format!(
            "{}.{}",
            other.rsplit_once('.').unwrap().0,
            token.rsplit_once('.').unwrap().1
        );
        assert!(!Jwt::parse(&forged).unwrap().is_signed_with(b"base64:key"));
    }

    #[test]
    fn the_signature_covers_the_header_merged_over_the_defaults() {
        let signed = sign(HEADER, r#"{"sub":1,"exp":5}"#, "k");
        let (_, rest) = signed.split_once('.').unwrap();
        let without_alg = format!("{}.{rest}", php_base64_encode(br#"{"typ":"JWT"}"#));
        let jwt = Jwt::parse(&without_alg).unwrap();

        assert!(jwt.has_valid_headers());
        assert!(jwt.is_signed_with(b"k"));
        assert!(
            !Jwt::parse(&sign(r#"{"alg":"none"}"#, "{}", "k"))
                .unwrap()
                .has_valid_headers()
        );
    }
}
