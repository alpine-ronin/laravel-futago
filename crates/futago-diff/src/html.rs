use serde_json::Value;

pub(crate) fn normalize_html(body: &[u8]) -> String {
    let html = String::from_utf8_lossy(body);
    let mut output = String::with_capacity(html.len());
    let mut cursor = 0;

    while let Some(relative_start) = html[cursor..].find('<') {
        let start = cursor + relative_start;
        output.push_str(&html[cursor..start]);
        let Some(end) = tag_end(&html, start) else {
            output.push_str(&html[start..]);
            cursor = html.len();
            break;
        };

        let tag = &html[start..=end];
        if is_csrf_tag(tag) {
            output.push(' ');
        } else {
            output.push_str(tag);
        }
        cursor = end + 1;
    }

    if cursor < html.len() {
        output.push_str(&html[cursor..]);
    }

    collapse_html_whitespace(&output)
}

pub(crate) fn inertia_page_from_html(body: &[u8]) -> Option<Value> {
    let html = String::from_utf8_lossy(body);
    let mut cursor = 0;

    while let Some(relative_start) = html[cursor..].find('<') {
        let start = cursor + relative_start;
        let end = tag_end(&html, start)?;
        let tag = &html[start..=end];
        if let Some(value) = attribute(tag, "data-page") {
            if is_script_tag(tag)
                && let Some(page) = script_json_after_tag(&html, end + 1)
            {
                return Some(page);
            }
            if let Ok(page) = serde_json::from_str(&unescape_html_entities(&value)) {
                return Some(page);
            }
        }
        cursor = end + 1;
    }

    None
}

fn is_script_tag(tag: &str) -> bool {
    tag.get(..7)
        .is_some_and(|name| name.eq_ignore_ascii_case("<script"))
}

fn script_json_after_tag(html: &str, body_start: usize) -> Option<Value> {
    let body = &html[body_start..];
    let closing_tag = body.to_ascii_lowercase().find("</script>")?;
    serde_json::from_str(body[..closing_tag].trim()).ok()
}

fn tag_end(html: &str, start: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut quote = None;
    for (index, byte) in bytes.iter().enumerate().skip(start + 1) {
        match (quote, byte) {
            (Some(current), next) if current == *next => quote = None,
            (None, b'\'' | b'"') => quote = Some(*byte),
            (None, b'>') => return Some(index),
            _ => {}
        }
    }
    None
}

fn is_csrf_tag(tag: &str) -> bool {
    let lower = tag.to_ascii_lowercase();
    if lower.starts_with("</") {
        return false;
    }
    if lower.starts_with("<meta") {
        return attribute(tag, "name")
            .is_some_and(|value| value.eq_ignore_ascii_case("csrf-token"));
    }
    if lower.starts_with("<input") {
        return attribute(tag, "name").is_some_and(|value| value.eq_ignore_ascii_case("_token"));
    }
    false
}

fn collapse_html_whitespace(html: &str) -> String {
    let characters = html.chars().collect::<Vec<_>>();
    let mut normalized = String::with_capacity(html.len());
    let mut index = 0;

    while index < characters.len() {
        if !characters[index].is_whitespace() {
            normalized.push(characters[index]);
            index += 1;
            continue;
        }

        while index < characters.len() && characters[index].is_whitespace() {
            index += 1;
        }
        let previous = normalized.as_bytes().last().copied();
        let next = characters.get(index);
        if normalized.is_empty()
            || index == characters.len()
            || (previous == Some(b'>') && next == Some(&'<'))
        {
            continue;
        }
        normalized.push(' ');
    }

    normalized
}

fn attribute(tag: &str, attribute_name: &str) -> Option<String> {
    let bytes = tag.as_bytes();
    let mut index = 1;
    while index < bytes.len() && !bytes[index].is_ascii_whitespace() && bytes[index] != b'>' {
        index += 1;
    }

    while index < bytes.len() {
        skip_space_and_slashes(bytes, &mut index);
        let name_start = index;
        while index < bytes.len()
            && !bytes[index].is_ascii_whitespace()
            && !matches!(bytes[index], b'=' | b'/' | b'>')
        {
            index += 1;
        }
        if name_start == index {
            index += 1;
            continue;
        }

        let name = tag[name_start..index].to_ascii_lowercase();
        skip_ascii_whitespace(bytes, &mut index);
        let value = if bytes.get(index) == Some(&b'=') {
            index += 1;
            skip_ascii_whitespace(bytes, &mut index);
            parse_attribute_value(tag, bytes, &mut index)
        } else {
            String::new()
        };

        if name == attribute_name {
            return Some(value);
        }
    }
    None
}

fn parse_attribute_value(tag: &str, bytes: &[u8], index: &mut usize) -> String {
    let Some(&first) = bytes.get(*index) else {
        return String::new();
    };
    if matches!(first, b'\'' | b'"') {
        *index += 1;
        let start = *index;
        while *index < bytes.len() && bytes[*index] != first {
            *index += 1;
        }
        let value = tag[start..*index].to_owned();
        *index = (*index + 1).min(bytes.len());
        value
    } else {
        let start = *index;
        while *index < bytes.len()
            && !bytes[*index].is_ascii_whitespace()
            && !matches!(bytes[*index], b'/' | b'>')
        {
            *index += 1;
        }
        tag[start..*index].to_owned()
    }
}

fn skip_space_and_slashes(bytes: &[u8], index: &mut usize) {
    while bytes
        .get(*index)
        .is_some_and(|byte| byte.is_ascii_whitespace() || *byte == b'/')
    {
        *index += 1;
    }
}

fn skip_ascii_whitespace(bytes: &[u8], index: &mut usize) {
    while bytes
        .get(*index)
        .is_some_and(|byte| byte.is_ascii_whitespace())
    {
        *index += 1;
    }
}

fn unescape_html_entities(value: &str) -> String {
    value
        .replace("&quot;", "\"")
        .replace("&#34;", "\"")
        .replace("&#x22;", "\"")
        .replace("&#39;", "'")
        .replace("&#039;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::{inertia_page_from_html, normalize_html};
    use serde_json::json;

    #[test]
    fn normalization_removes_csrf_tags_and_collapses_whitespace() {
        let normalized = normalize_html(
            br#"<html>  <meta content="secret" name="csrf-token"><body>
                <input value="secret" name="_token"> Hello   world </body></html>"#,
        );
        assert_eq!(normalized, "<html><body> Hello world </body></html>");
    }

    #[test]
    fn data_page_attribute_is_decoded_and_parsed() {
        let page = inertia_page_from_html(
            br#"<div id="app" data-page="{&quot;component&quot;:&quot;Contacts/Index&quot;,&quot;props&quot;:{}}"></div>"#,
        );
        assert_eq!(
            page,
            Some(json!({"component": "Contacts/Index", "props": {}}))
        );
    }

    #[test]
    fn script_data_page_body_is_parsed() {
        let page = inertia_page_from_html(
            br#"<script data-page="app" type="application/json">{"component":"Dashboard/Index","props":{"head":[]},"url":"/"}</script>"#,
        );
        assert_eq!(
            page,
            Some(json!({
                "component": "Dashboard/Index",
                "props": {"head": []},
                "url": "/"
            }))
        );
    }
}
