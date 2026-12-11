//! Verifies the identity the Futago proxy resolved from the Laravel PHP session: the signed
//! `X-Futago-Identity` header an app with `[app] identity = true` reads to know who is signed in.

use std::time::{SystemTime, UNIX_EPOCH};

use hmac::{Hmac, KeyInit, Mac};
use laravel::config::Section;
use laravel::http::Request;
use sha2::Sha256;

/// Secret shared with the Futago proxy to verify the signed `X-Futago-Identity` header.
#[derive(Debug, Clone, Section)]
pub struct FutagoIdentity {
    #[env("FUTAGO_IDENTITY_SECRET")]
    pub secret: Option<String>,
    /// Oldest accepted signature, in seconds.
    #[env("FUTAGO_IDENTITY_MAX_AGE", default = 60)]
    pub max_age: u64,
}

const HEADER: &str = "X-Futago-Identity";
/// Clock skew tolerated between the proxy and this app, in seconds.
const CLOCK_SKEW: u64 = 5;

/// User id from a valid signed identity header, or a 401 when it is missing, unsigned, forged or expired.
pub fn user_id(request: &Request) -> laravel::Result<i64> {
    let config = laravel::config();
    let config = config.section::<FutagoIdentity>();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let Some(user_id) = config
        .secret
        .as_deref()
        .and_then(|secret| verify(request.header(HEADER)?, secret, now, config.max_age))
    else {
        laravel::abort!(401);
    };
    Ok(user_id)
}

/// Checks `v1.<user id>.<unix seconds>.<hex HMAC-SHA256 of the first three parts>`.
pub fn verify(header: &str, secret: &str, now: u64, max_age: u64) -> Option<i64> {
    if secret.is_empty() {
        return None;
    }
    let (payload, signature) = header.rsplit_once('.')?;
    let mut parts = payload.split('.');
    let (Some("v1"), Some(user_id), Some(issued_at), None) = (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).ok()?;
    mac.update(payload.as_bytes());
    mac.verify_slice(&hex::decode(signature).ok()?).ok()?;
    let issued_at: u64 = issued_at.parse().ok()?;
    if issued_at > now.saturating_add(CLOCK_SKEW) || now.saturating_sub(issued_at) > max_age {
        return None;
    }
    user_id.parse().ok().filter(|id| *id > 0)
}

#[cfg(test)]
mod tests {
    use super::verify;

    // printf 'v1.1.1700000000' | openssl dgst -sha256 -hmac secret
    const SIGNED: &str = "v1.1.1700000000.23c666bffe3fc56aa87e33775011c98f64a7c8d838292c02ad9d3c8c39852bd9";

    #[test]
    fn accepts_a_fresh_signature_from_the_proxy() {
        assert_eq!(verify(SIGNED, "secret", 1_700_000_010, 60), Some(1));
    }

    #[test]
    fn rejects_unsigned_forged_expired_or_future_headers() {
        assert_eq!(verify("1", "secret", 1_700_000_000, 60), None);
        assert_eq!(verify(SIGNED, "other", 1_700_000_000, 60), None);
        assert_eq!(
            verify(&SIGNED.replacen("v1.1.", "v1.2.", 1), "secret", 1_700_000_000, 60),
            None
        );
        assert_eq!(verify(SIGNED, "secret", 1_700_000_061, 60), None);
        assert_eq!(verify(SIGNED, "secret", 1_699_999_990, 60), None);
        assert_eq!(verify(SIGNED, "", 1_700_000_000, 60), None);
    }
}
