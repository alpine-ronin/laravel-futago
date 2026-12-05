use serde_json::{Value, json};

use crate::{
    config::Differ,
    html::normalize_html,
    inertia::{is_inertia_response, page},
    json::compare_json,
    model::{BodyKind, CapturedResponse, DiffOutcome, Difference},
};

enum Body {
    Empty,
    Inertia(Value),
    Json(Value),
    Html(String),
    Text(Vec<u8>),
}

impl Body {
    fn kind(&self) -> BodyKind {
        match self {
            Self::Empty => BodyKind::Empty,
            Self::Inertia(_) => BodyKind::Inertia,
            Self::Json(_) => BodyKind::Json,
            Self::Html(_) => BodyKind::Html,
            Self::Text(_) => BodyKind::Text,
        }
    }

    fn value(&self) -> Value {
        match self {
            Self::Empty => Value::Null,
            Self::Inertia(value) | Self::Json(value) => value.clone(),
            Self::Html(value) => Value::String(value.clone()),
            Self::Text(value) => Value::String(String::from_utf8_lossy(value).into_owned()),
        }
    }
}

impl Differ {
    pub fn compare(&self, legacy: &CapturedResponse, next: &CapturedResponse) -> DiffOutcome {
        let mut differences = Vec::new();
        compare_status(legacy, next, &mut differences);
        compare_headers(legacy, next, &self.allowed_headers, &mut differences);

        let legacy_body = classify(legacy);
        let next_body = classify(next);
        let body_kind =
            if legacy_body.kind() == BodyKind::Html || next_body.kind() == BodyKind::Html {
                BodyKind::Html
            } else {
                legacy_body.kind()
            };

        match (&legacy_body, &next_body) {
            (Body::Empty, Body::Empty) => {}
            (Body::Inertia(left), Body::Inertia(right)) => {
                differences.extend(compare_json(left, right, self, true));
            }
            (Body::Json(left), Body::Json(right)) => {
                differences.extend(compare_json(left, right, self, false));
            }
            (Body::Html(left), Body::Html(right)) if left == right => {}
            (Body::Html(left), Body::Html(right)) => differences.push(Difference {
                path: "body:html".to_owned(),
                legacy: Some(Value::String(snippet(left, right))),
                next: Some(Value::String(snippet(right, left))),
            }),
            (Body::Text(left), Body::Text(right)) if left == right => {}
            (Body::Text(left), Body::Text(right)) => differences.push(Difference {
                path: "body:text".to_owned(),
                legacy: Some(Value::String(String::from_utf8_lossy(left).into_owned())),
                next: Some(Value::String(String::from_utf8_lossy(right).into_owned())),
            }),
            _ => differences.push(Difference {
                path: "body".to_owned(),
                legacy: Some(legacy_body.value()),
                next: Some(next_body.value()),
            }),
        }

        DiffOutcome {
            matched: differences.is_empty(),
            differences,
            body_kind,
        }
    }
}

fn classify(response: &CapturedResponse) -> Body {
    if response.body.is_empty() {
        return Body::Empty;
    }

    if let Some(page) = page(response) {
        return Body::Inertia(page);
    }

    if is_html(response) {
        return Body::Html(normalize_html(&response.body));
    }

    if is_json(response)
        && let Ok(value) = serde_json::from_slice(&response.body)
    {
        return Body::Json(value);
    }

    if is_inertia_response(response)
        && let Ok(value) = serde_json::from_slice(&response.body)
    {
        return Body::Inertia(value);
    }

    Body::Text(response.body.clone())
}

fn is_json(response: &CapturedResponse) -> bool {
    content_type(response).is_some_and(|content_type| {
        let media_type = content_type
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        media_type == "application/json"
            || (media_type.starts_with("application/") && media_type.ends_with("+json"))
    })
}

fn is_html(response: &CapturedResponse) -> bool {
    content_type(response).is_some_and(|content_type| {
        let media_type = content_type
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        media_type == "text/html" || media_type == "application/xhtml+xml"
    })
}

fn content_type(response: &CapturedResponse) -> Option<&str> {
    response
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.as_str())
}

fn compare_status(
    legacy: &CapturedResponse,
    next: &CapturedResponse,
    differences: &mut Vec<Difference>,
) {
    if legacy.status != next.status {
        differences.push(Difference {
            path: "status".to_owned(),
            legacy: Some(json!(legacy.status)),
            next: Some(json!(next.status)),
        });
    }
}

fn compare_headers(
    legacy: &CapturedResponse,
    next: &CapturedResponse,
    allowed_headers: &[String],
    differences: &mut Vec<Difference>,
) {
    for header in allowed_headers {
        let legacy_value = header_values(legacy, header);
        let next_value = header_values(next, header);
        if legacy_value != next_value {
            differences.push(Difference {
                path: format!("header:{header}"),
                legacy: legacy_value,
                next: next_value,
            });
        }
    }
}

fn header_values(response: &CapturedResponse, name: &str) -> Option<Value> {
    let values = response
        .headers
        .iter()
        .filter(|(header, _)| header.eq_ignore_ascii_case(name))
        .map(|(_, value)| Value::String(normalize_header_value(name, value)))
        .collect::<Vec<_>>();
    match values.len() {
        0 => None,
        1 => values.into_iter().next(),
        _ => Some(Value::Array(values)),
    }
}

fn normalize_header_value(name: &str, value: &str) -> String {
    if !name.eq_ignore_ascii_case("content-type") {
        return value.to_owned();
    }

    let mut parts = value.split(';');
    let mut normalized = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
    for parameter in parts {
        let parameter = parameter.trim();
        normalized.push(';');
        if let Some((name, value)) = parameter.split_once('=') {
            let name = name.trim();
            let value = value.trim();
            normalized.push_str(&name.to_ascii_lowercase());
            normalized.push('=');
            if name.eq_ignore_ascii_case("charset") {
                normalized.push_str(&value.to_ascii_lowercase());
            } else {
                normalized.push_str(value);
            }
        } else {
            normalized.push_str(parameter);
        }
    }
    normalized
}

fn snippet(value: &str, other: &str) -> String {
    let left = value.chars().collect::<Vec<_>>();
    let right = other.chars().collect::<Vec<_>>();
    let divergence = left
        .iter()
        .zip(&right)
        .position(|(left_char, right_char)| left_char != right_char)
        .unwrap_or(left.len().min(right.len()));
    let start = divergence.saturating_sub(24);
    let end = (divergence + 48).min(left.len());
    let mut result = String::new();
    if start > 0 {
        result.push('…');
    }
    result.extend(left[start..end].iter());
    if end < left.len() {
        result.push('…');
    }
    result
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{BodyKind, CapturedResponse, Differ};

    #[test]
    fn status_is_compared_strictly() {
        let outcome = Differ::default().compare(
            &response(200, "application/json", "{}"),
            &response(201, "application/json", "{}"),
        );
        assert_eq!(outcome.differences[0].path, "status");
    }

    fn response(status: u16, content_type: &str, body: &str) -> CapturedResponse {
        CapturedResponse::new(
            status,
            vec![("content-type".to_owned(), content_type.to_owned())],
            body.as_bytes().to_vec(),
            Duration::ZERO,
        )
    }

    #[test]
    fn empty_body_is_classified_as_empty() {
        let outcome = Differ::default().compare(
            &CapturedResponse::new(204, Vec::new(), Vec::new(), Duration::ZERO),
            &CapturedResponse::new(204, Vec::new(), Vec::new(), Duration::ZERO),
        );
        assert_eq!(outcome.body_kind, BodyKind::Empty);
        assert!(outcome.matched);
    }
}
