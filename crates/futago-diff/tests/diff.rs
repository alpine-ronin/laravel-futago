use std::time::Duration;

use futago_diff::{BodyKind, CapturedResponse, DiffConfig, DiffError, Differ};
use proptest::prelude::*;
use serde_json::{Map, Value, json};

fn response(status: u16, headers: &[(&str, &str)], body: impl Into<Vec<u8>>) -> CapturedResponse {
    CapturedResponse::new(
        status,
        headers
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect(),
        body,
        Duration::from_millis(1),
    )
}

fn json_response(body: &str) -> CapturedResponse {
    response(
        200,
        &[("content-type", "application/json")],
        body.as_bytes(),
    )
}

fn inertia_response(body: &str) -> CapturedResponse {
    response(
        200,
        &[("content-type", "application/json"), ("x-inertia", "true")],
        body.as_bytes(),
    )
}

#[test]
fn status_is_compared_strictly() {
    let outcome = Differ::default().compare(
        &json_response(r#"{"ok":true}"#),
        &response(
            201,
            &[("content-type", "application/json")],
            br#"{"ok":true}"#.to_vec(),
        ),
    );

    assert!(!outcome.matched);
    assert_eq!(outcome.differences[0].path, "status");
    assert_eq!(outcome.differences[0].legacy, Some(json!(200)));
    assert_eq!(outcome.differences[0].next, Some(json!(201)));
}

#[test]
fn only_allowlisted_headers_are_compared_case_insensitively() {
    let legacy = response(
        200,
        &[
            ("Content-Type", "application/json"),
            ("X-Request-Id", "legacy"),
            ("X-Inertia-Location", "/legacy"),
        ],
        br#"{}"#.to_vec(),
    );
    let next = response(
        200,
        &[
            ("content-type", "application/json"),
            ("x-request-id", "next"),
            ("x-inertia-location", "/next"),
        ],
        br#"{}"#.to_vec(),
    );

    let outcome = Differ::default().compare(&legacy, &next);
    assert_eq!(outcome.differences.len(), 1);
    assert_eq!(outcome.differences[0].path, "header:x-inertia-location");
}

#[test]
fn content_type_normalizes_media_type_and_charset_case_but_not_boundary_case() {
    let legacy = response(
        200,
        &[("content-type", "Text/HTML; Charset=UTF-8")],
        b"same body".to_vec(),
    );
    let next = response(
        200,
        &[("content-type", "text/html; charset=utf-8")],
        b"same body".to_vec(),
    );
    assert!(Differ::default().compare(&legacy, &next).matched);

    let legacy = response(
        200,
        &[("content-type", "multipart/form-data; boundary=FutagoA")],
        b"same body".to_vec(),
    );
    let next = response(
        200,
        &[("content-type", "Multipart/Form-Data; boundary=futagoA")],
        b"same body".to_vec(),
    );
    let outcome = Differ::default().compare(&legacy, &next);
    assert!(!outcome.matched);
    assert_eq!(outcome.differences[0].path, "header:content-type");
}

#[test]
fn inertia_page_ignores_version_but_compares_component_props_and_url() {
    let legacy = inertia_response(
        r#"{"component":"Contacts/Index","props":{"count":3,"head":[]},"url":"/contacts","version":"old","clearHistory":false,"encryptHistory":false}"#,
    );
    let next = inertia_response(
        r#"{"version":"new","url":"/contacts","props":{"head":[{"tag":"title","children":"Contacts"}],"count":3},"component":"Contacts/Index","sharedProps":{"name":"Futago"}}"#,
    );
    let outcome = Differ::default().compare(&legacy, &next);
    assert!(outcome.matched);
    assert_eq!(outcome.body_kind, BodyKind::Inertia);

    let changed = inertia_response(
        r#"{"component":"Contacts/Index","props":{"count":4},"url":"/contacts","version":"new"}"#,
    );
    let outcome = Differ::default().compare(&legacy, &changed);
    assert!(!outcome.matched);
    assert_eq!(outcome.differences[0].path, "/props/count");

    let changed_component = inertia_response(
        r#"{"component":"Other/Index","props":{"count":3},"url":"/contacts","version":"new"}"#,
    );
    let outcome = Differ::default().compare(&legacy, &changed_component);
    assert_eq!(outcome.differences[0].path, "/component");

    let changed_url = inertia_response(
        r#"{"component":"Contacts/Index","props":{"count":3},"url":"/other","version":"new"}"#,
    );
    let outcome = Differ::default().compare(&legacy, &changed_url);
    assert_eq!(outcome.differences[0].path, "/url");
}

#[test]
fn inertia_projection_ignores_framework_metadata_but_keeps_application_props() {
    let legacy = inertia_response(
        r#"{"component":"Dashboard/Index","props":{"errors":{},"auth":{"user":{"id":1}},"head":[]},"url":"/","version":"php","clearHistory":false,"encryptHistory":false}"#,
    );
    let next = inertia_response(
        r#"{"component":"Dashboard/Index","props":{"head":[{"tag":"title","children":"Dashboard"}],"auth":{"user":{"id":1}},"errors":{}},"url":"/","version":"rust","sharedProps":{"name":"Laravel"}}"#,
    );

    assert!(Differ::default().compare(&legacy, &next).matched);

    let changed = inertia_response(
        r#"{"component":"Dashboard/Index","props":{"head":[],"auth":{"user":{"id":2}},"errors":{}},"url":"/","version":"rust"}"#,
    );
    let outcome = Differ::default().compare(&legacy, &changed);

    assert!(!outcome.matched);
    assert_eq!(outcome.differences[0].path, "/props/auth/user/id");
}

#[test]
fn html_data_page_is_compared_as_an_inertia_page() {
    let legacy = response(
        200,
        &[("content-type", "text/html")],
        br#"<div id="app" data-page="{&quot;component&quot;:&quot;Contacts/Index&quot;,&quot;props&quot;:{&quot;count&quot;:3},&quot;url&quot;:&quot;/contacts&quot;,&quot;version&quot;:&quot;old&quot;}"></div>"#.to_vec(),
    );
    let next = response(
        200,
        &[("content-type", "text/html")],
        br#"<div data-page="{&quot;url&quot;:&quot;/contacts&quot;,&quot;props&quot;:{&quot;count&quot;:3},&quot;component&quot;:&quot;Contacts/Index&quot;,&quot;version&quot;:&quot;new&quot;}" id="app"></div>"#.to_vec(),
    );

    let outcome = Differ::default().compare(&legacy, &next);
    assert!(outcome.matched);
    assert_eq!(outcome.body_kind, BodyKind::Inertia);
    assert!(!outcome.degraded());
}

#[test]
fn php_data_page_and_rust_script_page_match_despite_html_shell_and_charset_casing() {
    let legacy = response(
        200,
        &[("content-type", "text/html; charset=UTF-8")],
        br#"<div id="app" data-page="{&quot;component&quot;:&quot;Dashboard/Index&quot;,&quot;props&quot;:{&quot;auth&quot;:{&quot;user&quot;:{&quot;id&quot;:1}},&quot;head&quot;:[]},&quot;url&quot;:&quot;/&quot;,&quot;version&quot;:&quot;php&quot;}"></div>"#.to_vec(),
    );
    let next = response(
        200,
        &[("content-type", "text/html; charset=utf-8")],
        br#"<script data-page="app" type="application/json">{"component":"Dashboard/Index","props":{"head":["<title>Dashboard</title>"],"auth":{"user":{"id":1}}},"url":"/","version":"rust","sharedProps":["auth"]}</script><div id="app"></div>"#.to_vec(),
    );

    let outcome = Differ::default().compare(&legacy, &next);
    assert!(outcome.matched, "differences: {:?}", outcome.differences);
    assert_eq!(outcome.body_kind, BodyKind::Inertia);
    assert!(!outcome.degraded());
}

#[test]
fn json_object_key_order_does_not_affect_comparison() {
    let legacy = json_response(r#"{"z":{"last":true},"a":[1,2],"m":null}"#);
    let next = json_response(r#"{"m":null,"a":[1,2],"z":{"last":true}}"#);
    assert!(Differ::default().compare(&legacy, &next).matched);
}

#[test]
fn recursive_ignores_skip_matching_json_pointer_leaves() {
    let legacy = json_response(
        r#"{"props":{"users":[{"updated_at":"old","name":"A"},{"profile":{"updated_at":"old","name":"B"}}]}}"#,
    );
    let next = json_response(
        r#"{"props":{"users":[{"updated_at":"new","name":"A"},{"profile":{"updated_at":"new","name":"B"}}]}}"#,
    );
    assert!(Differ::default().compare(&legacy, &next).matched);
}

#[test]
fn floating_point_tolerance_is_applied_to_json_numbers() {
    let differ = Differ::new(DiffConfig {
        float_tolerance: 0.001,
        ..DiffConfig::default()
    })
    .unwrap();
    assert!(
        differ
            .compare(
                &json_response(r#"{"value":1.0}"#),
                &json_response(r#"{"value":1.0005}"#)
            )
            .matched
    );
    assert!(
        !differ
            .compare(
                &json_response(r#"{"value":1.0}"#),
                &json_response(r#"{"value":1.01}"#)
            )
            .matched
    );
}

#[test]
fn equivalent_iso8601_offsets_compare_as_the_same_utc_instant() {
    let legacy = json_response(r#"{"updated_at":"2024-01-01T12:00:00+02:00"}"#);
    let next = json_response(r#"{"updated_at":"2024-01-01T10:00:00Z"}"#);
    assert!(Differ::default().compare(&legacy, &next).matched);
}

#[test]
fn unordered_arrays_compare_as_multisets_when_configured() {
    let differ = Differ::new(DiffConfig {
        array_order_sensitive: false,
        ..DiffConfig::default()
    })
    .unwrap();
    assert!(
        differ
            .compare(&json_response("[1,2,3]"), &json_response("[3,1,2]"))
            .matched
    );
    assert!(
        !differ
            .compare(&json_response("[1,2,3]"), &json_response("[3,1,4]"))
            .matched
    );
}

#[test]
fn html_whitespace_and_csrf_tokens_are_normalized_and_marked_degraded() {
    let legacy = response(
        200,
        &[("content-type", "text/html")],
        br#"<html><head><meta name="csrf-token" content="legacy"></head><body> Hello   world </body></html>"#.to_vec(),
    );
    let next = response(
        200,
        &[("content-type", "text/html")],
        br#"<html> <head> <meta content='next' name='csrf-token'> </head> <body>
            Hello world </body> </html>"#
            .to_vec(),
    );
    let outcome = Differ::default().compare(&legacy, &next);
    assert!(outcome.matched);
    assert_eq!(outcome.body_kind, BodyKind::Html);
    assert!(outcome.degraded());
}

#[test]
fn html_difference_reports_a_localized_snippet() {
    let legacy = response(
        200,
        &[("content-type", "text/html")],
        b"<p>legacy</p>".to_vec(),
    );
    let next = response(
        200,
        &[("content-type", "text/html")],
        b"<p>next</p>".to_vec(),
    );
    let outcome = Differ::default().compare(&legacy, &next);

    assert!(!outcome.matched);
    assert!(outcome.degraded());
    assert_eq!(outcome.differences[0].path, "body:html");
    assert_eq!(outcome.differences[0].legacy, Some(json!("<p>legacy</p>")));
}

#[test]
fn invalid_json_content_type_falls_back_to_text_comparison() {
    let malformed = json_response("{broken");
    let outcome = Differ::default().compare(&malformed, &json_response("{broken"));
    assert!(outcome.matched);
    assert_eq!(outcome.body_kind, BodyKind::Text);
}

#[test]
fn text_fallback_compares_raw_bytes_even_when_utf8_lossy_text_is_equal() {
    let legacy = response(200, &[("content-type", "text/plain")], vec![0xff]);
    let next = response(200, &[("content-type", "text/plain")], vec![0xfe]);
    let outcome = Differ::default().compare(&legacy, &next);
    assert!(!outcome.matched);
    assert_eq!(outcome.differences[0].path, "body:text");
}

#[test]
fn empty_bodies_match_and_report_the_empty_kind() {
    let legacy = response(204, &[], Vec::new());
    let next = response(204, &[], Vec::new());
    let outcome = Differ::default().compare(&legacy, &next);
    assert!(outcome.matched);
    assert_eq!(outcome.body_kind, BodyKind::Empty);
}

#[test]
fn invalid_ignore_patterns_and_float_tolerances_are_rejected() {
    let invalid_pointer = DiffConfig {
        ignore_json_pointers: vec!["props/name".to_owned()],
        ..DiffConfig::default()
    };
    assert!(matches!(
        Differ::new(invalid_pointer),
        Err(DiffError::InvalidPointer { .. })
    ));

    let invalid_escape = DiffConfig {
        ignore_json_pointers: vec!["/props/bad~2escape".to_owned()],
        ..DiffConfig::default()
    };
    assert!(matches!(
        Differ::new(invalid_escape),
        Err(DiffError::InvalidPointer { .. })
    ));

    let invalid_tolerance = DiffConfig {
        float_tolerance: f64::NAN,
        ..DiffConfig::default()
    };
    assert_eq!(
        Differ::new(invalid_tolerance).unwrap_err(),
        DiffError::InvalidFloatTolerance
    );
}

proptest! {
    #[test]
    fn key_permutations_of_generated_json_documents_always_match(value in json_value()) {
        let legacy = json_response(&serialize_with_key_order(&value, false));
        let next = json_response(&serialize_with_key_order(&value, true));
        prop_assert!(Differ::default().compare(&legacy, &next).matched);
    }

    #[test]
    fn inertia_pages_differing_only_by_version_always_match(props in json_value()) {
        let legacy = serde_json::to_string(&json!({
            "component": "Page",
            "props": props.clone(),
            "url": "/page",
            "version": "legacy-version",
        })).unwrap();
        let next = serde_json::to_string(&json!({
            "component": "Page",
            "props": props.clone(),
            "url": "/page",
            "version": "next-version",
        })).unwrap();
        prop_assert!(Differ::default().compare(&inertia_response(&legacy), &inertia_response(&next)).matched);
    }

    #[test]
    fn a_changed_generated_leaf_always_produces_a_difference(value in "[a-zA-Z0-9]{0,32}") {
        let legacy = json_response(&serde_json::to_string(&json!({"leaf": value})).unwrap());
        let next = json_response(&serde_json::to_string(&json!({"leaf": format!("{value}! ")})).unwrap());
        prop_assert!(!Differ::default().compare(&legacy, &next).matched);
    }
}

fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|value| json!(value)),
        "[a-zA-Z0-9 _-]{0,12}".prop_map(Value::String),
    ];
    leaf.prop_recursive(4, 64, 5, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..5).prop_map(Value::Array),
            prop::collection::btree_map("[a-zA-Z_]{1,8}", inner, 0..5)
                .prop_map(|values| { Value::Object(values.into_iter().collect::<Map<_, _>>()) }),
        ]
    })
}

fn serialize_with_key_order(value: &Value, reverse: bool) -> String {
    match value {
        Value::Object(object) => {
            let mut keys = object.keys().collect::<Vec<_>>();
            if reverse {
                keys.reverse();
            }
            let fields = keys
                .into_iter()
                .map(|key| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(key).unwrap(),
                        serialize_with_key_order(&object[key], reverse)
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            format!("{{{fields}}}")
        }
        Value::Array(values) => format!(
            "[{}]",
            values
                .iter()
                .map(|value| serialize_with_key_order(value, reverse))
                .collect::<Vec<_>>()
                .join(",")
        ),
        _ => serde_json::to_string(value).unwrap(),
    }
}
