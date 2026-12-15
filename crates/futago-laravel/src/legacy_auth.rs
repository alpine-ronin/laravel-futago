//! The `web` guard's keys in the PHP app's session and cookies (`Illuminate\Auth\SessionGuard`).

use std::future::Future;

use laravel::http::Request;

use crate::identity;
use crate::legacy_session::{LegacyConfig, LegacySession};
use crate::php::Value;

/// `login_web_` followed by `sha1('Illuminate\Auth\SessionGuard')`.
pub const LOGIN_KEY: &str = "login_web_59ba36addc2b2f9401580f014c7f58ea4e30989d";
/// `remember_web_` followed by the same hash.
pub const RECALLER_COOKIE: &str = "remember_web_59ba36addc2b2f9401580f014c7f58ea4e30989d";
/// `SessionGuard::$rememberDuration`, in minutes (400 days).
pub const REMEMBER_MINUTES: u64 = 576_000;

/// The user id the session is signed in as.
#[must_use]
pub fn user_id(session: &LegacySession) -> Option<i64> {
    match session.get(LOGIN_KEY)? {
        Value::Int(id) => Some(*id),
        other => other.as_str()?.parse().ok(),
    }
}

/// `SessionGuard::updateSession`: stores the user and moves the session to a new id.
pub fn log_in(session: &mut LegacySession, user_id: i64) {
    session.put(LOGIN_KEY, Value::Int(user_id));
    session.migrate(true);
}

/// `SessionGuard::clearUserDataFromStorage` for the session.
pub fn forget_user(session: &mut LegacySession) {
    session.remove(LOGIN_KEY);
}

/// `SessionGuard::user()`: the proxy's signed identity, else the session's user, else a valid
/// `remember_web_*` cookie, which signs the user into the session as PHP does. `find` loads the
/// app's user model by id, as `|id| User::find(id)`; `remember_token` reads its column.
/// `SessionGuard::check()` is `current_user(..).await?.is_some()`.
pub async fn current_user<U, F, Fut>(
    config: &LegacyConfig,
    session: &mut LegacySession,
    request: &Request,
    find: F,
    remember_token: fn(&U) -> Option<&str>,
) -> laravel::Result<Option<U>>
where
    F: Fn(i64) -> Fut,
    Fut: Future<Output = laravel::Result<Option<U>>>,
{
    if let Ok(id) = identity::user_id(request) {
        return find(id).await;
    }
    if let Some(id) = user_id(session)
        && let Some(user) = find(id).await?
    {
        return Ok(Some(user));
    }
    let Some(recaller) = recaller(config, request) else {
        return Ok(None);
    };
    let remembered = find(recaller.id)
        .await?
        .filter(|user| recaller.matches(remember_token(user)));
    if remembered.is_some() {
        log_in(session, recaller.id);
    }
    Ok(remembered)
}

/// The `remember_web_*` cookie's `id|token|password hash`, when the request has a valid one.
#[must_use]
pub fn recaller(config: &LegacyConfig, request: &Request) -> Option<Recaller> {
    let value = config.request_cookie(request, RECALLER_COOKIE)?;
    let mut parts = value.splitn(3, '|');
    let (Some(id), Some(token), Some(hash)) = (parts.next(), parts.next(), parts.next()) else {
        return None;
    };
    Some(Recaller {
        id: id.parse().ok()?,
        token: token.to_owned(),
        password_hash: hash.to_owned(),
    })
}

/// The `Set-Cookie` value of `SessionGuard::queueRecallerCookie`.
#[must_use]
pub fn recaller_cookie(config: &LegacyConfig, user_id: i64, token: &str, password_hash: &str) -> String {
    config.set_cookie(
        RECALLER_COOKIE,
        &format!("{user_id}|{token}|{password_hash}"),
        REMEMBER_MINUTES,
        true,
    )
}

/// A parsed `remember_web_*` cookie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recaller {
    /// The user id.
    pub id: i64,
    /// The `remember_token` it was issued with.
    pub token: String,
    /// The password hash it was issued with.
    pub password_hash: String,
}

impl Recaller {
    /// `EloquentUserProvider::retrieveByToken`: the cookie's token is the user's stored one. The
    /// password hash is only checked by `AuthenticateSession`.
    #[must_use]
    pub fn matches(&self, remember_token: Option<&str>) -> bool {
        remember_token.is_some_and(|token| !token.is_empty() && token == self.token)
    }
}
