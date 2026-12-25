//! Row diff for replayed writes: what each application changed in its database copy.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

/// Laravel tables whose contents are framework bookkeeping, not application behaviour.
const FRAMEWORK_TABLES: &[&str] = &[
    "migrations",
    "sessions",
    "cache",
    "cache_locks",
    "jobs",
    "job_batches",
    "failed_jobs",
    "password_reset_tokens",
    "password_resets",
    "personal_access_tokens",
];

/// Value standing for a column whose new content cannot be equal across apps (clock, salt).
const CHANGED: &str = "<changed>";

pub(crate) fn is_framework_table(table: &str) -> bool {
    FRAMEWORK_TABLES.contains(&table) || table.starts_with("_sqlx")
}

/// Timestamps come from each app's clock and password hashes from a random salt: only whether
/// they changed can be compared.
fn is_volatile_column(column: &str) -> bool {
    column.ends_with("_at") || column == "password" || column == "remember_token"
}

/// One difference between the PHP and Rust row changes, as `rows/<table>/<key>/<column>`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RowDifference {
    pub path: String,
    pub legacy: Option<Value>,
    pub next: Option<Value>,
}

/// Compares the changes each copy made from the same template.
pub(crate) fn compare(template: &Value, legacy: &Value, next: &Value) -> Vec<RowDifference> {
    let legacy_changes = changes(template, legacy);
    let next_changes = changes(template, next);
    let mut paths: Vec<&String> = legacy_changes.keys().chain(next_changes.keys()).collect();
    paths.sort();
    paths.dedup();
    paths
        .into_iter()
        .filter_map(|path| {
            let left = legacy_changes.get(path);
            let right = next_changes.get(path);
            (left != right).then(|| RowDifference {
                path: path.clone(),
                legacy: left.cloned(),
                next: right.cloned(),
            })
        })
        .collect()
}

/// Changed cells keyed `rows/<table>/<key>/<column>`; a deleted row is `rows/<table>/<key>` = null.
pub(crate) fn changes(before: &Value, after: &Value) -> BTreeMap<String, Value> {
    let empty = Map::new();
    let before_tables = before.as_object().unwrap_or(&empty);
    let after_tables = after.as_object().unwrap_or(&empty);
    let mut changed = BTreeMap::new();
    let mut tables: Vec<&String> = before_tables.keys().chain(after_tables.keys()).collect();
    tables.sort();
    tables.dedup();
    for table in tables {
        let old_rows = keyed_rows(before_tables.get(table));
        let new_rows = keyed_rows(after_tables.get(table));
        for (key, new_row) in &new_rows {
            let old_row = old_rows.get(key);
            for (column, value) in *new_row {
                let old_value = old_row.and_then(|row| row.get(column));
                if old_value == Some(value) {
                    continue;
                }
                let recorded = if is_volatile_column(column) && !value.is_null() {
                    Value::String(CHANGED.to_owned())
                } else {
                    value.clone()
                };
                changed.insert(format!("rows/{table}/{key}/{column}"), recorded);
            }
        }
        for key in old_rows.keys().filter(|key| !new_rows.contains_key(*key)) {
            changed.insert(format!("rows/{table}/{key}"), Value::Null);
        }
    }
    changed
}

/// Rows keyed by `id`; a row without one (a pivot) by its content and its occurrence, so a
/// duplicate row is a row of its own.
fn keyed_rows(rows: Option<&Value>) -> BTreeMap<String, &Map<String, Value>> {
    let mut occurrences = BTreeMap::<String, usize>::new();
    rows.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .map(|row| {
            let key = match row.get("id") {
                Some(Value::Number(id)) => id.to_string(),
                Some(Value::String(id)) => id.clone(),
                _ => {
                    let content = Value::Object(row.clone()).to_string();
                    let seen = occurrences.entry(content.clone()).or_default();
                    *seen += 1;
                    if *seen == 1 {
                        content
                    } else {
                        format!("{content}#{seen}")
                    }
                }
            };
            (key, row)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn template() -> Value {
        json!({"contacts": [
            {"id": 1, "first_name": "Ada", "updated_at": "2026-01-01 00:00:00", "deleted_at": null},
            {"id": 2, "first_name": "Bob", "updated_at": "2026-01-01 00:00:00", "deleted_at": null}
        ]})
    }

    #[test]
    fn a_duplicate_pivot_row_differs() {
        let template = json!({"author_follower": []});
        let legacy = json!({"author_follower": [{"author_id": 1, "follower_id": 2}]});
        let next = json!({"author_follower": [
            {"author_id": 1, "follower_id": 2},
            {"author_id": 1, "follower_id": 2}
        ]});
        let differences = compare(&template, &legacy, &next);
        assert_eq!(differences.len(), 2, "{differences:?}");
        assert!(
            differences
                .iter()
                .all(|difference| difference.path.contains("#2") && difference.legacy.is_none())
        );
        assert!(compare(&template, &legacy, &legacy).is_empty());
    }

    #[test]
    fn same_update_at_different_times_matches() {
        let legacy = json!({"contacts": [
            {"id": 1, "first_name": "Futago", "updated_at": "2026-12-07 08:00:01", "deleted_at": null},
            {"id": 2, "first_name": "Bob", "updated_at": "2026-01-01 00:00:00", "deleted_at": null}
        ]});
        let next = json!({"contacts": [
            {"id": 1, "first_name": "Futago", "updated_at": "2026-12-07 08:00:02", "deleted_at": null},
            {"id": 2, "first_name": "Bob", "updated_at": "2026-01-01 00:00:00", "deleted_at": null}
        ]});
        assert!(compare(&template(), &legacy, &next).is_empty());
    }

    #[test]
    fn a_write_only_one_app_made_is_a_difference() {
        let legacy = json!({"contacts": [
            {"id": 1, "first_name": "Ada", "updated_at": "2026-01-01 00:00:00", "deleted_at": "2026-12-07 08:00:01"},
            {"id": 2, "first_name": "Bob", "updated_at": "2026-01-01 00:00:00", "deleted_at": null}
        ]});
        let differences = compare(&template(), &legacy, &template());
        assert_eq!(differences.len(), 1);
        assert_eq!(differences[0].path, "rows/contacts/1/deleted_at");
        assert_eq!(differences[0].legacy, Some(json!(CHANGED)));
        assert_eq!(differences[0].next, None);
    }

    #[test]
    fn wrong_value_inserted_and_deleted_rows_are_reported() {
        let legacy = json!({"contacts": [
            {"id": 2, "first_name": "Bob", "updated_at": "2026-01-01 00:00:00", "deleted_at": null},
            {"id": 3, "first_name": "New", "updated_at": "2026-12-07 08:00:01", "deleted_at": null}
        ]});
        let next = json!({"contacts": [
            {"id": 1, "first_name": "Ada", "updated_at": "2026-01-01 00:00:00", "deleted_at": null},
            {"id": 2, "first_name": "Bob", "updated_at": "2026-01-01 00:00:00", "deleted_at": null},
            {"id": 3, "first_name": "Wrong", "updated_at": "2026-12-07 08:00:02", "deleted_at": null}
        ]});
        let paths: Vec<String> = compare(&template(), &legacy, &next)
            .into_iter()
            .map(|difference| difference.path)
            .collect();
        assert_eq!(paths, ["rows/contacts/1", "rows/contacts/3/first_name"]);
    }

    #[test]
    fn framework_tables_are_not_compared() {
        assert!(is_framework_table("sessions"));
        assert!(is_framework_table("migrations"));
        assert!(!is_framework_table("contacts"));
    }
}
