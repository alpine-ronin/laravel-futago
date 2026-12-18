use std::fmt::Write as _;

use futago_laravel::cast::php_string_to_int;
use laravel::config::Section;
use laravel::prelude::*;
use laravel::view::View;
use serde_json::{Map, Value};

/// `config('app.name')`, fixed in Koel's `config/app.php`.
pub(crate) const APP_NAME: &str = "Koel";
/// `config('app.tagline')`.
const TAGLINE: &str = "Music streaming solution that works.";
const BUILD_DIR: &str = "build";
const REMOTE_ENTRY: &str = "resources/assets/js/remote/app.ts";

/// The settings `base.blade.php` prints in `window.KOEL`, read from the variables Koel's config
/// files read. The empty defaults are the values Koel's `.env` ships.
#[derive(Clone, Section)]
pub struct KoelGlobals {
    #[env("CDN_URL", default = "")]
    pub cdn_url: String,
    #[env("CLEAN_URLS_ENABLED", default = false)]
    pub clean_urls: bool,
    #[env("KOEL_DEMO", default = false)]
    pub demo: bool,
    #[env("BROADCAST_CONNECTION")]
    pub broadcast_connection: Option<String>,
    #[env("PUSHER_APP_KEY", default = "")]
    pub pusher_key: String,
    #[env("PUSHER_APP_CLUSTER", default = "")]
    pub pusher_cluster: String,
    #[env("REVERB_APP_KEY", default = "")]
    pub reverb_key: String,
    #[env("REVERB_HOST", default = "")]
    pub reverb_host: String,
    #[env("REVERB_PORT", default = "443")]
    pub reverb_port: String,
    #[env("REVERB_SCHEME", default = "https")]
    pub reverb_scheme: String,
    #[env("GRAVATAR_URL", default = "https://www.gravatar.com/avatar")]
    pub gravatar_url: String,
    #[env("GRAVATAR_DEFAULT", default = "robohash")]
    pub gravatar_default: String,
}

/// `Route::get('remote', static fn () => view('remote'))`: the remote controller's Blade shell.
/// The community edition's branding is `config('app.name')` without a logo or cover.
pub async fn show(koel: Section<KoelGlobals>) -> laravel::Result<View> {
    let public_dir = laravel::config().app.public_path("");
    let static_url = |name: &str| static_url(&koel.cdn_url, name);

    Ok(view(
        "remote",
        data! {
            title => format!("{APP_NAME} - Remote Controller"),
            tagline => TAGLINE,
            layer_order_css => static_url("css/layer-order.css"),
            manifest => laravel::url::to("/manifest-remote.json"),
            browserconfig => static_url("browserconfig.xml"),
            favicon => static_url("img/favicon.ico"),
            icon => static_url("img/icon.png"),
            koel_globals => blade_json(&globals(&koel, build_id(&public_dir))?),
            vite_tags => vite_tags(&public_dir, &[REMOTE_ENTRY])?,
        },
    ))
}

/// The `window.KOEL` object, its keys in the order `base.blade.php` prints them.
fn globals(koel: &KoelGlobals, build: Option<String>) -> laravel::Result<Value> {
    let reverb = (broadcast_connection(koel) == "reverb").then(|| {
        data! {
            app_key => koel.reverb_key.as_str(),
            host => koel.reverb_host.as_str(),
            port => php_string_to_int(&koel.reverb_port),
            tls => koel.reverb_scheme == "https",
        }
    });
    let no_image: Option<String> = None;

    Ok(serde_json::to_value(data! {
        base_url => format!("{}/", laravel::url::to("/").trim_end_matches('/')),
        build => build,
        clean_urls => koel.clean_urls,
        is_demo => koel.demo,
        pusher => data! {
            app_key => koel.pusher_key.as_str(),
            app_cluster => koel.pusher_cluster.as_str(),
        },
        reverb => reverb,
        branding => data! {
            name => APP_NAME,
            logo => &no_image,
            cover => &no_image,
        },
        gravatar => data! {
            url => koel.gravatar_url.as_str(),
            default => koel.gravatar_default.as_str(),
        },
    })?)
}

/// `config('broadcasting.default')`.
fn broadcast_connection(koel: &KoelGlobals) -> &str {
    match &koel.broadcast_connection {
        Some(connection) => connection,
        None if koel.pusher_key.is_empty() => "null",
        None => "pusher",
    }
}

/// Koel's `static_url()`: the CDN when one is set, otherwise `asset()`.
fn static_url(cdn_url: &str, name: &str) -> String {
    let cdn_url = cdn_url.trim_matches(|character| character == '/' || character == ' ');
    if cdn_url.is_empty() {
        laravel::url::to(name)
    } else {
        format!("{cdn_url}/{}", name.trim_start_matches('/').trim())
    }
}

/// `koel_build_id()`: the trimmed `public/build/build-id`, `null` when missing, empty or hot.
fn build_id(public_dir: &std::path::Path) -> Option<String> {
    if public_dir.join("hot").exists() {
        return None;
    }
    let contents = std::fs::read_to_string(public_dir.join(BUILD_DIR).join("build-id")).ok()?;
    let id = contents.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

/// Blade's `@json`: `json_encode` with `JSON_HEX_TAG | JSON_HEX_APOS | JSON_HEX_AMP |
/// JSON_HEX_QUOT`, so slashes are escaped and non-ASCII characters printed as `\uXXXX`.
fn blade_json(value: &Value) -> String {
    let mut out = String::new();
    write_json(&mut out, value);
    out
}

fn write_json(out: &mut String, value: &Value) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(string) => write_json_string(out, string),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json(out, item);
            }
            out.push(']');
        }
        Value::Object(fields) => write_json_object(out, fields),
    }
}

fn write_json_object(out: &mut String, fields: &Map<String, Value>) {
    out.push('{');
    for (index, (key, item)) in fields.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        write_json_string(out, key);
        out.push(':');
        write_json(out, item);
    }
    out.push('}');
}

fn write_json_string(out: &mut String, string: &str) {
    out.push('"');
    for character in string.chars() {
        match character {
            '"' => out.push_str("\\u0022"),
            '\\' => out.push_str("\\\\"),
            '/' => out.push_str("\\/"),
            '<' => out.push_str("\\u003C"),
            '>' => out.push_str("\\u003E"),
            '&' => out.push_str("\\u0026"),
            '\'' => out.push_str("\\u0027"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ' '..='~' => out.push(character),
            _ => {
                let mut units = [0u16; 2];
                for unit in character.encode_utf16(&mut units) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
}

/// Laravel 12's `Vite::__invoke` without a prefetch strategy, for the build output.
///
/// `futago_laravel::vite` cannot be used here: it prints `modulepreload` links without
/// `as="script"` and follows only direct imports, where Laravel 12 follows them recursively.
fn vite_tags(public_dir: &std::path::Path, entries: &[&str]) -> laravel::Result<String> {
    if public_dir.join("hot").exists() {
        let entries: Vec<String> = entries.iter().map(|entry| (*entry).to_owned()).collect();
        return Ok(laravel::view::vite(&entries).into_string());
    }
    let path = public_dir.join(BUILD_DIR).join("manifest.json");
    let manifest: Map<String, Value> = serde_json::from_str(&std::fs::read_to_string(&path)?)?;

    let asset = |file: &str| laravel::url::to(&format!("/{BUILD_DIR}/{file}"));
    let by_file = |file: &str| {
        manifest
            .values()
            .find(|chunk| chunk.get("file").and_then(Value::as_str) == Some(file))
    };

    let mut preloads: Vec<(String, String)> = Vec::new();
    let mut tags: Vec<String> = Vec::new();
    let mut push_preload = |url: String, chunk: Option<&Value>| {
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
        let Some(chunk) = manifest.get(*entry) else {
            return Err(laravel::Error::msg(format!(
                "Unable to locate file in Vite manifest: {entry}."
            )));
        };
        push_preload(asset(file_of(chunk)), Some(chunk));

        let mut seen = Vec::new();
        for import in imports(&manifest, chunk, &mut seen) {
            let Some(imported) = manifest.get(import) else {
                continue;
            };
            push_preload(asset(file_of(imported)), Some(imported));
            for css in strings_at(imported, "css") {
                push_preload(asset(css), by_file(css));
                push_tag(tag(&asset(css), by_file(css)));
            }
        }

        push_tag(tag(&asset(file_of(chunk)), Some(chunk)));

        for css in strings_at(chunk, "css") {
            push_preload(asset(css), by_file(css));
            push_tag(tag(&asset(css), by_file(css)));
        }
    }

    let (css, js): (Vec<_>, Vec<_>) = preloads.into_iter().partition(|(url, _)| is_css(url));
    let (links, scripts): (Vec<_>, Vec<_>) =
        tags.into_iter().partition(|tag| tag.starts_with("<link"));

    let mut html = String::new();
    for (url, integrity) in css.iter().chain(&js) {
        let kind = if is_css(url) {
            r#"rel="preload" as="style""#
        } else {
            r#"rel="modulepreload" as="script""#
        };
        let _ = write!(html, r#"<link {kind} href="{url}"{integrity} />"#);
    }
    for tag in links.iter().chain(&scripts) {
        html.push_str(tag);
    }
    Ok(html)
}

/// Laravel's `collectImports`: every import, depth first, each visited once.
fn imports<'a>(
    manifest: &'a Map<String, Value>,
    chunk: &'a Value,
    seen: &mut Vec<&'a str>,
) -> Vec<&'a str> {
    let mut found = Vec::new();
    for import in strings_at(chunk, "imports") {
        if seen.contains(&import) {
            continue;
        }
        seen.push(import);
        found.push(import);
        if let Some(imported) = manifest.get(import) {
            found.extend(imports(manifest, imported, seen));
        }
    }
    found
}

fn tag(url: &str, chunk: Option<&Value>) -> String {
    let integrity = integrity(chunk);
    if is_css(url) {
        format!(r#"<link rel="stylesheet" href="{url}"{integrity} />"#)
    } else {
        format!(r#"<script type="module" src="{url}"{integrity}></script>"#)
    }
}

fn integrity(chunk: Option<&Value>) -> String {
    chunk
        .and_then(|chunk| chunk.get("integrity"))
        .and_then(Value::as_str)
        .map(|hash| format!(r#" integrity="{hash}""#))
        .unwrap_or_default()
}

fn file_of(chunk: &Value) -> &str {
    chunk
        .get("file")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn strings_at<'a>(chunk: &'a Value, key: &str) -> impl Iterator<Item = &'a str> {
    chunk
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

/// PHP's `isCssPath`.
fn is_css(path: &str) -> bool {
    let path = path.split_once('?').map_or(path, |(path, _)| path);
    [
        "css", "less", "sass", "scss", "styl", "stylus", "pcss", "postcss",
    ]
    .iter()
    .any(|extension| {
        path.rsplit_once('.')
            .is_some_and(|(_, found)| found == *extension)
    })
}
