//! Laravel's `RateLimiter` on the PHP app's `file` cache store (`CACHE_STORE=file`), so attempts
//! counted by either app lock out the same key.
//!
//! A cache file is the 10-digit expiry timestamp followed by the `serialize()`d value, at
//! `<cache>/<sha1[0..2]>/<sha1[2..4]>/<sha1>` of the key.

use std::fs::{self, OpenOptions};
use std::io::{self, Read as _, Seek as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use laravel::http::Response;
use laravel::prelude::*;
use sha1::{Digest as _, Sha1};

use crate::legacy_session::{LegacyConfig, write_locked};
use crate::php::{self, Value};

/// Rate limiting on the PHP app's cache directory.
#[derive(Debug, Clone)]
pub struct RateLimiter {
    directory: PathBuf,
}

impl RateLimiter {
    /// The limiter on the PHP app's cache store.
    #[must_use]
    pub fn new(config: &LegacyConfig) -> Self {
        Self::in_directory(config.cache())
    }

    /// The limiter on a given cache directory.
    #[must_use]
    pub fn in_directory(directory: PathBuf) -> Self {
        Self { directory }
    }

    /// `RateLimiter::tooManyAttempts`.
    pub fn too_many_attempts(&self, key: &str, max_attempts: i64) -> io::Result<bool> {
        let key = clean_key(key);
        if self.attempts_of(&key)? >= max_attempts {
            if self.get(&format!("{key}:timer"))?.is_some() {
                return Ok(true);
            }
            self.forget(&key)?;
        }
        Ok(false)
    }

    /// `RateLimiter::hit`: counts an attempt for `decay_seconds`, returning the count.
    pub fn hit(&self, key: &str, decay_seconds: u64) -> io::Result<i64> {
        let key = clean_key(key);
        self.add(
            &format!("{key}:timer"),
            &Value::Int(now() + to_i64(decay_seconds)),
            decay_seconds,
        )?;
        let added = self.add(&key, &Value::Int(0), decay_seconds)?;
        let (current, remaining) = match self.payload(&key)? {
            Some((value, remaining)) => (as_int(&value), remaining),
            None => (0, 0),
        };
        let hits = current + 1;
        self.put(&key, &Value::Int(hits), remaining)?;
        if !added && hits == 1 {
            self.put(&key, &Value::Int(1), decay_seconds)?;
        }
        Ok(hits)
    }

    /// `RateLimiter::availableIn`: seconds until the key is free again.
    pub fn available_in(&self, key: &str) -> io::Result<u64> {
        let key = clean_key(key);
        let available_at = self.get(&format!("{key}:timer"))?.as_ref().map_or(0, as_int);
        Ok(u64::try_from(available_at - now()).unwrap_or(0))
    }

    /// `RateLimiter::clear`.
    pub fn clear(&self, key: &str) -> io::Result<()> {
        let key = clean_key(key);
        self.forget(&key)?;
        self.forget(&format!("{key}:timer"))
    }

    fn attempts_of(&self, key: &str) -> io::Result<i64> {
        Ok(self.get(key)?.as_ref().map_or(0, as_int))
    }

    fn path(&self, key: &str) -> PathBuf {
        let hash = hex::encode(Sha1::digest(key.as_bytes()));
        self.directory.join(&hash[0..2]).join(&hash[2..4]).join(hash)
    }

    fn get(&self, key: &str) -> io::Result<Option<Value>> {
        Ok(self.payload(key)?.map(|(value, _)| value))
    }

    /// `FileStore::getPayload`: the value and its remaining seconds, deleting an expired file.
    fn payload(&self, key: &str) -> io::Result<Option<(Value, u64)>> {
        let path = self.path(key);
        let contents = match fs::read(&path) {
            Ok(contents) => contents,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let Some(expire) = expiry(&contents) else {
            return Ok(None);
        };
        if now() >= expire {
            self.forget(key)?;
            return Ok(None);
        }
        match php::unserialize(&contents[10..]) {
            Ok(value) => Ok(Some((value, u64::try_from(expire - now()).unwrap_or(0)))),
            Err(_) => {
                self.forget(key)?;
                Ok(None)
            }
        }
    }

    /// `FileStore::add`: writes only when the key is missing or expired, under an exclusive lock.
    fn add(&self, key: &str, value: &Value, seconds: u64) -> io::Result<bool> {
        let path = self.path(key);
        ensure_parent(&path)?;
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        file.lock()?;
        let mut head = [0_u8; 10];
        let read = file.read(&mut head)?;
        if expiry(&head[..read]).is_some_and(|expire| now() < expire) {
            return Ok(false);
        }
        file.set_len(0)?;
        file.rewind()?;
        file.write_all(&entry(value, seconds))?;
        Ok(true)
    }

    /// `FileStore::put`.
    fn put(&self, key: &str, value: &Value, seconds: u64) -> io::Result<()> {
        let path = self.path(key);
        ensure_parent(&path)?;
        write_locked(&path, &entry(value, seconds))
    }

    fn forget(&self, key: &str) -> io::Result<()> {
        match fs::remove_file(self.path(key)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

/// PHP's `sha1($text)`, the key `ThrottleRequests` gives a signed-in user (`sha1($user->id)`).
#[must_use]
pub fn sha1_hex(text: &str) -> String {
    hex::encode(Sha1::digest(text.as_bytes()))
}

/// `ThrottleRequestsException`, with its headers.
pub fn too_many_attempts(max_attempts: i64, retry_after: u64) -> Response {
    let mut response = laravel::abort_with(429, "Too Many Attempts.").into_response();
    add_limit_headers(&mut response, max_attempts, 0);
    let headers = response.headers_mut();
    headers.insert("retry-after", retry_after.into());
    let reset = laravel::now()
        .timestamp()
        .as_second()
        .saturating_add_unsigned(retry_after);
    headers.insert("x-ratelimit-reset", reset.into());
    response
}

/// The `X-RateLimit-*` headers `ThrottleRequests` adds to a response it lets through.
pub fn add_limit_headers(response: &mut Response, max_attempts: i64, remaining: i64) {
    let headers = response.headers_mut();
    headers.insert("x-ratelimit-limit", max_attempts.into());
    headers.insert("x-ratelimit-remaining", remaining.into());
}

/// `RateLimiter::cleanRateLimiterKey` for ASCII keys: `htmlentities` escapes `&<>"'` and the
/// entity folding leaves them escaped. PHP also folds accented letters (`é` to `e`); those stay
/// as they are here, so a non-ASCII key counts separately from PHP's.
fn clean_key(key: &str) -> String {
    let mut clean = String::with_capacity(key.len());
    for character in key.chars() {
        match character {
            '&' => clean.push_str("&amp;"),
            '<' => clean.push_str("&lt;"),
            '>' => clean.push_str("&gt;"),
            '"' => clean.push_str("&quot;"),
            '\'' => clean.push_str("&#039;"),
            other => clean.push(other),
        }
    }
    clean
}

/// The expiry timestamp at the start of a cache file, `None` when it is not 10 digits.
fn expiry(contents: &[u8]) -> Option<i64> {
    std::str::from_utf8(contents.get(..10)?).ok()?.parse().ok()
}

/// `FileStore::expiration` followed by the serialized value.
fn entry(value: &Value, seconds: u64) -> Vec<u8> {
    let expire = if seconds == 0 {
        9_999_999_999
    } else {
        (now() + to_i64(seconds)).min(9_999_999_999)
    };
    let mut contents = format!("{expire:010}").into_bytes();
    contents.extend(php::serialize(value));
    contents
}

fn ensure_parent(path: &Path) -> io::Result<()> {
    path.parent().map_or(Ok(()), fs::create_dir_all)
}

fn as_int(value: &Value) -> i64 {
    match value {
        Value::Int(number) => *number,
        Value::Str(_) => value.as_str().and_then(|text| text.parse().ok()).unwrap_or(0),
        _ => 0,
    }
}

fn to_i64(seconds: u64) -> i64 {
    i64::try_from(seconds).unwrap_or(i64::MAX)
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| to_i64(elapsed.as_secs()))
}

#[cfg(test)]
mod tests {
    use super::{RateLimiter, sha1_hex};

    #[test]
    fn hashes_like_php_sha1() {
        // php -r 'echo sha1("1");'
        assert_eq!(sha1_hex("1"), "356a192b7913b04c54574d18c28d46e6395428ab");
    }

    #[test]
    fn locks_out_after_the_maximum_and_clears() {
        let directory = std::env::temp_dir().join(format!("futago-rate-{}", std::process::id()));
        let limiter = RateLimiter::in_directory(directory.clone());
        let key = "johndoe@example.com|127.0.0.1";
        for attempt in 1..=5 {
            assert!(!limiter.too_many_attempts(key, 5).unwrap());
            assert_eq!(limiter.hit(key, 60).unwrap(), attempt);
        }
        assert!(limiter.too_many_attempts(key, 5).unwrap());
        assert!((59..=60).contains(&limiter.available_in(key).unwrap()));
        limiter.clear(key).unwrap();
        assert!(!limiter.too_many_attempts(key, 5).unwrap());
        std::fs::remove_dir_all(directory).unwrap();
    }
}
