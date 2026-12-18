use laravel::config::Section;
use laravel::prelude::*;

use crate::http::handlers::remote::{APP_NAME, KoelGlobals};

/// `RemoteManifestController`: `PwaManifestService::getRemoteManifest()` as JSON, sent as
/// `application/manifest+json`.
pub async fn show(koel: Section<KoelGlobals>) -> laravel::Result<Response> {
    let base_url = format!("{}/", laravel::url::to("/").trim_end_matches('/'));
    let manifest = data! {
        name => format!("{APP_NAME} Remote Controller"),
        start_url => format!("{base_url}remote"),
        display => "standalone",
        orientation => "portrait",
        icons => [data! {
            src => static_url(&koel.cdn_url, "img/icon.png"),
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

/// Koel's `static_url()`: the CDN when one is set, otherwise `asset()`.
fn static_url(cdn_url: &str, name: &str) -> String {
    let cdn_url = cdn_url.trim_matches(|character| character == '/' || character == ' ');
    if cdn_url.is_empty() {
        laravel::url::to(name)
    } else {
        format!("{cdn_url}/{}", name.trim_start_matches('/').trim())
    }
}
