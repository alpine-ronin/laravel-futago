use laravel::config::Section;
use laravel::prelude::*;

use crate::http::handlers::remote::{APP_NAME, KoelGlobals};

/// `RemoteManifestController`: `PwaManifestService::getRemoteManifest()` as JSON, sent as
/// `application/manifest+json`.
pub async fn show(koel: Section<KoelGlobals>) -> laravel::Result<Response> {
    manifest_response(
        &format!("{APP_NAME} Remote Controller"),
        "remote",
        &koel.cdn_url,
    )
}

/// `PwaManifestService::buildManifest()` as JSON, sent as `application/manifest+json`;
/// `start_path` follows Koel's `base_url()`.
pub(crate) fn manifest_response(
    name: &str,
    start_path: &str,
    cdn_url: &str,
) -> laravel::Result<Response> {
    let manifest = data! {
        name => name,
        start_url => format!("{}{start_path}", base_url()),
        display => "standalone",
        orientation => "portrait",
        icons => [data! {
            src => static_url(cdn_url, "img/icon.png"),
            sizes => "192x192",
            type => "image/png",
        }],
        background_color => "#111111",
        description => "Personal audio streaming service that works.",
        theme_color => "#111111",
    };
    // PHP's json_encode escapes every `/`; serde_json never emits `\/`, so the swap is lossless.
    let body = serde_json::to_string(&manifest)?.replace('/', "\\/");

    Ok(body.with_header("content-type", "application/manifest+json"))
}

/// Koel's `base_url()`: the application URL with one trailing slash.
fn base_url() -> String {
    format!("{}/", laravel::url::to("/").trim_end_matches('/'))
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
