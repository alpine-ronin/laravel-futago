//! PHP's casts and sizes as Laravel applies them to request input and decoded JSON.

use serde_json::{Number, Value};

/// PHP's `(int)` cast.
pub fn php_int(value: &Value) -> i64 {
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
pub fn php_string_to_int(string: &str) -> i64 {
    let trimmed = string.trim_start_matches([' ', '\t', '\n', '\r', '\u{b}', '\u{c}']);
    let bytes = trimmed.as_bytes();
    let digits_from = |start: usize| bytes[start..].iter().take_while(|byte| byte.is_ascii_digit()).count() + start;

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

/// `getSize()` without a numeric rule: an array's count, otherwise `mb_strlen()` of the value
/// as a string.
pub fn php_size(value: &Value) -> usize {
    match value {
        Value::Null | Value::Bool(false) => 0,
        Value::Bool(true) => 1,
        Value::Number(number) => php_number_string(number).chars().count(),
        Value::String(string) => string.chars().count(),
        Value::Array(items) => items.len(),
        Value::Object(map) => map.len(),
    }
}

/// `json_decode()` keeps integers that fit in 64 bits and makes every other number a float.
pub fn php_number_string(number: &Number) -> String {
    match number.as_i64() {
        Some(integer) => integer.to_string(),
        None => php_float_string(number.as_f64().unwrap_or_default()),
    }
}

/// `(string) $float` with the default `precision` of 14 significant digits.
pub fn php_float_string(value: f64) -> String {
    if value == 0.0 {
        return if value.is_sign_negative() { "-0" } else { "0" }.to_owned();
    }

    let scientific = format!("{value:.13e}");
    let (mantissa, exponent) = scientific.split_once('e').expect("`{:e}` writes an exponent");
    let exponent: i32 = exponent.parse().expect("`{:e}` writes a decimal exponent");
    let sign = if value < 0.0 { "-" } else { "" };
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let digits = digits.trim_end_matches('0');

    if !(-4..14).contains(&exponent) {
        let (first, rest) = digits.split_at(1);
        let rest = if rest.is_empty() { "0" } else { rest };
        let exponent_sign = if exponent < 0 { '-' } else { '+' };
        return format!("{sign}{first}.{rest}E{exponent_sign}{}", exponent.abs());
    }
    if exponent < 0 {
        let zeros = "0".repeat(exponent.unsigned_abs() as usize - 1);
        return format!("{sign}0.{zeros}{digits}");
    }

    let integer_digits = exponent.unsigned_abs() as usize + 1;
    if digits.len() <= integer_digits {
        format!("{sign}{digits:0<integer_digits$}")
    } else {
        let (integer, fraction) = digits.split_at(integer_digits);
        format!("{sign}{integer}.{fraction}")
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn int_cast_reads_the_leading_number() {
        for (value, expected) in [
            (json!("12abc"), 12),
            (json!(" 12"), 12),
            (json!("1e3"), 1000),
            (json!(".5e1"), 5),
            (json!("5."), 5),
            (json!("."), 0),
            (json!(1.9e3), 1900),
            (json!("0x1A"), 0),
            (json!("99999999999999999999"), i64::MAX),
            (json!(true), 1),
            (json!([1]), 1),
            (json!(null), 0),
        ] {
            assert_eq!(php_int(&value), expected, "{value}");
        }
    }

    #[test]
    fn floats_convert_like_php_strings() {
        for (value, expected) in [
            (1.5, "1.5"),
            (1.0, "1"),
            (-0.0, "-0"),
            (0.1 + 0.2, "0.3"),
            (0.0001, "0.0001"),
            (0.00001, "1.0E-5"),
            (99_999_999_999_999.0, "99999999999999"),
            (1e14, "1.0E+14"),
            (1.5e20, "1.5E+20"),
            (123_456_789.123_456_78, "123456789.12346"),
        ] {
            assert_eq!(php_float_string(value), expected, "{value}");
        }
    }

    #[test]
    fn size_counts_items_or_characters() {
        for (value, expected) in [
            (json!(null), 0),
            (json!(false), 0),
            (json!(true), 1),
            (json!(1.5), 3),
            (json!("héllo"), 5),
            (json!([1, 2]), 2),
            (json!({ "a": 1 }), 1),
        ] {
            assert_eq!(php_size(&value), expected, "{value}");
        }
    }
}
