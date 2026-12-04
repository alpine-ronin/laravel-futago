use serde_json::{Value, json};

use crate::{html::inertia_page_from_html, model::CapturedResponse};

pub(crate) fn page(response: &CapturedResponse) -> Option<Value> {
    if is_inertia_response(response)
        && let Ok(page) = serde_json::from_slice(&response.body)
    {
        return Some(project_page(page));
    }

    inertia_page_from_html(&response.body).map(project_page)
}

fn project_page(page: Value) -> Value {
    let Some(object) = page.as_object() else {
        return page;
    };
    let (Some(component), Some(props), Some(url)) = (
        object.get("component").cloned(),
        object.get("props").cloned(),
        object.get("url").cloned(),
    ) else {
        return page;
    };
    let mut props = props;
    if let Some(props) = props.as_object_mut() {
        props.remove("head");
    }

    json!({
        "component": component,
        "props": props,
        "url": url,
    })
}

pub(crate) fn is_inertia_response(response: &CapturedResponse) -> bool {
    response.headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("x-inertia") && value.trim().eq_ignore_ascii_case("true")
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::page;
    use crate::CapturedResponse;

    #[test]
    fn parses_inertia_json_pages_from_x_inertia_responses() {
        let response = CapturedResponse::new(
            200,
            vec![("X-Inertia".to_owned(), "true".to_owned())],
            serde_json::to_vec(&json!({"component": "Contacts/Index"})).unwrap(),
            Duration::ZERO,
        );
        assert_eq!(
            page(&response),
            Some(json!({"component": "Contacts/Index"}))
        );
    }
}
