use std::time::{Duration, Instant};

use futago_laravel::form_request::wrapped_input;
use laravel::config::Section;
use laravel::db;
use laravel::http::StatusCode;
use laravel::mail::{self, Mailable, Message};
use laravel::prelude::*;
use laravel::validation::{Rule, Rules, ValidationError};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::profile::php_json_response;
use super::remote::{APP_NAME, KoelGlobals};
use crate::http::guards;
use crate::models::user;

/// `config('auth.passwords.users.expire')`.
const EXPIRE_MINUTES: u32 = 60;

/// `PasswordBroker`'s `Timebox`: the least time a request takes, so that a fast answer doesn't
/// tell that the address has no account.
const TIMEBOX: Duration = Duration::from_millis(200);

/// The user a reset link is for.
#[derive(db::FromRow)]
struct Recipient {
    name: String,
    email: String,
}

/// The `ResetPassword` notification as `AuthServiceProvider` builds it, with the community
/// edition's branding.
#[derive(Debug, Clone)]
pub struct ResetPassword {
    pub name: String,
    pub url: String,
}

impl Mailable for ResetPassword {
    fn build(&self) -> laravel::Result<Message> {
        let asked = format!(
            "Someone asked to reset the password of your {APP_NAME} account. If that was you, use \
             the button below to choose a new one. The link expires in {EXPIRE_MINUTES} minutes."
        );
        let ignore = "If you didn't ask for this, simply ignore this email.";
        let (name, url) = (escape(&self.name), escape(&self.url));

        Ok(Message::new()
            .subject(format!("Reset your {APP_NAME} password"))
            .html(format!(
                "<!DOCTYPE html>\n<html lang=\"en\">\n<head><meta charset=\"utf-8\"></head>\n<body>\n\
                 <p>Hey {name},</p>\n<p>{asked}</p>\n\
                 <p><a href=\"{url}\">Reset Password</a></p>\n<p>{ignore}</p>\n</body>\n</html>\n"
            ))
            .text(format!(
                "Hey {},\n\n{asked}\n\nReset Password: {}\n\n{ignore}\n",
                self.name, self.url
            )))
    }
}

/// `ForgotPasswordController`, a public route: a valid address always gets an empty 204, whether
/// it has an account or not. `#[DisabledInDemo]` runs before `ForgotPasswordRequest` validates,
/// and lets an admin through.
pub async fn store(koel: Section<KoelGlobals>, request: Request) -> laravel::Result<Response> {
    if koel.demo && !is_admin(&request).await? {
        return Ok(php_json_response(
            StatusCode::FORBIDDEN,
            &message_body("This action is disabled in demo mode."),
        ));
    }

    let email = match email(&request).await? {
        Ok(email) => email,
        Err(message) => return Ok(validation_failed(message)),
    };

    let started = Instant::now();
    let sent = send_reset_link(&email, koel.clean_urls).await;
    laravel::task::sleep(TIMEBOX.saturating_sub(started.elapsed())).await;
    sent?;

    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn is_admin(request: &Request) -> laravel::Result<bool> {
    match guards::user_id(request).await? {
        Some(user_id) => Ok(user::role(user_id).await? == "admin"),
        None => Ok(false),
    }
}

/// `PasswordBroker::sendResetLink()`: replaces the user's row in `password_resets` and mails the
/// token. Koel configures no `throttle`, so a new link can follow right after another.
/// `futago_laravel::reset_password` can't be used: it has Breeze's table, throttle, link and mail.
async fn send_reset_link(email: &str, clean_urls: bool) -> laravel::Result<()> {
    let Some(Recipient { name, email }) =
        db::query!("SELECT name, email FROM users WHERE email = {email} LIMIT 1")
            .select_one_as::<Recipient>()
            .await?
    else {
        return Ok(());
    };

    // The shape of PHP's token, an HMAC-SHA256 of 40 random characters in hex.
    let token = hex::encode(Sha256::digest(laravel::str::random(40).as_bytes()));
    let hashed = laravel::hash::make(&token).await?.into_string();
    let seconds = laravel::now().timestamp().as_second();

    db::query!("DELETE FROM password_resets WHERE email = {email}")
        .update()
        .await?;
    db::query!(
        "INSERT INTO password_resets (email, token, created_at) \
         VALUES ({email}, {hashed}, to_timestamp({seconds}) AT TIME ZONE 'UTC')"
    )
    .update()
    .await?;

    let url = reset_url(&email, &token, clean_urls);
    mail::to(&email).send(ResetPassword { name, url }).await?;

    Ok(())
}

/// `client_url('reset-password/' . base64_encode("$email|$token"))`, on `APP_URL` whatever the
/// request's host.
fn reset_url(email: &str, token: &str, clean_urls: bool) -> String {
    let payload = base64_encode(format!("{email}|{token}").as_bytes());
    let fragment = if clean_urls { "" } else { "#/" };
    let config = laravel::config();
    let app_url = config.app.url.trim_end_matches('/');

    format!("{app_url}/{fragment}reset-password/{payload}")
}

/// `ForgotPasswordRequest`: `email` is `required` then `email`; a failed `required` stops the
/// field's other rules.
async fn email(request: &Request) -> laravel::Result<Result<String, &'static str>> {
    let input = wrapped_input(request, "email");
    if input.is_empty() {
        return Ok(Err("The email field is required."));
    }

    match input.get("0") {
        Some(Value::String(email))
            if input.len() == 1 && !email_is_array(request) && valid_email(email).await? =>
        {
            Ok(Ok(email.clone()))
        }
        _ => Ok(Err("The email must be a valid email address.")),
    }
}

/// Whether `email` is an array, which `Arr::wrap()` makes look like a lone string: a JSON body's
/// array, or an `email[…]` key in the query string or a form body.
fn email_is_array(request: &Request) -> bool {
    let body = request
        .content()
        .map(|bytes| bytes.as_ref())
        .unwrap_or_default();
    if let Ok(Value::Object(fields)) = serde_json::from_slice::<Value>(body)
        && let Some(email) = fields.get("email")
    {
        return !email.is_string();
    }

    let query = request.uri().query().unwrap_or_default();
    [String::from_utf8_lossy(body).as_ref(), query]
        .into_iter()
        .flat_map(|input| input.split('&'))
        .any(|pair| {
            pair.replace("%5B", "[")
                .replace("%5b", "[")
                .starts_with("email[")
        })
}

async fn valid_email(email: &str) -> laravel::Result<bool> {
    let input = Map::from_iter([("email".to_owned(), Value::from(email))]);

    match Rules::new()
        .field("email", [Rule::email()])
        .validate(&input)
        .await
    {
        Ok(()) => Ok(true),
        Err(ValidationError::Invalid(_)) => Ok(false),
        Err(ValidationError::Failed(error)) => Err(error),
    }
}

/// Laravel's `ValidationException` rendered as JSON for the `email` field.
fn validation_failed(message: &str) -> Response {
    let mut errors = Map::new();
    errors.insert("email".to_owned(), Value::from(vec![message]));
    let mut body = message_body(message);
    body["errors"] = Value::Object(errors);

    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &body)
}

fn message_body(message: &str) -> Value {
    Value::Object(Map::from_iter([(
        "message".to_owned(),
        Value::from(message),
    )]))
}

/// PHP's `base64_encode()`.
fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let group = chunk
            .iter()
            .chain(std::iter::repeat(&0))
            .take(3)
            .fold(0_usize, |group, byte| group << 8 | usize::from(*byte));
        for position in 0..4 {
            if position <= chunk.len() {
                encoded.push(char::from(ALPHABET[group >> (18 - 6 * position) & 63]));
            } else {
                encoded.push('=');
            }
        }
    }
    encoded
}

/// Blade's `{{ }}`: `htmlspecialchars()` with `ENT_QUOTES`.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#039;")
}

#[cfg(test)]
mod tests {
    use super::base64_encode;

    #[test]
    fn encodes_and_pads_like_php_base64_encode() {
        assert_eq!(base64_encode(b"abc"), "YWJj");
        assert_eq!(base64_encode(b"ab"), "YWI=");
        assert_eq!(base64_encode(b"a"), "YQ==");
        assert_eq!(base64_encode(&[0xfb, 0xff]), "+/8=");
    }
}
