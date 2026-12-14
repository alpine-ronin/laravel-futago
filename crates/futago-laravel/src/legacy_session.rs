//! The Laravel PHP app's own session, read and written the way PHP does, so a route served by
//! Rust can sign a user in or out of the app they keep browsing on PHP.
//!
//! Covers the `file` driver without `SESSION_ENCRYPT`, `EncryptCookies` with its `v2` value
//! prefix, the `XSRF-TOKEN` cookie and `VerifyCsrfToken`. The PHP app's `.env` gives `APP_KEY`
//! and the session settings: `FUTAGO_LEGACY_ENV` names it (default `../legacy/.env`) and
//! `FUTAGO_LEGACY_STORAGE` its `storage` directory (default `../legacy/storage`).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use aes::Aes256;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use cbc::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit, block_padding::Pkcs7};
use hmac::{Hmac, KeyInit, Mac};
use laravel::http::middleware::PreventRequestForgery;
use laravel::http::{HeaderValue, Next, Request, Response, header, middleware};
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::Sha256;
use subtle::ConstantTimeEq;

use crate::php::{self, Key, Value};

/// The cookie JavaScript clients copy into `X-XSRF-TOKEN`.
pub const XSRF_COOKIE: &str = "XSRF-TOKEN";
/// Response header through which handlers hand PHP-format cookies to [`legacy_cookies`].
const LEGACY_SET_COOKIE: &str = "x-futago-legacy-set-cookie";
/// Request header where [`legacy_cookies`] keeps the `Cookie` header as the browser sent it:
/// laravel-rust's `EncryptCookies` drops the cookies its own key cannot decrypt.
const LEGACY_COOKIE: &str = "x-futago-legacy-cookie";

/// The PHP app's key and session settings.
#[derive(Debug, Clone)]
pub struct LegacyConfig {
    key: [u8; 32],
    /// `APP_KEY` as written, `base64:` prefix included: `UrlGenerator` signs URLs with this string.
    url_key: String,
    /// `SESSION_COOKIE`, else `<snake APP_NAME>_session`.
    pub session_cookie: String,
    /// `SESSION_LIFETIME`, in minutes.
    pub lifetime_minutes: u64,
    /// `SESSION_SECURE_COOKIE`.
    pub secure: bool,
    /// `storage` directory of the PHP app.
    pub storage: PathBuf,
}

impl LegacyConfig {
    /// Reads `APP_KEY`, `APP_NAME`, `SESSION_COOKIE`, `SESSION_LIFETIME` and
    /// `SESSION_SECURE_COOKIE` from the PHP app's `.env` text.
    #[must_use]
    pub fn from_env_file(env: &str, storage: PathBuf) -> Option<Self> {
        let value = |name: &str| {
            env.lines().find_map(|line| {
                let value = line.trim().strip_prefix(name)?.strip_prefix('=')?;
                let value = value.trim().trim_matches('"');
                (!value.is_empty() && value != "null").then(|| value.to_owned())
            })
        };
        let url_key = value("APP_KEY")?;
        let key = STANDARD
            .decode(url_key.strip_prefix("base64:")?)
            .ok()
            .and_then(|key| <[u8; 32]>::try_from(key).ok())?;
        let session_cookie = value("SESSION_COOKIE").unwrap_or_else(|| {
            let name = value("APP_NAME").unwrap_or_else(|| "laravel".to_owned());
            format!("{}_session", snake(&name))
        });
        Some(Self {
            key,
            url_key,
            session_cookie,
            lifetime_minutes: value("SESSION_LIFETIME")
                .and_then(|minutes| minutes.parse().ok())
                .unwrap_or(120),
            secure: value("SESSION_SECURE_COOKIE").is_some_and(|flag| flag == "true"),
            storage,
        })
    }

    /// `hash_hmac('sha256', $url, config('app.key'))`: the `signature` of a signed URL.
    #[must_use]
    pub fn url_signature(&self, url: &str) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(self.url_key.as_bytes()).expect("HMAC accepts any key");
        mac.update(url.as_bytes());
        hex::encode(mac.finalize().into_bytes())
    }

    /// Directory of the `file` session driver.
    #[must_use]
    pub fn sessions(&self) -> PathBuf {
        self.storage.join("framework/sessions")
    }

    /// Directory of the `file` cache store.
    #[must_use]
    pub fn cache(&self) -> PathBuf {
        self.storage.join("framework/cache/data")
    }

    /// `Encrypter::encrypt($value, false)`: the base64 JSON payload with `iv`, `value`, `mac`, `tag`.
    #[must_use]
    pub fn encrypt(&self, plaintext: &[u8]) -> String {
        #[derive(Serialize)]
        struct Payload<'a> {
            iv: &'a str,
            value: &'a str,
            mac: &'a str,
            tag: &'a str,
        }

        let iv: [u8; 16] = rand::random();
        let ciphertext =
            cbc::Encryptor::<Aes256>::new(&self.key.into(), &iv.into()).encrypt_padded_vec::<Pkcs7>(plaintext);
        let iv = STANDARD.encode(iv);
        let value = STANDARD.encode(ciphertext);
        let mac = hex::encode(self.mac(&iv, &value));
        let json = serde_json::to_vec(&Payload {
            iv: &iv,
            value: &value,
            mac: &mac,
            tag: "",
        })
        .expect("a payload of strings serializes");
        STANDARD.encode(json)
    }

    /// `Encrypter::decrypt($payload, false)`, `None` when the payload or its MAC is invalid.
    #[must_use]
    pub fn decrypt(&self, payload: &str) -> Option<Vec<u8>> {
        #[derive(Deserialize)]
        struct Payload {
            iv: String,
            value: String,
            mac: String,
        }

        let payload: Payload = serde_json::from_slice(&STANDARD.decode(payload).ok()?).ok()?;
        let mac = hex::decode(&payload.mac).ok()?;
        if !bool::from(self.mac(&payload.iv, &payload.value).ct_eq(&mac)) {
            return None;
        }
        let iv = STANDARD.decode(&payload.iv).ok()?;
        let ciphertext = STANDARD.decode(&payload.value).ok()?;
        cbc::Decryptor::<Aes256>::new_from_slices(&self.key, &iv)
            .ok()?
            .decrypt_padded_vec::<Pkcs7>(&ciphertext)
            .ok()
    }

    fn mac(&self, iv: &str, value: &str) -> Vec<u8> {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.key).expect("HMAC accepts any key");
        mac.update(iv.as_bytes());
        mac.update(value.as_bytes());
        mac.finalize().into_bytes().to_vec()
    }

    /// `CookieValuePrefix::create($name, $key)`: the hex HMAC-SHA1 of `<name>v2`, then `|`.
    fn cookie_prefix(&self, name: &str) -> String {
        let mut mac = Hmac::<Sha1>::new_from_slice(&self.key).expect("HMAC accepts any key");
        mac.update(format!("{name}v2").as_bytes());
        format!("{}|", hex::encode(mac.finalize().into_bytes()))
    }

    /// The value `EncryptCookies` sends for a cookie.
    #[must_use]
    pub fn encrypt_cookie(&self, name: &str, value: &str) -> String {
        self.encrypt(format!("{}{value}", self.cookie_prefix(name)).as_bytes())
    }

    /// The value `EncryptCookies` reads from a cookie, `None` when it was not encrypted for it.
    #[must_use]
    pub fn decrypt_cookie(&self, name: &str, payload: &str) -> Option<String> {
        let plaintext = String::from_utf8(self.decrypt(payload)?).ok()?;
        plaintext.strip_prefix(&self.cookie_prefix(name)).map(str::to_owned)
    }

    /// A `Set-Cookie` value as Laravel's cookie jar writes it, for `minutes` from now.
    #[must_use]
    pub fn set_cookie(&self, name: &str, value: &str, minutes: u64, http_only: bool) -> String {
        let seconds = minutes * 60;
        let expires = httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(seconds));
        let encoded = raw_url_encode(&self.encrypt_cookie(name, value));
        self.cookie_line(
            name,
            &encoded,
            &format!("expires={expires}; Max-Age={seconds}"),
            http_only,
        )
    }

    /// The `Set-Cookie` value of `Cookie::forget($name)`: an empty value 2,628,000 minutes in
    /// the past, which `EncryptCookies` still encrypts.
    #[must_use]
    pub fn forget_cookie(&self, name: &str) -> String {
        let expires = httpdate::fmt_http_date(SystemTime::now() - Duration::from_secs(2_628_000 * 60));
        let encoded = raw_url_encode(&self.encrypt_cookie(name, ""));
        self.cookie_line(name, &encoded, &format!("expires={expires}; Max-Age=0"), true)
    }

    fn cookie_line(&self, name: &str, value: &str, lifetime: &str, http_only: bool) -> String {
        let secure = if self.secure { "; secure" } else { "" };
        let http_only = if http_only { "; httponly" } else { "" };
        format!("{name}={value}; {lifetime}; path=/{secure}{http_only}; samesite=lax")
    }

    /// A cookie of the request decrypted with the PHP app's key, from the `Cookie` header kept by
    /// [`legacy_cookies`] (or the request's own when that middleware did not run).
    #[must_use]
    pub fn request_cookie(&self, request: &Request, name: &str) -> Option<String> {
        let cookies = request
            .header(LEGACY_COOKIE)
            .or_else(|| request.header(header::COOKIE))?;
        let payload = raw_cookie(cookies, name)?;
        self.decrypt_cookie(name, &payload)
    }
}

/// The PHP app's settings, read once; `None` when its `.env` is missing or has no valid `APP_KEY`.
pub fn config() -> Option<&'static LegacyConfig> {
    static CONFIG: OnceLock<Option<LegacyConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let env = std::env::var("FUTAGO_LEGACY_ENV").unwrap_or_else(|_| "../legacy/.env".to_owned());
            let storage = std::env::var("FUTAGO_LEGACY_STORAGE").unwrap_or_else(|_| "../legacy/storage".to_owned());
            let config = fs::read_to_string(&env)
                .ok()
                .and_then(|text| LegacyConfig::from_env_file(&text, PathBuf::from(storage)));
            if config.is_none() {
                tracing::warn!(env, "no Laravel PHP session settings: legacy sessions are off");
            }
            config
        })
        .as_ref()
}

/// The PHP app's settings, or a `500` for a route that cannot work without them.
pub fn require_config() -> laravel::Result<&'static LegacyConfig> {
    match config() {
        Some(config) => Ok(config),
        None => laravel::abort!(500, "the Laravel PHP app's .env is not readable"),
    }
}

/// A session of the PHP app, loaded from its `file` driver.
#[derive(Debug, Clone)]
pub struct LegacySession {
    id: String,
    data: Vec<(Key, Value)>,
    from_cookie: bool,
    destroy: Vec<String>,
}

impl LegacySession {
    /// `StartSession`: the session named by the request's cookie, else a new one, with a CSRF token.
    pub async fn start(config: &LegacyConfig, request: &Request) -> Self {
        let id = session_cookie_id(config, request);
        let from_cookie = id.is_some();
        let id = id.unwrap_or_else(new_id);
        let data = read_session(config.sessions().join(&id), config.lifetime_minutes).await;
        let mut session = Self {
            id,
            data,
            from_cookie,
            destroy: Vec::new(),
        };
        if session.token().is_none() {
            session.regenerate_token();
        }
        session
    }

    /// Whether the request carried a valid cookie for this session.
    #[must_use]
    pub const fn from_cookie(&self) -> bool {
        self.from_cookie
    }

    /// The session id.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The CSRF token.
    #[must_use]
    pub fn token(&self) -> Option<&str> {
        self.get("_token").and_then(Value::as_str)
    }

    /// A top-level value.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Value> {
        php::lookup(&self.data, key)
    }

    /// Stores a top-level value, replacing the previous one in place.
    pub fn put(&mut self, key: &str, value: Value) {
        put(&mut self.data, key, value);
    }

    /// Removes and returns a top-level value.
    pub fn remove(&mut self, key: &str) -> Option<Value> {
        let index = self.data.iter().position(|(entry, _)| *entry == Key::from(key))?;
        Some(self.data.remove(index).1)
    }

    /// `Store::flash`: the value lives until the end of the next request.
    pub fn flash(&mut self, key: &str, value: Value) {
        self.put(key, value);
        let mut new = self.flash_list("new");
        new.push(key.to_owned());
        self.set_flash_list("new", &new);
        let old: Vec<String> = self
            .flash_list("old")
            .into_iter()
            .filter(|entry| entry != key)
            .collect();
        self.set_flash_list("old", &old);
    }

    /// `RedirectResponse::withErrors` for the `default` bag: flashes `errors` as the
    /// `ViewErrorBag` PHP pages read, holding each field's messages in order.
    pub fn flash_errors(&mut self, errors: &[(String, Vec<String>)]) {
        let messages = errors
            .iter()
            .map(|(field, messages)| {
                let list = messages
                    .iter()
                    .zip(0..)
                    .map(|(message, index)| (Key::Int(index), Value::from(message.as_str())))
                    .collect();
                (Key::from(field.as_str()), Value::Array(list))
            })
            .collect();
        let bag = Value::Object(
            b"Illuminate\\Support\\MessageBag".to_vec(),
            vec![
                (Key::Str(b"\0*\0messages".to_vec()), Value::Array(messages)),
                (Key::Str(b"\0*\0format".to_vec()), Value::from(":message")),
            ],
        );
        let view_bag = Value::Object(
            b"Illuminate\\Support\\ViewErrorBag".to_vec(),
            vec![(
                Key::Str(b"\0*\0bags".to_vec()),
                Value::Array(vec![(Key::from("default"), bag)]),
            )],
        );
        self.flash("errors", view_bag);
    }

    /// `Store::pull('url.intended')`: the URL `Authenticate` saved before sending a guest to login.
    pub fn pull_intended(&mut self) -> Option<String> {
        let url = self.data.iter_mut().find_map(|(key, value)| match value {
            Value::Array(url) if *key == Key::from("url") => Some(url),
            _ => None,
        })?;
        let index = url.iter().position(|(key, _)| *key == Key::from("intended"))?;
        url.remove(index).1.as_str().map(str::to_owned)
    }

    /// `Store::previousUrl`.
    #[must_use]
    pub fn previous_url(&self) -> Option<&str> {
        self.get("_previous")?.get("url")?.as_str()
    }

    /// `Store::regenerateToken`.
    pub fn regenerate_token(&mut self) {
        self.put("_token", Value::from(laravel::str::random(40)));
    }

    /// `Store::migrate`: a new id, deleting the old session file when `destroy` is set.
    pub fn migrate(&mut self, destroy: bool) {
        let old = std::mem::replace(&mut self.id, new_id());
        if destroy {
            self.destroy.push(old);
        }
    }

    /// `Store::regenerate`: a new id and a new CSRF token, keeping the data.
    pub fn regenerate(&mut self, destroy: bool) {
        self.migrate(destroy);
        self.regenerate_token();
    }

    /// `Store::invalidate`: no data and a new id, deleting the old session file.
    pub fn invalidate(&mut self) {
        self.data.clear();
        self.migrate(true);
    }

    /// `VerifyCsrfToken::tokensMatch`, with the `_token` field the handler read from the body.
    #[must_use]
    pub fn tokens_match(&self, config: &LegacyConfig, request: &Request, field: Option<&str>) -> bool {
        let sent = field
            .filter(|token| !token.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                request
                    .header("x-csrf-token")
                    .filter(|token| !token.is_empty())
                    .map(str::to_owned)
            })
            .or_else(|| {
                // `CookieValuePrefix::remove` drops the 41-byte prefix without checking it.
                let header = request.header("x-xsrf-token")?;
                let plaintext = String::from_utf8(config.decrypt(header)?).ok()?;
                plaintext.get(41..).map(str::to_owned)
            });
        match (self.token(), sent) {
            (Some(expected), Some(sent)) => bool::from(expected.as_bytes().ct_eq(sent.as_bytes())),
            _ => false,
        }
    }

    /// `StartSession` at the end of the request: ages flash data, writes the file, deletes the
    /// migrated ones, and returns the session and `XSRF-TOKEN` cookies to send.
    pub async fn save(mut self, config: &LegacyConfig) -> io::Result<Vec<String>> {
        let old = self.flash_list("old");
        for key in &old {
            self.remove(key);
        }
        let new = self.flash_list("new");
        self.set_flash_list("old", &new);
        self.set_flash_list("new", &[]);

        let cookies = vec![
            config.set_cookie(
                XSRF_COOKIE,
                self.token().unwrap_or_default(),
                config.lifetime_minutes,
                false,
            ),
            config.set_cookie(&config.session_cookie, &self.id, config.lifetime_minutes, true),
        ];
        let sessions = config.sessions();
        let path = sessions.join(&self.id);
        let destroy: Vec<PathBuf> = self.destroy.iter().map(|id| sessions.join(id)).collect();
        let contents = php::serialize(&Value::Array(self.data));
        tokio::task::spawn_blocking(move || {
            for old in destroy {
                if let Err(error) = fs::remove_file(old)
                    && error.kind() != io::ErrorKind::NotFound
                {
                    return Err(error);
                }
            }
            write_locked(&path, &contents)
        })
        .await
        .map_err(io::Error::other)??;
        Ok(cookies)
    }

    fn flash_list(&self, bucket: &str) -> Vec<String> {
        self.get("_flash")
            .and_then(|flash| flash.get(bucket))
            .and_then(Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|(_, key)| key.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn set_flash_list(&mut self, bucket: &str, keys: &[String]) {
        let list = Value::Array(
            keys.iter()
                .zip(0..)
                .map(|(key, index)| (Key::Int(index), Value::from(key.as_str())))
                .collect(),
        );
        let mut flash = match self.remove_in_place("_flash") {
            Some(Value::Array(entries)) => entries,
            _ => Vec::new(),
        };
        put(&mut flash, bucket, list);
        self.put("_flash", Value::Array(flash));
    }

    fn remove_in_place(&mut self, key: &str) -> Option<Value> {
        let slot = self.data.iter_mut().find(|(entry, _)| *entry == Key::from(key))?;
        Some(std::mem::replace(&mut slot.1, Value::Null))
    }
}

/// The id in the request's PHP session cookie, when it decrypts with the PHP key and is valid.
#[must_use]
pub fn session_cookie_id(config: &LegacyConfig, request: &Request) -> Option<String> {
    config
        .request_cookie(request, &config.session_cookie)
        .filter(|id| is_valid_id(id))
}

/// CSRF protection for routes that work on the PHP session. With a PHP session cookie, the handler
/// checks the token against that session ([`LegacySession::tokens_match`]), as `VerifyCsrfToken`
/// does; otherwise laravel-rust's `PreventRequestForgery` checks it against the Rust session.
/// Register with `.without_middleware::<PreventRequestForgery>().middleware(legacy_csrf)`.
#[middleware]
pub async fn legacy_csrf(request: Request, next: Next) -> laravel::Result<Response> {
    if config().is_some_and(|config| session_cookie_id(config, &request).is_some()) {
        return Ok(next.run(request).await);
    }
    PreventRequestForgery::new().handle(request, next).await
}

/// Adds PHP-format `Set-Cookie` values to a response; [`legacy_cookies`] sends them.
pub fn attach_cookies(response: &mut Response, cookies: &[String]) {
    for cookie in cookies {
        if let Ok(value) = HeaderValue::from_str(cookie) {
            response.headers_mut().append(LEGACY_SET_COOKIE, value);
        }
    }
}

/// Keeps the browser on the PHP app's session. Prepended to the `web` group, it runs outside
/// `EncryptCookies`, `StartSession` and CSRF protection. It keeps the raw `Cookie` header for
/// [`LegacyConfig::request_cookie`], and when the request carries a PHP session cookie, or a handler
/// attached PHP cookies, it drops the session and `XSRF-TOKEN` cookies laravel-rust set with its
/// own key, which would otherwise replace the PHP ones, then sends the PHP ones.
#[middleware]
pub async fn legacy_cookies(mut request: Request, next: Next) -> Response {
    let Some(config) = config() else {
        return next.run(request).await;
    };
    let headers = request.headers_mut();
    headers.remove(LEGACY_COOKIE);
    if let Some(cookies) = headers.get(header::COOKIE).cloned() {
        headers.insert(LEGACY_COOKIE, cookies);
    }
    let php_client = session_cookie_id(config, &request).is_some();
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    let legacy: Vec<HeaderValue> = headers.get_all(LEGACY_SET_COOKIE).iter().cloned().collect();
    headers.remove(LEGACY_SET_COOKIE);
    if !php_client && legacy.is_empty() {
        return response;
    }
    let kept: Vec<HeaderValue> = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter(|cookie| {
            let name = cookie
                .to_str()
                .ok()
                .and_then(|cookie| cookie.split_once('='))
                .map_or("", |(name, _)| name.trim());
            name != config.session_cookie && name != XSRF_COOKIE
        })
        .cloned()
        .collect();
    headers.remove(header::SET_COOKIE);
    for cookie in kept.into_iter().chain(legacy) {
        headers.append(header::SET_COOKIE, cookie);
    }
    response
}

/// Sets `key` in array entries, in place when it exists, else at the end, as PHP does.
fn put(entries: &mut Vec<(Key, Value)>, key: &str, value: Value) {
    match entries.iter_mut().find(|(entry, _)| *entry == Key::from(key)) {
        Some(slot) => slot.1 = value,
        None => entries.push((Key::from(key), value)),
    }
}

/// `Store::isValidId`: 40 alphanumeric characters.
fn is_valid_id(id: &str) -> bool {
    id.len() == 40 && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

fn new_id() -> String {
    laravel::str::random(40)
}

/// `FileSessionHandler::read`: the data of a file younger than the lifetime, read under a shared
/// lock; an unreadable or expired file is an empty session.
async fn read_session(path: PathBuf, lifetime_minutes: u64) -> Vec<(Key, Value)> {
    let read = tokio::task::spawn_blocking(move || -> io::Result<Option<Vec<u8>>> {
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let age = file.metadata()?.modified()?.elapsed().unwrap_or_default();
        if age > Duration::from_secs(lifetime_minutes * 60) {
            return Ok(None);
        }
        file.lock_shared()?;
        let mut contents = Vec::new();
        (&file).read_to_end(&mut contents)?;
        Ok(Some(contents))
    })
    .await;
    match read {
        Ok(Ok(Some(contents))) => match php::unserialize(&contents) {
            Ok(Value::Array(entries)) => entries,
            _ => Vec::new(),
        },
        Ok(Ok(None)) => Vec::new(),
        Ok(Err(error)) => {
            tracing::warn!(%error, "could not read a Laravel PHP session file");
            Vec::new()
        }
        Err(error) => {
            tracing::warn!(%error, "the Laravel PHP session read did not finish");
            Vec::new()
        }
    }
}

/// `file_put_contents($path, $contents, LOCK_EX)`.
pub(crate) fn write_locked(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create(true).truncate(false).open(path)?;
    file.lock()?;
    file.set_len(0)?;
    file.write_all(contents)?;
    file.flush()
}

/// `Str::snake` of `APP_NAME` as Laravel's session config builds the cookie name.
fn snake(name: &str) -> String {
    name.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect()
}

/// PHP's `rawurlencode` for base64 text.
fn raw_url_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// The percent-decoded value of cookie `name` in a `Cookie` header.
fn raw_cookie(header: &str, name: &str) -> Option<String> {
    let value = header.split(';').find_map(|pair| {
        let (key, value) = pair.trim().split_once('=')?;
        (key == name).then_some(value)
    })?;
    let mut bytes = Vec::with_capacity(value.len());
    let mut rest = value.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        if byte == b'%' && tail.len() >= 2 {
            bytes.push(u8::from_str_radix(std::str::from_utf8(&tail[..2]).ok()?, 16).ok()?);
            rest = &tail[2..];
        } else {
            bytes.push(byte);
            rest = tail;
        }
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::{LegacyConfig, LegacySession, raw_cookie};
    use crate::php::Value;

    fn config() -> LegacyConfig {
        let env =
            "APP_NAME=\"Ping CRM\"\nAPP_KEY=base64:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=\nSESSION_LIFETIME=30\n";
        LegacyConfig::from_env_file(env, std::env::temp_dir()).unwrap()
    }

    #[test]
    fn reads_the_session_settings_of_the_env_file() {
        let config = config();
        assert_eq!(config.session_cookie, "ping_crm_session");
        assert_eq!(config.lifetime_minutes, 30);
        assert!(LegacyConfig::from_env_file("APP_KEY=base64:c2hvcnQ=\n", std::env::temp_dir()).is_none());
    }

    #[test]
    fn cookies_decrypt_only_under_their_own_name() {
        let config = config();
        let payload = config.encrypt_cookie("laravel_session", "abc");
        assert_eq!(
            config.decrypt_cookie("laravel_session", &payload).as_deref(),
            Some("abc")
        );
        assert_eq!(config.decrypt_cookie("XSRF-TOKEN", &payload), None);
        let set_cookie = config.set_cookie("XSRF-TOKEN", "token", 30, false);
        assert!(set_cookie.ends_with("; Max-Age=1800; path=/; samesite=lax"));
        let value = set_cookie.split_once('=').unwrap().1.split(';').next().unwrap();
        let header = format!("other=1; XSRF-TOKEN={value}");
        let payload = raw_cookie(&header, "XSRF-TOKEN").unwrap();
        assert_eq!(config.decrypt_cookie("XSRF-TOKEN", &payload).as_deref(), Some("token"));
    }

    #[test]
    fn flash_data_lives_for_one_more_request() {
        let mut session = LegacySession {
            id: "a".repeat(40),
            data: Vec::new(),
            from_cookie: false,
            destroy: Vec::new(),
        };
        session.put("_flash", Value::Array(Vec::new()));
        session.flash("status", Value::from("saved"));
        assert_eq!(session.flash_list("new"), ["status"]);
        session.put("url", Value::Array(vec![("intended".into(), Value::from("/reports"))]));
        assert_eq!(session.pull_intended().as_deref(), Some("/reports"));
        assert_eq!(session.pull_intended(), None);
    }
}
