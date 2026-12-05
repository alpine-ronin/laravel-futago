//! Laravel session resolution and the signed identity header sent to both upstreams.

use std::{fs, io, path::PathBuf};

use aes::Aes256;
use axum::http::{HeaderMap, HeaderValue, header::COOKIE};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use cbc::cipher::{BlockModeDecrypt, KeyIvInit, block_padding::Pkcs7};
use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use sha1::Sha1;
use sha2::Sha256;
use thiserror::Error;

/// Header carrying the signed identity, `v1.<user id>.<unix seconds>.<hex HMAC-SHA256>`.
pub const IDENTITY_HEADER: &str = "x-futago-identity";

const IDENTITY_VERSION: &str = "v1";
/// `login_web_` followed by `sha1('Illuminate\Auth\SessionGuard')`, the key Laravel's `web` guard stores.
const LOGIN_KEY: &str = "login_web_59ba36addc2b2f9401580f014c7f58ea4e30989d";

/// `[identity]` section of `futago.toml`.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct IdentityConfig {
    /// Laravel `.env` file holding `APP_KEY`.
    pub legacy_env: PathBuf,
    /// Directory of Laravel's `file` session driver.
    pub session_dir: PathBuf,
    /// Laravel session cookie name.
    pub session_cookie: String,
}

/// Errors raised while resolving or signing an identity.
#[derive(Debug, Error)]
pub enum IdentityError {
    /// The Laravel `.env` file could not be read.
    #[error("could not read {path}: {source}")]
    ReadEnv {
        /// Path of the `.env` file.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// `APP_KEY` is missing or is not a base64 256-bit key.
    #[error("APP_KEY must be `base64:` followed by a 32-byte key")]
    InvalidAppKey,
    /// The shared signing secret is empty.
    #[error("the identity secret must not be empty")]
    EmptySecret,
    /// The encrypted cookie payload is malformed or its MAC does not match.
    #[error("invalid encrypted cookie")]
    InvalidCookie,
    /// The session id is not 40 alphanumeric characters.
    #[error("invalid session id")]
    InvalidSessionId,
    /// The session file could not be read.
    #[error("could not read session file: {0}")]
    ReadSession(#[source] io::Error),
}

/// Reads Laravel's encrypted session cookie and its `file` driver session.
#[derive(Clone)]
pub struct LaravelSession {
    key: [u8; 32],
    cookie_name: String,
    session_dir: PathBuf,
}

impl LaravelSession {
    /// Builds a reader from `APP_KEY` (`base64:...`), the cookie name and the session directory.
    pub fn new(
        app_key: &str,
        cookie_name: impl Into<String>,
        session_dir: impl Into<PathBuf>,
    ) -> Result<Self, IdentityError> {
        let encoded = app_key
            .strip_prefix("base64:")
            .ok_or(IdentityError::InvalidAppKey)?;
        let key = STANDARD
            .decode(encoded)
            .ok()
            .and_then(|key| <[u8; 32]>::try_from(key).ok())
            .ok_or(IdentityError::InvalidAppKey)?;
        Ok(Self {
            key,
            cookie_name: cookie_name.into(),
            session_dir: session_dir.into(),
        })
    }

    /// Builds a reader from an [`IdentityConfig`], reading `APP_KEY` from its `.env` file.
    pub fn from_config(config: &IdentityConfig) -> Result<Self, IdentityError> {
        let env =
            fs::read_to_string(&config.legacy_env).map_err(|source| IdentityError::ReadEnv {
                path: config.legacy_env.clone(),
                source,
            })?;
        let app_key = env
            .lines()
            .find_map(|line| line.trim().strip_prefix("APP_KEY="))
            .map(|value| value.trim().trim_matches('"'))
            .ok_or(IdentityError::InvalidAppKey)?;
        Self::new(app_key, config.session_cookie.clone(), &config.session_dir)
    }

    /// Decrypts the session cookie value as Laravel's `EncryptCookies` wrote it and returns the session id.
    pub fn session_id(&self, cookie_value: &str) -> Result<String, IdentityError> {
        let payload = percent_decode(cookie_value).ok_or(IdentityError::InvalidCookie)?;
        let plaintext = self.decrypt(&payload)?;
        let plaintext = String::from_utf8(plaintext).map_err(|_| IdentityError::InvalidCookie)?;
        let (prefix, session_id) = plaintext
            .split_once('|')
            .ok_or(IdentityError::InvalidCookie)?;
        let mut expected = Hmac::<Sha1>::new_from_slice(&self.key).expect("HMAC accepts any key");
        expected.update(format!("{}v2", self.cookie_name).as_bytes());
        let prefix = hex::decode(prefix).map_err(|_| IdentityError::InvalidCookie)?;
        expected
            .verify_slice(&prefix)
            .map_err(|_| IdentityError::InvalidCookie)?;
        if session_id.len() != 40 || !session_id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return Err(IdentityError::InvalidSessionId);
        }
        Ok(session_id.to_owned())
    }

    /// Path of the `file` driver session for a validated session id.
    #[must_use]
    pub fn session_path(&self, session_id: &str) -> PathBuf {
        self.session_dir.join(session_id)
    }

    /// Resolves the logged-in user from the request's `Cookie` headers, reading the session file.
    pub async fn user_id(&self, headers: &HeaderMap) -> Result<Option<u64>, IdentityError> {
        let Some(cookie) = find_cookie(headers, &self.cookie_name) else {
            return Ok(None);
        };
        let session_id = self.session_id(&cookie)?;
        match tokio::fs::read_to_string(self.session_path(&session_id)).await {
            Ok(session) => Ok(logged_in_user(&session)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(IdentityError::ReadSession(error)),
        }
    }

    fn decrypt(&self, payload: &str) -> Result<Vec<u8>, IdentityError> {
        #[derive(Deserialize)]
        struct Envelope {
            iv: String,
            value: String,
            mac: String,
        }

        let envelope = STANDARD
            .decode(payload)
            .ok()
            .and_then(|json| serde_json::from_slice::<Envelope>(&json).ok())
            .ok_or(IdentityError::InvalidCookie)?;
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.key).expect("HMAC accepts any key");
        mac.update(envelope.iv.as_bytes());
        mac.update(envelope.value.as_bytes());
        let tag = hex::decode(&envelope.mac).map_err(|_| IdentityError::InvalidCookie)?;
        mac.verify_slice(&tag)
            .map_err(|_| IdentityError::InvalidCookie)?;
        let iv = STANDARD
            .decode(&envelope.iv)
            .map_err(|_| IdentityError::InvalidCookie)?;
        let ciphertext = STANDARD
            .decode(&envelope.value)
            .map_err(|_| IdentityError::InvalidCookie)?;
        cbc::Decryptor::<Aes256>::new_from_slices(&self.key, &iv)
            .map_err(|_| IdentityError::InvalidCookie)?
            .decrypt_padded_vec::<Pkcs7>(&ciphertext)
            .map_err(|_| IdentityError::InvalidCookie)
    }
}

/// Signs and verifies the identity header with a secret shared by the proxy and both apps.
#[derive(Clone)]
pub struct IdentitySigner {
    secret: Vec<u8>,
}

impl IdentitySigner {
    /// Builds a signer from a non-empty shared secret.
    pub fn new(secret: impl Into<Vec<u8>>) -> Result<Self, IdentityError> {
        let secret = secret.into();
        if secret.is_empty() {
            return Err(IdentityError::EmptySecret);
        }
        Ok(Self { secret })
    }

    /// Header value asserting `user_id` at `issued_at` (Unix seconds).
    #[must_use]
    pub fn sign(&self, user_id: u64, issued_at: u64) -> String {
        let payload = format!("{IDENTITY_VERSION}.{user_id}.{issued_at}");
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.secret).expect("HMAC accepts any key");
        mac.update(payload.as_bytes());
        let signature = hex::encode(mac.finalize().into_bytes());
        format!("{payload}.{signature}")
    }
}

/// Resolves the Laravel session user and builds the signed identity header.
#[derive(Clone)]
pub struct IdentityResolver {
    session: LaravelSession,
    signer: IdentitySigner,
}

impl IdentityResolver {
    /// Combines a session reader and a signer.
    #[must_use]
    pub fn new(session: LaravelSession, signer: IdentitySigner) -> Self {
        Self { session, signer }
    }

    /// Signed header for the request's session user, or `None` for a guest or an unreadable session.
    pub async fn header_for(&self, headers: &HeaderMap, now: u64) -> Option<HeaderValue> {
        match self.session.user_id(headers).await {
            Ok(Some(user_id)) => HeaderValue::from_str(&self.signer.sign(user_id, now)).ok(),
            Ok(None) => None,
            Err(error) => {
                tracing::debug!(%error, "no identity resolved from the session cookie");
                None
            }
        }
    }
}

/// User id stored by Laravel's `web` guard in a PHP-serialized session, if any.
#[must_use]
pub fn logged_in_user(session: &str) -> Option<u64> {
    let key = format!("s:{}:\"{LOGIN_KEY}\";i:", LOGIN_KEY.len());
    let rest = &session[session.find(&key)? + key.len()..];
    let digits = &rest[..rest.find(';')?];
    digits.parse().ok().filter(|id| *id > 0)
}

fn find_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(cookie, _)| *cookie == name)
        .map(|(_, value)| value.to_owned())
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = input.get(index + 1..index + 3)?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

#[cfg(test)]
mod tests {
    use super::{IdentitySigner, LaravelSession, logged_in_user};
    use axum::http::{HeaderMap, HeaderValue, header::COOKIE};

    /// Generated by Laravel's `Encrypter` and `CookieValuePrefix` with `APP_KEY` below.
    const APP_KEY: &str = "base64:BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";
    const ENCRYPTED: &str = "eyJpdiI6IlVQSEtCRENlV0xHRDRPcmNPeXEzREE9PSIsInZhbHVlIjoidVdIaXR2dWZ5amRwbWxaVmtvbGMyNHNtSUljUnloWTlXaGQwWHMyaVRkNWNyNDdwRml5T1JQZExFcGowY2xJdEpzMlB0dllCTjBCdWVhbkNMbnMrcjhSbkF1V3FjWCtQUy9Ccncyd0ZHMXFheTBPZ0N3SUhTakRRc21xZk1rdWsiLCJtYWMiOiI0MzNiNmJkMzliMGY4ZGQ0MTYwOWNjMGNhMzg1MmFhODE2NmU0YzhiNGZiZDU3ZTc1NTAzNjUyZWEwMGJiOWVlIiwidGFnIjoiIn0%3D";
    const SESSION_ID: &str = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789abcd";

    fn session(dir: &std::path::Path) -> LaravelSession {
        LaravelSession::new(APP_KEY, "laravel_session", dir).expect("valid key")
    }

    #[test]
    fn decrypts_a_laravel_session_cookie() {
        let id = session(std::path::Path::new("/nonexistent"))
            .session_id(ENCRYPTED)
            .expect("cookie decrypts");

        assert_eq!(id, SESSION_ID);
    }

    #[test]
    fn rejects_a_cookie_with_a_wrong_key_name_or_mac() {
        let other_key = LaravelSession::new(
            "base64:CAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAg=",
            "laravel_session",
            "/nonexistent",
        )
        .expect("valid key");
        let other_name =
            LaravelSession::new(APP_KEY, "other_session", "/nonexistent").expect("valid key");
        let tampered = ENCRYPTED.replacen("eyJpdiI6", "eyJpdiI7", 1);

        assert!(other_key.session_id(ENCRYPTED).is_err());
        assert!(other_name.session_id(ENCRYPTED).is_err());
        assert!(
            session(std::path::Path::new("/nonexistent"))
                .session_id(&tampered)
                .is_err()
        );
        assert!(LaravelSession::new("not-base64", "laravel_session", "/x").is_err());
    }

    #[test]
    fn reads_the_web_guard_user_from_a_php_session() {
        let session = r#"a:3:{s:6:"_token";s:40:"tok";s:50:"login_web_59ba36addc2b2f9401580f014c7f58ea4e30989d";i:42;s:6:"_flash";a:0:{}}"#;

        assert_eq!(logged_in_user(session), Some(42));
        assert_eq!(logged_in_user(r#"a:1:{s:6:"_token";s:3:"tok";}"#), None);
    }

    #[test]
    fn login_key_is_the_session_guard_class_hash() {
        use sha1::{Digest, Sha1};

        let hash = hex::encode(Sha1::digest(br"Illuminate\Auth\SessionGuard"));

        assert_eq!(super::LOGIN_KEY, format!("login_web_{hash}"));
    }

    #[tokio::test]
    async fn resolves_the_user_from_cookie_and_session_file() {
        let dir = std::env::temp_dir().join(format!("futago-identity-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::fs::write(
            dir.join(SESSION_ID),
            r#"a:1:{s:50:"login_web_59ba36addc2b2f9401580f014c7f58ea4e30989d";i:7;}"#,
        )
        .expect("session file");
        let mut headers = HeaderMap::new();
        headers.insert(
            COOKIE,
            HeaderValue::from_str(&format!("XSRF-TOKEN=x; laravel_session={ENCRYPTED}"))
                .expect("header"),
        );

        let user = session(&dir).user_id(&headers).await;
        std::fs::remove_dir_all(&dir).expect("cleanup");

        assert_eq!(user.expect("readable session"), Some(7));
    }

    #[test]
    fn signs_with_hmac_sha256_over_version_user_and_time() {
        let signer = IdentitySigner::new("secret").expect("secret");

        // printf 'v1.1.1700000000' | openssl dgst -sha256 -hmac secret
        assert_eq!(
            signer.sign(1, 1_700_000_000),
            "v1.1.1700000000.23c666bffe3fc56aa87e33775011c98f64a7c8d838292c02ad9d3c8c39852bd9"
        );
        assert!(IdentitySigner::new("").is_err());
    }
}
