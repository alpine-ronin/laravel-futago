use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::time::Duration;

use futago_laravel::cast::php_size;
use futago_laravel::form_request::regex_matches;
use futago_laravel::legacy_rate_limiter::{RateLimiter, sha1_hex};
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php;
use laravel::config::Section;
use laravel::hash::MAX_PASSWORD_BYTES;
use laravel::http::{NoContent, StatusCode, client};
use laravel::mail;
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::{php_json_response, php_truthy_str, unauthenticated};
use super::remote::KoelGlobals;
use super::reset_password::PasswordChanged;
use crate::http::guards;
use crate::models::user::{self as users, AuditContext, PasswordOwner};

/// `Cache::forever()`, which laravel-rust's cache lacks: ten years.
const FOREVER: Duration = Duration::from_secs(10 * 365 * 24 * 60 * 60);

/// `NotPwnedVerifier`'s API.
const PWNED_PASSWORDS_API: &str = "https://api.pwnedpasswords.com/range";

/// The fields of the query string, which `$request->input()` falls back to.
#[laravel::query]
struct QueryFields {
    current_password: Option<Value>,
    new_password: Option<Value>,
}

/// The validated fields. Only a user without a password may leave `current` out.
struct Passwords {
    current: Option<String>,
    new: String,
}

/// `ChangePasswordController` behind `auth`: an empty 204 whose `Authorization` header is the new
/// API token. `#[DisabledInDemo(204)]` runs before `ChangePasswordRequest` validates, and lets an
/// admin through.
pub async fn update(koel: Section<KoelGlobals>, request: Request) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };
    if koel.demo && users::role(user_id).await? != "admin" {
        return Ok(NoContent.into_response());
    }
    let (Some(user), Some(token)) = (
        users::find_password_owner(user_id).await?,
        bearer_token(&request),
    ) else {
        return Ok(unauthenticated());
    };
    let current_hash = user.password.as_deref().filter(|hash| php_truthy_str(hash));

    let passwords = match validated(&request, current_hash.is_some()).await? {
        Ok(passwords) => passwords,
        Err(errors) => return Ok(validation_failed(&errors)),
    };
    if user.sso_provider.as_deref() == Some("Reverse Proxy") {
        return Ok((
            StatusCode::FORBIDDEN,
            "{\n    \"message\": \"Password is managed by your SSO provider.\"\n}",
        )
            .with_header("content-type", "application/json"));
    }
    if let Some(hash) = current_hash
        && !laravel::hash::check(passwords.current.as_deref().unwrap_or_default(), hash).await
    {
        return Ok(validation_failed(&[(
            "current_password",
            "Invalid current password".to_owned(),
        )]));
    }

    let audit = AuditContext {
        user_id: Some(user_id),
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    change_password(&user, &passwords.new, &audit).await?;
    let new_token = renew_session(user_id, token).await?;

    Ok(NoContent.with_header("authorization", new_token))
}

/// `UserService::changePassword()`, with what `UserObserver::updated()` does of a changed password.
async fn change_password(
    user: &PasswordOwner,
    password: &str,
    audit: &AuditContext,
) -> laravel::Result<()> {
    // PHP's bcrypt ignores the bytes after the 72nd, where `make()` refuses them. When a character
    // straddles that limit the password is left whole, and refused, since no `str` gives the hash
    // PHP would store.
    let password = password.get(..MAX_PASSWORD_BYTES).unwrap_or(password);
    let hashed_password = laravel::hash::make(password).await?.into_string();
    users::save_password(user.id, &hashed_password, audit).await?;

    // `EmailChangeService::cancelPendingChange()`. As long as the PHP app is there, the pending
    // change is in its file cache.
    let key = &user.latest_email_change_cache_key;
    match legacy_session::config() {
        Some(config) => RateLimiter::new(config).clear(key)?,
        None => {
            laravel::cache::forget(key).await?;
        }
    }

    notify_password_changed(user).await;

    Ok(())
}

/// `SecurityNoticeService::notifyPasswordChanged()`: nothing without a real mailer, and a failure
/// is only reported. Sent now, as on Koel's `sync` queue.
async fn notify_password_changed(user: &PasswordOwner) {
    if ["", "log", "array"].contains(&laravel::config().mail.default.as_str()) {
        return;
    }

    let notice = PasswordChanged {
        name: user.name.clone(),
    };
    if let Err(error) = mail::to(&user.email).send(notice).await {
        laravel::report(error);
    }
}

/// `TokenManager::refreshApiToken()` then `destroyOtherSessions()`: a new API token, which takes
/// over the audio token of the one in use. The user keeps only these two.
async fn renew_session(user_id: i64, current_token: &str) -> laravel::Result<String> {
    let new_token = users::create_token(user_id, r#"["*"]"#).await?;

    let audio_token = pull_audio_token(current_token).await?;
    if let Some(audio_token) = &audio_token {
        remember_audio_token(&new_token, audio_token).await?;
    }

    let mut kept_tokens = vec![new_token.as_str()];
    kept_tokens.extend(audio_token.as_deref());
    users::destroy_tokens_except(user_id, &kept_tokens).await?;

    Ok(new_token)
}

/// `Cache::pull("app.composite-tokens.$apiToken")`. A session opened by the PHP app has its audio
/// token in that app's cache only, one opened by this app in both.
async fn pull_audio_token(api_token: &str) -> laravel::Result<Option<String>> {
    let key = format!("app.composite-tokens.{api_token}");
    let mut audio_token = laravel::cache::get::<String>(&key).await?;
    laravel::cache::forget(&key).await?;

    if let Some(config) = legacy_session::config() {
        if audio_token.is_none() {
            audio_token = legacy_cached_string(config, &key)?;
        }
        RateLimiter::new(config).clear(&key)?;
    }

    Ok(audio_token.filter(|token| php_truthy_str(token)))
}

/// `Cache::forever("app.composite-tokens.$apiToken", $audioToken)`, in this app's cache and in the
/// PHP app's, so that either can serve the session's next request.
async fn remember_audio_token(api_token: &str, audio_token: &str) -> laravel::Result<()> {
    let key = format!("app.composite-tokens.{api_token}");
    laravel::cache::put(&key, audio_token, FOREVER).await?;

    if let Some(config) = legacy_session::config()
        && let Err(error) = legacy_cache_forever(config, &key, audio_token)
    {
        laravel::report(error);
    }

    Ok(())
}

fn legacy_cache_path(config: &LegacyConfig, key: &str) -> PathBuf {
    let hash = sha1_hex(key);
    config
        .cache()
        .join(&hash[..2])
        .join(&hash[2..4])
        .join(&hash)
}

/// `Cache::get($key)` on the PHP app's `file` store, for a string: 10 digits of expiry, then the
/// serialized value.
fn legacy_cached_string(config: &LegacyConfig, key: &str) -> laravel::Result<Option<String>> {
    let contents = match fs::read(legacy_cache_path(config, key)) {
        Ok(contents) => contents,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };

    let Some((expiry, value)) = contents.split_at_checked(10) else {
        return Ok(None);
    };
    let is_fresh = std::str::from_utf8(expiry)
        .ok()
        .and_then(|expiry| expiry.parse::<i64>().ok())
        .is_some_and(|expiry| laravel::now().timestamp().as_second() < expiry);
    if !is_fresh {
        return Ok(None);
    }

    Ok(php::unserialize(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned)))
}

/// `Cache::forever()` on the PHP app's `file` store: the furthest 10-digit expiry, then the
/// serialized value.
fn legacy_cache_forever(config: &LegacyConfig, key: &str, value: &str) -> io::Result<()> {
    let path = legacy_cache_path(config, key);
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)?;
    }

    let mut contents = b"9999999999".to_vec();
    contents.extend(php::serialize(&php::Value::from(value)));

    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    file.lock()?;
    file.set_len(0)?;
    file.write_all(&contents)
}

/// PHP's `Request::bearerToken()`, read as `guards::user_id()` does. The framework's
/// `bearer_token()` refuses some headers the guard accepts.
fn bearer_token(request: &Request) -> Option<&str> {
    let header = request.header("authorization")?;
    let position = header.to_ascii_lowercase().rfind("bearer ")?;

    header[position + "bearer ".len()..].split(',').next()
}

/// `ChangePasswordRequest`: the validated fields, or every message of each field that failed. As
/// in PHP, `new_password` is trimmed and `current_password` is not.
async fn validated(
    request: &Request,
    has_password: bool,
) -> laravel::Result<Result<Passwords, Vec<(&'static str, String)>>> {
    let mut body: Map<String, Value> = request.parse()?;
    let query: QueryFields = request.query().await?;
    let current = body.remove("current_password").or(query.current_password);
    let new = body
        .remove("new_password")
        .or(query.new_password)
        .unwrap_or(Value::Null);

    let mut errors = Vec::new();
    if has_password && current.as_ref().is_none_or(is_blank) {
        errors.push((
            "current_password",
            "The current password field is required.".to_owned(),
        ));
    } else if current.as_ref().is_some_and(|current| !current.is_string()) {
        // `string` without `nullable` refuses a null that was sent.
        errors.push((
            "current_password",
            "The current password must be a string.".to_owned(),
        ));
    }
    let messages = new_password_errors(&new).await?;
    errors.extend(
        messages
            .into_iter()
            .map(|message| ("new_password", message)),
    );

    Ok(match new {
        Value::String(new) if errors.is_empty() => Ok(Passwords {
            current: current.and_then(|current| current.as_str().map(str::to_owned)),
            new,
        }),
        _ => Err(errors),
    })
}

/// What `required` refuses.
fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(string) => string
            .chars()
            .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\0' | '\x0B')),
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        Value::Bool(_) | Value::Number(_) => false,
    }
}

/// `required`, which stops the rules that follow, then `Password::defaults()` of
/// `AuthServiceProvider`: `min(6)`, and in production
/// `min(10)->letters()->numbers()->symbols()->uncompromised()`.
async fn new_password_errors(password: &Value) -> laravel::Result<Vec<String>> {
    if is_blank(password) {
        return Ok(vec!["The new password field is required.".to_owned()]);
    }

    let is_production = laravel::config().app.env.is_production();
    let min = if is_production { 10 } else { 6 };
    let mut errors = Vec::new();
    if !password.is_string() {
        errors.push("The new password must be a string.".to_owned());
    }
    if php_size(password) < min {
        errors.push(format!(
            "The new password must be at least {min} characters."
        ));
    }

    let Some(string) = password.as_str().filter(|_| is_production) else {
        return Ok(errors);
    };
    for (pattern, required) in [
        (r"\p{L}", "letter"),
        (r"\p{Z}|\p{S}|\p{P}", "symbol"),
        (r"\p{N}", "number"),
    ] {
        if !regex_matches(pattern, string).await? {
            errors.push(format!(
                "The new password field must contain at least one {required}."
            ));
        }
    }
    if errors.is_empty() && is_compromised(string).await {
        errors.push(
            "The given new password has appeared in a data leak. Please choose a different new \
             password."
                .to_owned(),
        );
    }

    Ok(errors)
}

/// `NotPwnedVerifier`: only the first five characters of the SHA-1 are sent, and a password passes
/// when the API doesn't answer.
async fn is_compromised(password: &str) -> bool {
    let hash = sha1_hex(password).to_uppercase();
    let (prefix, suffix) = hash.split_at(5);

    let response = client::get(format!("{PWNED_PASSWORDS_API}/{prefix}"))
        .header("Add-Padding", "true")
        .timeout(Duration::from_secs(30))
        .await;
    let response = match response {
        Ok(response) if response.successful() => response,
        Ok(_) => return false,
        Err(error) => {
            laravel::report(error);
            return false;
        }
    };

    response.text().lines().any(|line| {
        line.trim().split_once(':').is_some_and(|(leaked, count)| {
            leaked == suffix && count.parse::<u64>().is_ok_and(|count| count > 0)
        })
    })
}

/// Laravel's `ValidationException` rendered as JSON, its message counting the errors after the
/// first one.
fn validation_failed(errors: &[(&str, String)]) -> Response {
    let first = errors.first().map_or("", |(_, message)| message);
    let message = match errors.len() {
        0 | 1 => first.to_owned(),
        2 => format!("{first} (and 1 more error)"),
        count => format!("{first} (and {} more errors)", count - 1),
    };
    let mut fields: Map<String, Value> = Map::new();
    for (field, message) in errors {
        let messages = fields
            .entry(*field)
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(messages) = messages {
            messages.push(Value::from(message.as_str()));
        }
    }

    let body = Map::from_iter([
        ("message".to_owned(), Value::from(message)),
        ("errors".to_owned(), Value::Object(fields)),
    ]);
    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &Value::Object(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PWNED_PASSWORDS: &str = "api.pwnedpasswords.com/*";

    /// Without a database, which can't be refreshed in production.
    fn create_production() -> Application {
        crate::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_envs([("APP_ENV", "production")])
            .create()
    }

    #[laravel::test(app = create_production)]
    async fn production_requires_a_strong_password_that_never_leaked(_app: Application) {
        let http = client::fake().with(
            PWNED_PASSWORDS,
            client::response().body("0000000000000000000000000000000000A:3\r\n"),
        );
        assert_eq!(
            new_password_errors(&Value::from("été")).await.unwrap(),
            [
                "The new password must be at least 10 characters.",
                "The new password field must contain at least one symbol.",
                "The new password field must contain at least one number.",
            ]
        );
        http.assert_nothing_sent();

        let strong = Value::from("password-1");
        assert!(new_password_errors(&strong).await.unwrap().is_empty());
        drop(http);

        let hash = sha1_hex("password-1").to_uppercase();
        let _http = client::fake().with(
            PWNED_PASSWORDS,
            client::response().body(format!("{}:3\r\n", &hash[5..])),
        );
        assert_eq!(
            new_password_errors(&strong).await.unwrap(),
            [
                "The given new password has appeared in a data leak. Please choose a different \
                 new password."
            ]
        );
    }
}
