use std::path::{Path, PathBuf};

use laravel::inertia::{self, Props, props};
use laravel::prelude::*;
use md5::{Digest, Md5};
use serde_json::{Value, json};

use crate::{
    http::{identity, inertia_url},
    models::{Account, PingCrmUser},
};

pub struct HandleInertiaRequests;

impl inertia::Middleware for HandleInertiaRequests {
    async fn share(&self, request: &Request) -> laravel::Result<Props> {
        let auth_user = if let Ok(user_id) = identity::user_id(request) {
            let user = PingCrmUser::find_or_fail(user_id).await?;
            let account = Account::find_or_fail(user.account_id).await?;

            json!({
                "id": user.id,
                "first_name": user.first_name,
                "last_name": user.last_name,
                "email": user.email,
                "owner": user.owner,
                "account": {
                    "id": account.id,
                    "name": account.name,
                },
            })
        } else {
            serde_json::Value::Null
        };
        let session = request.session()?;
        let flash = json!({
            "success": session.get::<String>("success"),
            "error": session.get::<String>("error"),
        });
        let errors = default_validation_errors(session.get::<Value>("errors"));

        Ok(props! {
            errors => errors,
            auth => json!({"user": auth_user}),
            flash => flash,
        })
    }

    fn version(&self) -> Option<String> {
        if let Some(version) = asset_url_version() {
            return Some(version);
        }
        manifest_version(&legacy_public_path())
    }

    fn configure(&self, config: inertia::Config) -> inertia::Config {
        config.resolve_url_using(|request| inertia_url::page_url(request.url()))
    }

    fn error_page(&self) -> Option<&str> {
        Some("Error")
    }
}

fn default_validation_errors(errors: Option<Value>) -> Value {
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

    use super::{default_validation_errors, manifest_version, md5_hex};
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
            default_validation_errors(Some(errors)),
            json!({"email": "Invalid email", "first_name": "Required"})
        );
    }

    #[test]
    fn shares_no_errors_without_a_default_form() {
        assert_eq!(default_validation_errors(None), json!({}));
        assert_eq!(
            default_validation_errors(Some(json!({"contact": {"email": ["Invalid"]}}))),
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
