//! Laravel PHP's `Password::sendResetLink` for Breeze's `users` broker: the `users` lookup by
//! email, the throttle, the hashed token row in `password_reset_tokens` and the `ResetPassword`
//! notification, so PHP's `POST /reset-password` accepts the token the Rust app mailed; and
//! `Password::reset`, which accepts the token either app mailed.

use std::fmt::Write as _;

use laravel::db;
use laravel::mail::{self, Mailable, Message};
use laravel::time::ToSpan as _;
use laravel::view::{data, view};
use rand::RngCore as _;

/// `config('auth.passwords.users.expire')` in Breeze.
pub const EXPIRE_MINUTES: i64 = 60;

/// `config('auth.passwords.users.throttle')` in Breeze, in seconds.
pub const THROTTLE_SECONDS: i64 = 60;

/// The path of Breeze's `password.reset` route, before `/{token}`.
const RESET_PATH: &str = "/reset-password";

/// `PasswordBroker`'s answer to `sendResetLink`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// `Password::RESET_LINK_SENT`.
    Sent,
    /// `Password::INVALID_USER`: no user has this email.
    InvalidUser,
    /// `Password::RESET_THROTTLED`: a token was created less than [`THROTTLE_SECONDS`] ago.
    Throttled,
}

impl Status {
    /// `__($status)` with Laravel's English `passwords` lines.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::Sent => "We have emailed your password reset link.",
            Self::InvalidUser => "We can't find a user with that email address.",
            Self::Throttled => "Please wait before retrying.",
        }
    }
}

/// `PasswordBroker`'s answer to `reset`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetStatus {
    /// `Password::PASSWORD_RESET`.
    Reset,
    /// `Password::INVALID_USER`: no user has this email.
    InvalidUser,
    /// `Password::INVALID_TOKEN`: no row, an expired row or another token.
    InvalidToken,
}

impl ResetStatus {
    /// `__($status)` with Laravel's English `passwords` lines.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::Reset => "Your password has been reset.",
            Self::InvalidUser => "We can't find a user with that email address.",
            Self::InvalidToken => "This password reset token is invalid.",
        }
    }
}

/// The email: subject, lines, button and subcopy of PHP's `ResetPassword::buildMailMessage`.
#[derive(Debug, Clone)]
pub struct ResetPassword {
    /// The link, from [`reset_url`].
    pub url: String,
}

impl Mailable for ResetPassword {
    fn build(&self) -> laravel::Result<Message> {
        Ok(Message::new().subject("Reset Password Notification").view(view(
            "futago::mail.reset-password",
            data! { url => self.url, expire => EXPIRE_MINUTES },
        )))
    }
}

/// `Password::sendResetLink(['email' => $email])`: replaces the user's token row and sends
/// [`ResetPassword`] now, as PHP's notification is not queued, through the app's default mailer.
///
/// # Errors
///
/// A failed query, hash or mail.
pub async fn send_reset_link(email: &str) -> laravel::Result<Status> {
    let found: Option<String> = db::query!("SELECT email FROM users WHERE email = {email} LIMIT 1")
        .scalar::<String>()
        .await?;
    let Some(email) = found else {
        return Ok(Status::InvalidUser);
    };
    let since = laravel::now().checked_sub(THROTTLE_SECONDS.seconds())?.timestamp();
    let recent: Option<bool> =
        db::query!("SELECT COALESCE(created_at > {since}, false) FROM password_reset_tokens WHERE email = {email}")
            .scalar::<bool>()
            .await?;
    if recent == Some(true) {
        return Ok(Status::Throttled);
    }

    let token = new_token();
    let hashed = laravel::hash::make(&token).await?.as_str().to_owned();
    let created_at = laravel::now().timestamp();
    db::query!("DELETE FROM password_reset_tokens WHERE email = {email}")
        .delete()
        .await?;
    db::query!("INSERT INTO password_reset_tokens (email, token, created_at) VALUES ({email}, {hashed}, {created_at})")
        .insert()
        .await?;

    let url = reset_url(&token, &email);
    mail::to(&email).send(ResetPassword { url }).await?;
    Ok(Status::Sent)
}

/// `Password::reset` with Breeze's `NewPasswordController` callback: the user by email, the
/// token row younger than [`EXPIRE_MINUTES`] whose bcrypt hash matches `token`, then the new
/// bcrypt password, a new 60-character `remember_token` and, when the table has it, `updated_at`,
/// and the row deleted.
/// The `PasswordReset` event has no listener in Breeze, so nothing else runs.
///
/// # Errors
///
/// A failed query or hash.
pub async fn reset(email: &str, token: &str, password: &str) -> laravel::Result<ResetStatus> {
    let found: Option<String> = db::query!("SELECT email FROM users WHERE email = {email} LIMIT 1")
        .scalar::<String>()
        .await?;
    let Some(email) = found else {
        return Ok(ResetStatus::InvalidUser);
    };
    let since = laravel::now().checked_sub(EXPIRE_MINUTES.minutes())?.timestamp();
    let hashed: Option<String> =
        db::query!("SELECT token FROM password_reset_tokens WHERE email = {email} AND created_at > {since}")
            .scalar::<String>()
            .await?;
    let valid = match hashed {
        Some(hashed) => laravel::hash::check(token, hashed).await,
        None => false,
    };
    if !valid {
        return Ok(ResetStatus::InvalidToken);
    }

    let password = laravel::hash::make(password).await?.as_str().to_owned();
    let remember_token = laravel::str::random(60);
    db::query!("UPDATE users SET password = {password}, remember_token = {remember_token} WHERE email = {email}")
        .update()
        .await?;
    // Eloquent's `save()` touches `updated_at` only on a model with timestamps; Chirper's `User`
    // has `$timestamps = false` and no such column.
    let timestamps: Option<bool> = db::query!(
        "SELECT true FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = 'users' AND column_name = 'updated_at'"
    )
    .scalar::<bool>()
    .await?;
    if timestamps == Some(true) {
        let updated_at = laravel::now().timestamp();
        db::query!("UPDATE users SET updated_at = {updated_at} WHERE email = {email}")
            .update()
            .await?;
    }
    db::query!("DELETE FROM password_reset_tokens WHERE email = {email}")
        .delete()
        .await?;
    Ok(ResetStatus::Reset)
}

/// `ResetPassword::resetUrl`: `url(route('password.reset', [$token, 'email' => $email], false))`.
#[must_use]
pub fn reset_url(token: &str, email: &str) -> String {
    laravel::url::to(&format!("{RESET_PATH}/{token}?email={}", raw_url_encode(email)))
}

/// `DatabaseTokenRepository::createNewToken` makes 64 hex characters from an HMAC of 40 random
/// characters; 32 random bytes in hex have the same shape and are as unguessable.
fn new_token() -> String {
    let mut bytes = [0_u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// `http_build_query(..., PHP_QUERY_RFC3986)` for one value: `rawurlencode`.
fn raw_url_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::{ResetStatus, Status, new_token, raw_url_encode};

    #[test]
    fn encodes_the_email_as_rawurlencode_does() {
        assert_eq!(raw_url_encode("a+b c@example.com"), "a%2Bb%20c%40example.com");
        assert_eq!(raw_url_encode("x.y-z_w~"), "x.y-z_w~");
    }

    #[test]
    fn makes_a_64_character_hex_token() {
        let token = new_token();
        assert_eq!(token.len(), 64);
        assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(token, new_token());
    }

    #[test]
    fn answers_with_laravels_english_lines() {
        assert_eq!(
            Status::InvalidUser.message(),
            "We can't find a user with that email address."
        );
        assert_eq!(ResetStatus::Reset.message(), "Your password has been reset.");
        assert_eq!(
            ResetStatus::InvalidToken.message(),
            "This password reset token is invalid."
        );
    }
}
