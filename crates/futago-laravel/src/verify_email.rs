//! Laravel PHP's `VerifyEmail` notification, which the `Registered` event sends to a user who
//! must verify their address: a link to Breeze's `verification.verify` route, signed as
//! `URL::temporarySignedRoute` signs it, so the PHP app accepts it.

use std::fmt::Display;

use laravel::mail::{self, Mailable, Message};
use laravel::view::{data, view};
use sha1::{Digest as _, Sha1};

use crate::legacy_session::LegacyConfig;

/// `config('auth.verification.expire')`, PHP's default.
pub const EXPIRE_MINUTES: i64 = 60;

/// The path of Breeze's `verification.verify` route, before `/{id}/{hash}`.
const VERIFY_PATH: &str = "/verify-email";

/// The email: subject, lines, button and subcopy of PHP's `VerifyEmail::buildMailMessage`.
#[derive(Debug, Clone)]
pub struct VerifyEmail {
    /// The signed link, from [`verification_url`].
    pub url: String,
}

impl Mailable for VerifyEmail {
    fn build(&self) -> laravel::Result<Message> {
        Ok(Message::new()
            .subject("Verify Email Address")
            .view(view("futago::mail.verify-email", data! { url => self.url })))
    }
}

/// `SendEmailVerificationNotification`: sends [`VerifyEmail`] now, as PHP's notification is not
/// queued, through the app's default mailer.
pub async fn send(config: &LegacyConfig, id: impl Display, email: &str) -> laravel::Result<()> {
    let url = verification_url(config, id, email);
    mail::to(email).send(VerifyEmail { url }).await?;
    Ok(())
}

/// `VerifyEmail::verificationUrl`: `/verify-email/{id}/{sha1(email)}` from the request's root,
/// expiring in [`EXPIRE_MINUTES`].
#[must_use]
pub fn verification_url(config: &LegacyConfig, id: impl Display, email: &str) -> String {
    let path = format!("{VERIFY_PATH}/{id}/{}", hex::encode(Sha1::digest(email.as_bytes())));
    let expires = laravel::now().timestamp().as_second() + EXPIRE_MINUTES * 60;
    signed(config, &laravel::url::to(&path), expires)
}

/// `UrlGenerator::signedRoute` for a URL whose only query parameter is `expires`: the HMAC of the
/// URL with `?expires=`, then `&signature=`.
fn signed(config: &LegacyConfig, url: &str, expires: i64) -> String {
    let unsigned = format!("{url}?expires={expires}");
    let signature = config.url_signature(&unsigned);
    format!("{unsigned}&signature={signature}")
}

#[cfg(test)]
mod tests {
    use super::signed;
    use crate::legacy_session::LegacyConfig;

    #[test]
    fn signs_as_laravel_php_does() {
        let env = "APP_KEY=base64:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=\n";
        let config = LegacyConfig::from_env_file(env, std::env::temp_dir()).unwrap();
        // `hash_hmac('sha256', $url, $key)` printed by PHP 8.5 for this URL and key.
        let url = "http://localhost:8002/verify-email/7/3ca93ad87e0bb737e653b66ad67731e86bbc050f";
        assert_eq!(
            signed(&config, url, 1_797_242_837),
            format!(
                "{url}?expires=1797242837&signature=15000a9f34e5027ddd534f13f46d9816181cb4f5a35a5521a7a0d184efa5b8e0"
            )
        );
    }
}
