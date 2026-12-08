//! The parts of Laravel's Inertia adapter (`inertiajs/inertia-laravel`) that differ from
//! laravel-rust's defaults: the asset version, the shared `errors` and the page `url`.

use std::path::{Path, PathBuf};

use laravel::inertia;
use md5::{Digest, Md5};
use serde_json::{Value, json};

use crate::inertia_url;

/// `Middleware::version()`: the MD5 of `ASSET_URL`, else of the PHP app's `mix-manifest.json` or
/// `build/manifest.json`. `FUTAGO_LEGACY_PUBLIC` names the PHP `public` directory
/// (default `../legacy/public`), so both apps send the same version and Inertia never answers `409`.
pub fn version() -> Option<String> {
    if let Some(version) = asset_url_version() {
        return Some(version);
    }
    manifest_version(&legacy_public_path())
}

/// `Middleware::configure()`: the page `url` Laravel sends, see [`inertia_url::page_url`].
pub fn configure(config: inertia::Config) -> inertia::Config {
    config.resolve_url_using(|request| inertia_url::page_url(request.url()))
}

/// The `errors` prop Laravel shares: the first message of each field of the default error bag,
/// from the session's `errors` value.
pub fn validation_errors(errors: Option<Value>) -> Value {
    let Some(Value::Object(forms)) = errors else {
        return json!({});
    };
    let Some(Value::Object(fields)) = forms.get("default") else {
        return json!({});
    };

    Value::Object(
        fields
            .iter()
            .filter_map(|(field, messages)| {
                let message = match messages {
                    Value::Array(messages) => messages.first(),
                    Value::String(_) => Some(messages),
                    _ => None,
                }?;
                Some((field.clone(), message.clone()))
            })
            .collect(),
    )
}

fn asset_url_version() -> Option<String> {
    std::env::var("ASSET_URL")
        .ok()
        .filter(|url| !url.is_empty())
        .map(|url| md5_hex(url.as_bytes()))
}

fn legacy_public_path() -> PathBuf {
    std::env::var_os("FUTAGO_LEGACY_PUBLIC").map_or_else(|| PathBuf::from("../legacy/public"), PathBuf::from)
}

fn manifest_version(public: &Path) -> Option<String> {
    ["mix-manifest.json", "build/manifest.json"]
        .iter()
        .find_map(|name| std::fs::read(public.join(name)).ok())
        .map(|bytes| md5_hex(&bytes))
}

fn md5_hex(bytes: &[u8]) -> String {
    hex::encode(Md5::digest(bytes))
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    use super::{manifest_version, md5_hex, validation_errors};
    use serde_json::json;

    #[test]
    fn shares_the_first_message_for_default_form_errors() {
        let errors = json!({
            "default": {
                "email": ["Invalid email", "Too long"],
                "first_name": ["Required"],
            },
            "other": {"name": ["Other form"]},
        });

        assert_eq!(
            validation_errors(Some(errors)),
            json!({"email": "Invalid email", "first_name": "Required"})
        );
    }

    #[test]
    fn shares_no_errors_without_a_default_form() {
        assert_eq!(validation_errors(None), json!({}));
        assert_eq!(
            validation_errors(Some(json!({"contact": {"email": ["Invalid"]}}))),
            json!({})
        );
    }

    #[test]
    fn computes_the_md5_laravel_uses_for_the_manifest() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
    }

    #[test]
    fn prefers_the_mix_manifest_and_falls_back_to_the_vite_manifest() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after Unix epoch")
            .as_nanos();
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("futago-inertia-test-{}-{unique}", std::process::id()));
        fs::create_dir_all(directory.join("build")).expect("create test directory");
        fs::write(directory.join("build/manifest.json"), "vite").expect("write vite manifest");
        assert_eq!(manifest_version(&directory), Some(md5_hex(b"vite")));

        fs::write(directory.join("mix-manifest.json"), "mix").expect("write mix manifest");
        assert_eq!(manifest_version(&directory), Some(md5_hex(b"mix")));

        fs::remove_dir_all(&directory).expect("remove test directory");
    }
}
