use std::collections::BTreeSet;

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE};
use chrono::{DateTime, FixedOffset};
use serde_json::{Map, Number, Value};

use crate::{config::Differ, model::Difference, pointer::encode_token};

pub(crate) fn compare_json(
    legacy: &Value,
    next: &Value,
    differ: &Differ,
    ignore_inertia_version: bool,
) -> Vec<Difference> {
    let mut differences = Vec::new();
    compare_value(
        legacy,
        next,
        &mut Vec::new(),
        differ,
        ignore_inertia_version,
        &mut differences,
    );
    differences
}

fn compare_value(
    legacy: &Value,
    next: &Value,
    path: &mut Vec<String>,
    differ: &Differ,
    ignore_inertia_version: bool,
    differences: &mut Vec<Difference>,
) {
    if ignored(path, differ, ignore_inertia_version) {
        return;
    }

    match (legacy, next) {
        (Value::Object(left), Value::Object(right)) => {
            let keys = left
                .keys()
                .chain(right.keys())
                .cloned()
                .collect::<BTreeSet<_>>();
            for key in keys {
                path.push(key.clone());
                match (left.get(&key), right.get(&key)) {
                    (Some(left_value), Some(right_value)) => compare_value(
                        left_value,
                        right_value,
                        path,
                        differ,
                        ignore_inertia_version,
                        differences,
                    ),
                    (Some(left_value), None) => {
                        if !ignored(path, differ, ignore_inertia_version) {
                            push_difference(path, Some(left_value.clone()), None, differences);
                        }
                    }
                    (None, Some(right_value)) => {
                        if !ignored(path, differ, ignore_inertia_version) {
                            push_difference(path, None, Some(right_value.clone()), differences);
                        }
                    }
                    (None, None) => unreachable!("key came from one of the objects"),
                }
                path.pop();
            }
        }
        (Value::Array(left), Value::Array(right)) if differ.config.array_order_sensitive => {
            for index in 0..left.len().max(right.len()) {
                path.push(index.to_string());
                match (left.get(index), right.get(index)) {
                    (Some(left_value), Some(right_value)) => compare_value(
                        left_value,
                        right_value,
                        path,
                        differ,
                        ignore_inertia_version,
                        differences,
                    ),
                    (Some(left_value), None) => {
                        if !ignored(path, differ, ignore_inertia_version) {
                            push_difference(path, Some(left_value.clone()), None, differences);
                        }
                    }
                    (None, Some(right_value)) => {
                        if !ignored(path, differ, ignore_inertia_version) {
                            push_difference(path, None, Some(right_value.clone()), differences);
                        }
                    }
                    (None, None) => unreachable!("index is below the larger array length"),
                }
                path.pop();
            }
        }
        (Value::Array(left), Value::Array(right)) => {
            if !unordered_arrays_match(left, right, path, differ, ignore_inertia_version) {
                push_difference(path, Some(legacy.clone()), Some(next.clone()), differences);
            }
        }
        (Value::Number(left), Value::Number(right)) if numbers_match(left, right, differ) => {}
        (Value::String(left), Value::String(right)) if dates_match(left, right) => {}
        (Value::String(left), Value::String(right))
            if is_timestamp_key(path, differ) && timestamps_match(left, right, differ) => {}
        (Value::String(left), Value::String(right)) if tokens_match(left, right) => {}
        _ if legacy == next => {}
        _ => push_difference(path, Some(legacy.clone()), Some(next.clone()), differences),
    }
}

fn ignored(path: &[String], differ: &Differ, ignore_inertia_version: bool) -> bool {
    (ignore_inertia_version && path == ["version"])
        || differ
            .ignored_pointers
            .iter()
            .any(|pattern| pattern.matches(path))
}

fn numbers_match(left: &Number, right: &Number, differ: &Differ) -> bool {
    if let (Some(left), Some(right)) = (left.as_i64(), right.as_i64()) {
        return left == right;
    }
    if let (Some(left), Some(right)) = (left.as_u64(), right.as_u64()) {
        return left == right;
    }

    match (left.as_f64(), right.as_f64()) {
        (Some(left), Some(right)) => (left - right).abs() <= differ.config.float_tolerance,
        _ => left == right,
    }
}

fn dates_match(left: &str, right: &str) -> bool {
    match (parse_datetime(left), parse_datetime(right)) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

fn is_timestamp_key(path: &[String], differ: &Differ) -> bool {
    path.last()
        .is_some_and(|key| differ.config.timestamp_keys.contains(key))
}

fn timestamps_match(left: &str, right: &str, differ: &Differ) -> bool {
    match (parse_datetime(left), parse_datetime(right)) {
        (Some(left), Some(right)) => {
            (left - right).num_seconds().abs()
                <= i64::from(differ.config.timestamp_tolerance_seconds)
        }
        _ => false,
    }
}

fn parse_datetime(value: &str) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(value).ok()
}

/// JWT claims set from the clock: the two apps answer a moment apart, so they may differ by this
/// many seconds.
const JWT_TIME_TOLERANCE_SECONDS: i64 = 5;
const JWT_TIME_CLAIMS: [&str; 3] = ["iat", "nbf", "exp"];

/// Two JWTs match when their headers are equal and their claims are equal, time claims within
/// [`JWT_TIME_TOLERANCE_SECONDS`]. The signature covers the time claims, so it is not compared:
/// whether each app accepts the other's tokens is checked by sending tokens, not by the diff.
fn tokens_match(left: &str, right: &str) -> bool {
    let (Some((left_header, left_claims)), Some((right_header, right_claims))) =
        (decode_jwt(left), decode_jwt(right))
    else {
        return false;
    };
    if left_header != right_header || left_claims.len() != right_claims.len() {
        return false;
    }

    left_claims.iter().all(|(name, left_value)| {
        let Some(right_value) = right_claims.get(name) else {
            return false;
        };
        if !JWT_TIME_CLAIMS.contains(&name.as_str()) {
            return left_value == right_value;
        }
        match (left_value.as_i64(), right_value.as_i64()) {
            (Some(left), Some(right)) => (left - right).abs() <= JWT_TIME_TOLERANCE_SECONDS,
            _ => left_value == right_value,
        }
    })
}

/// The header and claims of a `header.claims.signature` string whose header names an `alg`.
fn decode_jwt(token: &str) -> Option<(Map<String, Value>, Map<String, Value>)> {
    let mut parts = token.split('.');
    let (Some(header), Some(claims), Some(_), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    let header = decode_jwt_part(header)?;
    if !header.contains_key("alg") {
        return None;
    }

    Some((header, decode_jwt_part(claims)?))
}

/// Base64url as RFC 7519 says, or standard base64 with padding as some PHP signers write it.
fn decode_jwt_part(part: &str) -> Option<Map<String, Value>> {
    let unpadded = part.trim_end_matches('=');
    let padded = format!("{unpadded}{}", "=".repeat((4 - unpadded.len() % 4) % 4));
    let bytes = URL_SAFE
        .decode(&padded)
        .or_else(|_| STANDARD.decode(&padded))
        .ok()?;

    match serde_json::from_slice(&bytes).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn unordered_arrays_match(
    left: &[Value],
    right: &[Value],
    parent_path: &[String],
    differ: &Differ,
    ignore_inertia_version: bool,
) -> bool {
    if left.len() != right.len() {
        return false;
    }

    let edges = left
        .iter()
        .enumerate()
        .map(|(left_index, left_value)| {
            right
                .iter()
                .map(|right_value| {
                    let mut path = parent_path.to_vec();
                    path.push(left_index.to_string());
                    compare_value_is_empty(
                        left_value,
                        right_value,
                        &path,
                        differ,
                        ignore_inertia_version,
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();

    let mut matched_right = vec![None; right.len()];
    for left_index in 0..left.len() {
        let mut visited = vec![false; right.len()];
        if !augment(left_index, &edges, &mut matched_right, &mut visited) {
            return false;
        }
    }
    true
}

fn compare_value_is_empty(
    left: &Value,
    right: &Value,
    path: &[String],
    differ: &Differ,
    ignore_inertia_version: bool,
) -> bool {
    let mut differences = Vec::new();
    compare_value(
        left,
        right,
        &mut path.to_vec(),
        differ,
        ignore_inertia_version,
        &mut differences,
    );
    differences.is_empty()
}

fn augment(
    left_index: usize,
    edges: &[Vec<bool>],
    matched_right: &mut [Option<usize>],
    visited: &mut [bool],
) -> bool {
    for right_index in 0..matched_right.len() {
        if !edges[left_index][right_index] || visited[right_index] {
            continue;
        }
        visited[right_index] = true;
        if matched_right[right_index].is_none()
            || augment(
                matched_right[right_index].expect("checked as present"),
                edges,
                matched_right,
                visited,
            )
        {
            matched_right[right_index] = Some(left_index);
            return true;
        }
    }
    false
}

fn push_difference(
    path: &[String],
    legacy: Option<Value>,
    next: Option<Value>,
    differences: &mut Vec<Difference>,
) {
    differences.push(Difference {
        path: path.iter().map(|token| encode_token(token)).fold(
            String::new(),
            |mut pointer, token| {
                pointer.push('/');
                pointer.push_str(&token);
                pointer
            },
        ),
        legacy,
        next,
    });
}

#[cfg(test)]
mod tests {
    use super::{compare_json, dates_match, tokens_match};
    use crate::{DiffConfig, Differ};
    use serde_json::json;

    fn jwt(header: &str, claims: &str, signature: &str) -> String {
        use base64::Engine;
        use base64::engine::general_purpose::STANDARD;

        format!(
            "{}.{}.{signature}",
            STANDARD.encode(header),
            STANDARD.encode(claims)
        )
    }

    #[test]
    fn jwts_issued_seconds_apart_match() {
        let header = r#"{"alg":"HS256","typ":"JWT"}"#;
        assert!(tokens_match(
            &jwt(header, r#"{"sub":21,"iat":100,"exp":100}"#, "c2ln"),
            &jwt(header, r#"{"sub":21,"iat":101,"exp":101}"#, "b3RoZXI="),
        ));
    }

    #[test]
    fn jwts_with_other_claims_or_distant_times_differ() {
        let header = r#"{"alg":"HS256","typ":"JWT"}"#;
        let token = jwt(header, r#"{"sub":21,"iat":100,"exp":100}"#, "c2ln");
        assert!(!tokens_match(
            &token,
            &jwt(header, r#"{"sub":22,"iat":100,"exp":100}"#, "c2ln")
        ));
        assert!(!tokens_match(
            &token,
            &jwt(header, r#"{"sub":21,"iat":106,"exp":106}"#, "c2ln")
        ));
        assert!(!tokens_match(
            &token,
            &jwt(header, r#"{"sub":21,"iat":100}"#, "c2ln")
        ));
        assert!(!tokens_match(
            &token,
            &jwt(
                r#"{"alg":"HS512","typ":"JWT"}"#,
                r#"{"sub":21,"iat":100,"exp":100}"#,
                "c2ln"
            )
        ));
        assert!(!tokens_match("a.b.c", "a.b.c"));
    }

    #[test]
    fn dates_with_different_offsets_compare_as_the_same_instant() {
        assert!(dates_match(
            "2024-01-01T12:00:00+02:00",
            "2024-01-01T10:00:00Z"
        ));
    }

    #[test]
    fn ignored_recursive_json_pointer_skips_matching_leaves() {
        let differ = Differ::default();
        let differences = compare_json(
            &json!({"props": {"user": {"updated_at": "a", "name": "x"}}}),
            &json!({"props": {"user": {"updated_at": "b", "name": "x"}}}),
            &differ,
            false,
        );
        assert!(differences.is_empty());
    }

    #[test]
    fn ignored_pointer_skips_a_key_present_on_one_side_only() {
        let differ = Differ::new(DiffConfig {
            ignore_json_pointers: vec!["/props/**/links/*/page".to_owned()],
            ..DiffConfig::default()
        })
        .unwrap();
        let differences = compare_json(
            &json!({"props": {"contacts": {"links": [{"label": "1"}]}}}),
            &json!({"props": {"contacts": {"links": [{"label": "1", "page": 1}]}}}),
            &differ,
            false,
        );
        assert!(differences.is_empty());

        let differences = compare_json(
            &json!({"props": {"contacts": {"links": [{"label": "1"}]}}}),
            &json!({"props": {"contacts": {"links": [{"label": "1", "url": "/"}]}}}),
            &differ,
            false,
        );
        assert_eq!(differences.len(), 1);
    }

    #[test]
    fn timestamp_keys_match_within_the_tolerance() {
        let differ = Differ::default();
        let at = |time: &str| json!({"article": {"createdAt": time, "title": time}});
        let differences = compare_json(
            &at("2026-12-10T10:00:00.000000Z"),
            &at("2026-12-10T10:00:04.000000Z"),
            &differ,
            false,
        );
        assert_eq!(
            differences.len(),
            1,
            "only `title` differs: {differences:?}"
        );
        assert!(differences[0].path.ends_with("/title"));

        let differences = compare_json(
            &json!({"updatedAt": "2026-12-10T10:00:00.000000Z"}),
            &json!({"updatedAt": "2026-12-10T10:00:06.000000Z"}),
            &differ,
            false,
        );
        assert_eq!(differences.len(), 1);
        let differences = compare_json(
            &json!({"updatedAt": "2026-12-10T10:00:00Z"}),
            &json!({"updatedAt": "not a date"}),
            &differ,
            false,
        );
        assert_eq!(differences.len(), 1);
    }

    #[test]
    fn unordered_arrays_match_items_without_reordering_them() {
        let differ = Differ::new(DiffConfig {
            array_order_sensitive: false,
            ..DiffConfig::default()
        })
        .unwrap();
        let differences = compare_json(&json!([1, 2, 3]), &json!([3, 2, 1]), &differ, false);
        assert!(differences.is_empty());
    }
}
