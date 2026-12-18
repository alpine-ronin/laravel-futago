use laravel::config::Section;
use laravel::prelude::*;

use crate::http::handlers::remote::{APP_NAME, KoelGlobals};
use crate::http::handlers::remote_manifest::manifest_response;

/// `AppManifestController`: `PwaManifestService::getAppManifest()` as JSON, sent as
/// `application/manifest+json`.
pub async fn show(koel: Section<KoelGlobals>) -> laravel::Result<Response> {
    manifest_response(APP_NAME, "", &koel.cdn_url)
}
