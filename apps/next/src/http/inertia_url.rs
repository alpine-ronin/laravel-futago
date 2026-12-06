//! The page `url` that Laravel's Inertia adapter sends: `Request::fullUrl()` without its origin.
//!
//! Laravel trims the trailing `/` of the path and rebuilds the query with Symfony's
//! `Request::normalizeQueryString()`: `HeaderUtils::parseQuery()`, `ksort()`, then
//! `http_build_query(..., PHP_QUERY_RFC3986)`. Inertia's client keeps this `url` in history,
//! so the Rust app must produce the same string.

use std::cmp::Ordering;

#[derive(Debug, Clone, PartialEq)]
enum Key {
    Int(i64),
    Str(Vec<u8>),
}

#[derive(Debug)]
enum Node {
    Leaf(Vec<u8>),
    Map(Vec<(Key, Node)>),
}

/// Rebuilds a request's path and query the way Laravel's Inertia adapter does.
pub fn page_url(path_and_query: &str) -> String {
    let (path, query) = path_and_query.split_once('?').unwrap_or((path_and_query, ""));
    let path = match path.trim_end_matches('/') {
        "" => "/",
        trimmed => trimmed,
    };
    let query = normalize_query(query);
    if query.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{query}")
    }
}

fn normalize_query(query: &str) -> String {
    let mut root = Vec::new();
    for pair in query.split('&') {
        let pair = until_nul(pair.as_bytes());
        let (raw_key, value) = match pair.iter().position(|&byte| byte == b'=') {
            Some(at) => (&pair[..at], urldecode(&pair[at + 1..])),
            None => (pair, Vec::new()),
        };
        let key = urldecode(raw_key);
        let key = until_nul(&key);
        let start = key.iter().position(|&byte| byte != b' ').unwrap_or(key.len());
        if let Some((base, segments)) = split_key(&key[start..]) {
            insert(&mut root, base, &segments, value);
        }
    }
    root.sort_by(|(a, _), (b, _)| compare_keys(a, b));

    let mut parts = Vec::new();
    for (key, node) in &root {
        build(&mut parts, rawurlencode(&key_bytes(key)), node);
    }
    parts.join("&")
}

fn until_nul(bytes: &[u8]) -> &[u8] {
    bytes
        .iter()
        .position(|&byte| byte == 0)
        .map_or(bytes, |at| &bytes[..at])
}

/// Splits `name[a][]` into `name` and its index segments, as `parse_str()` does: a segment
/// without its `]` keeps the whole name literal when it is the first, and ends the parse
/// otherwise; anything after the last `]` is ignored.
fn split_key(key: &[u8]) -> Option<(Key, Vec<Option<Key>>)> {
    let Some(open) = key.iter().position(|&byte| byte == b'[') else {
        return (!key.is_empty()).then(|| (array_key(key), Vec::new()));
    };
    if open == 0 {
        return None;
    }
    let mut segments = Vec::new();
    let mut rest = &key[open..];
    while rest.first() == Some(&b'[') {
        let Some(close) = rest.iter().position(|&byte| byte == b']') else {
            if segments.is_empty() {
                return Some((Key::Str(key.to_vec()), Vec::new()));
            }
            break;
        };
        let index = &rest[1..close];
        segments.push((!index.is_empty()).then(|| array_key(index)));
        rest = &rest[close + 1..];
    }
    Some((array_key(&key[..open]), segments))
}

fn insert(map: &mut Vec<(Key, Node)>, key: Key, segments: &[Option<Key>], value: Vec<u8>) {
    let Some((next, rest)) = segments.split_first() else {
        set(map, key, Node::Leaf(value));
        return;
    };
    let slot = match map.iter().position(|(existing, _)| *existing == key) {
        Some(at) => at,
        None => {
            map.push((key, Node::Map(Vec::new())));
            map.len() - 1
        }
    };
    let node = &mut map[slot].1;
    if let Node::Leaf(_) = node {
        *node = Node::Map(Vec::new());
    }
    if let Node::Map(children) = node {
        let child = next.clone().unwrap_or_else(|| Key::Int(next_index(children)));
        insert(children, child, rest, value);
    }
}

fn set(map: &mut Vec<(Key, Node)>, key: Key, node: Node) {
    match map.iter_mut().find(|(existing, _)| *existing == key) {
        Some(entry) => entry.1 = node,
        None => map.push((key, node)),
    }
}

fn next_index(map: &[(Key, Node)]) -> i64 {
    map.iter()
        .filter_map(|(key, _)| match key {
            Key::Int(index) => Some(index.saturating_add(1)),
            Key::Str(_) => None,
        })
        .max()
        .unwrap_or(0)
        .max(0)
}

fn build(parts: &mut Vec<String>, prefix: String, node: &Node) {
    match node {
        Node::Leaf(value) => parts.push(format!("{prefix}={}", rawurlencode(value))),
        Node::Map(children) => {
            for (key, child) in children {
                let nested = format!("{prefix}%5B{}%5D", rawurlencode(&key_bytes(key)));
                build(parts, nested, child);
            }
        }
    }
}

/// PHP turns a canonical decimal integer string into an integer array key.
fn array_key(bytes: &[u8]) -> Key {
    let canonical = match bytes {
        [b'0'] => true,
        [b'-', b'1'..=b'9', rest @ ..] | [b'1'..=b'9', rest @ ..] => rest.iter().all(u8::is_ascii_digit),
        _ => false,
    };
    std::str::from_utf8(bytes)
        .ok()
        .filter(|_| canonical)
        .and_then(|text| text.parse().ok())
        .map_or_else(|| Key::Str(bytes.to_vec()), Key::Int)
}

fn key_bytes(key: &Key) -> Vec<u8> {
    match key {
        Key::Int(index) => index.to_string().into_bytes(),
        Key::Str(bytes) => bytes.clone(),
    }
}

/// `ksort()` with PHP 8 comparison: numbers and numeric strings compare as numbers, anything
/// else as bytes.
fn compare_keys(a: &Key, b: &Key) -> Ordering {
    match (a, b) {
        (Key::Int(a), Key::Int(b)) => a.cmp(b),
        _ => match (numeric(a), numeric(b)) {
            (Some(a), Some(b)) => a.total_cmp(&b),
            _ => key_bytes(a).cmp(&key_bytes(b)),
        },
    }
}

#[allow(clippy::cast_precision_loss)]
fn numeric(key: &Key) -> Option<f64> {
    match key {
        Key::Int(index) => Some(*index as f64),
        Key::Str(bytes) => {
            let text = std::str::from_utf8(bytes).ok()?;
            let trimmed = text.trim_start_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
            let numeric_chars = trimmed
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'+' | b'-' | b'.' | b'e' | b'E'));
            let has_digit = trimmed.bytes().any(|byte| byte.is_ascii_digit());
            if numeric_chars && has_digit {
                trimmed.parse().ok()
            } else {
                None
            }
        }
    }
}

/// PHP's `urldecode()`: `+` is a space and an invalid `%` escape stays as written.
fn urldecode(bytes: &[u8]) -> Vec<u8> {
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let escape = bytes
            .get(at + 1..at + 3)
            .and_then(|digits| Some(hex(digits[0])? << 4 | hex(digits[1])?));
        match (bytes[at], escape) {
            (b'+', _) => decoded.push(b' '),
            (b'%', Some(byte)) => {
                decoded.push(byte);
                at += 2;
            }
            (byte, _) => decoded.push(byte),
        }
        at += 1;
    }
    decoded
}

fn hex(byte: u8) -> Option<u8> {
    char::from(byte).to_digit(16).and_then(|digit| u8::try_from(digit).ok())
}

/// PHP's `rawurlencode()` (RFC 3986): everything but `A-Z a-z 0-9 - _ . ~` is escaped.
fn rawurlencode(bytes: &[u8]) -> String {
    let mut encoded = String::with_capacity(bytes.len());
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::page_url;

    #[test]
    fn sorts_query_keys_like_laravel() {
        assert_eq!(
            page_url("/contacts?search=a&trashed=with&page=2"),
            "/contacts?page=2&search=a&trashed=with"
        );
    }

    #[test]
    fn keeps_paths_without_query_and_trims_the_trailing_slash() {
        assert_eq!(page_url("/"), "/");
        assert_eq!(page_url("/contacts"), "/contacts");
        assert_eq!(page_url("/contacts/"), "/contacts");
        assert_eq!(page_url("/contacts?"), "/contacts");
        assert_eq!(page_url("/?b=1&a=2"), "/?a=2&b=1");
    }

    #[test]
    fn re_encodes_values_with_rfc_3986() {
        assert_eq!(
            page_url("/contacts?search=a+b&x=%7e%2F"),
            "/contacts?search=a%20b&x=~%2F"
        );
        assert_eq!(page_url("/contacts?flag&empty="), "/contacts?empty=&flag=");
        assert_eq!(page_url("/contacts?bad=%zz"), "/contacts?bad=%25zz");
    }

    #[test]
    fn keeps_the_last_duplicate_and_drops_empty_names() {
        assert_eq!(page_url("/contacts?a=1&a=2&=x&&[y]=1"), "/contacts?a=2");
    }

    #[test]
    fn builds_nested_keys_in_insertion_order_and_sorts_only_the_top_level() {
        assert_eq!(
            page_url("/c?z[b]=1&z[a]=2&tags[]=x&tags[]=y&a=0"),
            "/c?a=0&tags%5B0%5D=x&tags%5B1%5D=y&z%5Bb%5D=1&z%5Ba%5D=2"
        );
        assert_eq!(page_url("/c?a[b=1"), "/c?a%5Bb=1");
    }

    #[test]
    fn compares_numeric_keys_as_numbers() {
        assert_eq!(page_url("/c?10=a&9=b&b=c"), "/c?9=b&10=a&b=c");
    }
}
