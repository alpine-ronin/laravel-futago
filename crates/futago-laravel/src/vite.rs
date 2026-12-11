//! The `vite(...)` template function in Laravel PHP's format, so a page ported from Blade's
//! `@vite` prints the same tags as the PHP app: CSS preloads, then module preloads, then
//! stylesheets, then scripts, as absolute URLs on one line, with ` />` closing each `<link>`
//! (Laravel 12's `Illuminate\Foundation\Vite::__invoke`, without a prefetch strategy).
//!
//! laravel-rust's own `vite` prints `<link rel="stylesheet">` and `<script>` with root-relative
//! URLs, which differs on every page. While Vite's dev server runs, or without a build manifest,
//! the function falls back to laravel-rust's, because only the build output is compared.

use std::path::{Path, PathBuf};

use laravel::view::minijinja::value::{Rest, Value};
use laravel::view::minijinja::{Environment, Error, ErrorKind};
use serde_json::{Map, Value as Json};

const BUILD_DIR: &str = "build";

/// Registers `vite` on `environment`, reading the manifest under `public_dir`.
pub fn register(environment: &mut Environment<'static>, public_dir: PathBuf) {
    environment.add_function("vite", move |entries: Rest<Value>| -> Result<Value, Error> {
        let entries = strings(&entries)?;
        let markup = match manifest(&public_dir)? {
            Some(manifest) => tags(&manifest, &entries, |path| laravel::url::to(path)),
            None => laravel::view::vite(&entries).into_string(),
        };
        Ok(Value::from_safe_string(markup))
    });
}

/// The build manifest, or `None` while the dev server runs or before a build.
fn manifest(public_dir: &Path) -> Result<Option<Map<String, Json>>, Error> {
    if public_dir.join("hot").exists() {
        return Ok(None);
    }
    let path = public_dir.join(BUILD_DIR).join("manifest.json");
    let Ok(contents) = std::fs::read_to_string(&path) else {
        return Ok(None);
    };
    serde_json::from_str(&contents).map(Some).map_err(|error| {
        Error::new(
            ErrorKind::InvalidOperation,
            format!("invalid Vite manifest at {}: {error}", path.display()),
        )
    })
}

/// The tags Laravel PHP prints for `entries`; `url` turns `build/assets/x.js` into an absolute
/// URL, as PHP's `asset()` does.
///
/// An entry missing from the manifest is skipped with a warning, as laravel-rust's own `vite`
/// does (PHP throws): a Rust root view may name entries the PHP app does not have, such as
/// Inertia page components that the build only loads lazily.
pub fn tags(manifest: &Map<String, Json>, entries: &[String], url: impl Fn(&str) -> String) -> String {
    let asset = |file: &str| url(&format!("/{BUILD_DIR}/{file}"));
    let by_file = |file: &str| manifest.values().find(|chunk| file_of(chunk) == Some(file));

    let mut preloads: Vec<(String, String)> = Vec::new();
    let mut tags: Vec<String> = Vec::new();
    let mut push_preload = |url: String, chunk: Option<&Json>| {
        if !preloads.iter().any(|(seen, _)| *seen == url) {
            preloads.push((url, integrity(chunk)));
        }
    };
    let mut push_tag = |tag: String| {
        if !tags.contains(&tag) {
            tags.push(tag);
        }
    };

    for entry in entries {
        let Some(chunk) = manifest.get(entry) else {
            tracing::warn!("Unable to locate file in Vite manifest: {entry}.");
            continue;
        };
        let file = file_of(chunk).unwrap_or_default();
        push_preload(asset(file), Some(chunk));

        for import in strings_at(chunk, "imports") {
            let Some(imported) = manifest.get(import) else {
                continue;
            };
            push_preload(asset(file_of(imported).unwrap_or_default()), Some(imported));
            for css in strings_at(imported, "css") {
                let css_chunk = by_file(css);
                push_preload(asset(css), css_chunk);
                push_tag(tag(&asset(css), css_chunk));
            }
        }

        push_tag(tag(&asset(file), Some(chunk)));

        for css in strings_at(chunk, "css") {
            let css_chunk = by_file(css);
            push_preload(asset(css), css_chunk);
            push_tag(tag(&asset(css), css_chunk));
        }
    }

    // PHP sorts the preloads CSS first with a stable sort, and partitions the tags into
    // `<link>` then `<script>`, each keeping its order.
    let (css, js): (Vec<_>, Vec<_>) = preloads.into_iter().partition(|(url, _)| is_css(url));
    let (links, scripts): (Vec<_>, Vec<_>) = tags.into_iter().partition(|tag| tag.starts_with("<link"));

    let mut html = String::new();
    for (url, integrity) in css.iter().chain(&js) {
        let kind = if is_css(url) {
            r#"rel="preload" as="style""#
        } else {
            r#"rel="modulepreload""#
        };
        html.push_str(&format!(r#"<link {kind} href="{url}"{integrity} />"#));
    }
    for tag in links.iter().chain(&scripts) {
        html.push_str(tag);
    }
    html
}

fn tag(url: &str, chunk: Option<&Json>) -> String {
    let integrity = integrity(chunk);
    if is_css(url) {
        format!(r#"<link rel="stylesheet" href="{url}"{integrity} />"#)
    } else {
        format!(r#"<script type="module" src="{url}"{integrity}></script>"#)
    }
}

fn integrity(chunk: Option<&Json>) -> String {
    chunk
        .and_then(|chunk| chunk.get("integrity"))
        .and_then(Json::as_str)
        .map(|hash| format!(r#" integrity="{hash}""#))
        .unwrap_or_default()
}

fn file_of(chunk: &Json) -> Option<&str> {
    chunk.get("file").and_then(Json::as_str)
}

fn strings_at<'a>(chunk: &'a Json, key: &str) -> impl Iterator<Item = &'a str> {
    chunk
        .get(key)
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter_map(Json::as_str)
}

/// PHP's `isCssPath`.
fn is_css(path: &str) -> bool {
    let path = path.split_once('?').map_or(path, |(path, _)| path);
    ["css", "less", "sass", "scss", "styl", "stylus", "pcss", "postcss"]
        .iter()
        .any(|extension| path.rsplit_once('.').is_some_and(|(_, found)| found == *extension))
}

/// Entries as `vite("a", "b")` or `vite(["a", "b"])`, as laravel-rust's own `vite` takes them.
fn strings(args: &[Value]) -> Result<Vec<String>, Error> {
    let mut strings = Vec::new();
    for arg in args {
        match arg.as_str() {
            Some(string) => strings.push(string.to_owned()),
            None => {
                for string in arg.try_iter()? {
                    strings.push(string.to_string());
                }
            }
        }
    }
    Ok(strings)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(json: &str) -> Map<String, Json> {
        serde_json::from_str(json).unwrap()
    }

    fn url(path: &str) -> String {
        format!("http://localhost{path}")
    }

    #[test]
    fn css_and_js_entries_match_laravel_php() {
        let manifest = manifest(
            r#"{
                "resources/css/app.css": {"file": "assets/app-B.css", "src": "resources/css/app.css", "isEntry": true},
                "resources/js/app.js": {"file": "assets/app-D.js", "src": "resources/js/app.js", "isEntry": true}
            }"#,
        );
        let entries = ["resources/css/app.css".to_owned(), "resources/js/app.js".to_owned()];

        assert_eq!(
            tags(&manifest, &entries, url),
            concat!(
                r#"<link rel="preload" as="style" href="http://localhost/build/assets/app-B.css" />"#,
                r#"<link rel="modulepreload" href="http://localhost/build/assets/app-D.js" />"#,
                r#"<link rel="stylesheet" href="http://localhost/build/assets/app-B.css" />"#,
                r#"<script type="module" src="http://localhost/build/assets/app-D.js"></script>"#,
            )
        );
    }

    #[test]
    fn imports_their_css_and_integrity_follow_laravel_php() {
        let manifest = manifest(
            r#"{
                "resources/js/app.js": {"file": "assets/app.js", "imports": ["_vendor.js"], "css": ["assets/app.css"], "integrity": "sha384-app"},
                "_vendor.js": {"file": "assets/vendor.js", "css": ["assets/vendor.css"]}
            }"#,
        );
        let entries = ["resources/js/app.js".to_owned()];

        assert_eq!(
            tags(&manifest, &entries, url),
            concat!(
                r#"<link rel="preload" as="style" href="http://localhost/build/assets/vendor.css" />"#,
                r#"<link rel="preload" as="style" href="http://localhost/build/assets/app.css" />"#,
                r#"<link rel="modulepreload" href="http://localhost/build/assets/app.js" integrity="sha384-app" />"#,
                r#"<link rel="modulepreload" href="http://localhost/build/assets/vendor.js" />"#,
                r#"<link rel="stylesheet" href="http://localhost/build/assets/vendor.css" />"#,
                r#"<link rel="stylesheet" href="http://localhost/build/assets/app.css" />"#,
                r#"<script type="module" src="http://localhost/build/assets/app.js" integrity="sha384-app"></script>"#,
            )
        );
    }

    #[test]
    fn an_unknown_entry_is_skipped() {
        let manifest = manifest(r#"{"resources/js/app.js": {"file": "assets/app.js"}}"#);
        let entries = ["resources/js/missing.js".to_owned(), "resources/js/app.js".to_owned()];

        assert_eq!(
            tags(&manifest, &entries, url),
            concat!(
                r#"<link rel="modulepreload" href="http://localhost/build/assets/app.js" />"#,
                r#"<script type="module" src="http://localhost/build/assets/app.js"></script>"#,
            )
        );
    }
}
