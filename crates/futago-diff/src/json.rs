use std::collections::BTreeSet;

use chrono::{DateTime, FixedOffset};
use serde_json::{Number, Value};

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

fn parse_datetime(value: &str) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(value).ok()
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
    use super::{compare_json, dates_match};
    use crate::{DiffConfig, Differ};
    use serde_json::json;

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
