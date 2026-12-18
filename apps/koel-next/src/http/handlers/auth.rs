use std::fmt::Write as _;

use laravel::config::Section;
use laravel::prelude::*;

/// `config('services.google')`: Socialite's Google driver credentials.
#[derive(Clone, Section)]
pub struct GoogleSso {
    #[env("SSO_GOOGLE_CLIENT_ID", default = "")]
    pub client_id: String,
}

/// `Socialite::driver('google')->redirect()`: stores a 40-character `state` in the session and
/// redirects to Google's OAuth URL, built with `http_build_query(..., PHP_QUERY_RFC1738)`.
pub async fn create(session: Session, google: Section<GoogleSso>, request: Request) -> Redirect {
    let redirect_uri = format!("{}/auth/google/callback", request.origin());

    socialite_redirect(
        &session,
        "https://accounts.google.com/o/oauth2/auth",
        &google.client_id,
        &redirect_uri,
        "openid profile email",
    )
}

/// Socialite's `AbstractProvider::redirect()`: a 40-character `state` in the session and the
/// provider's code fields appended to `base` with `http_build_query(..., PHP_QUERY_RFC1738)`.
pub(super) fn socialite_redirect(
    session: &Session,
    base: &str,
    client_id: &str,
    redirect_uri: &str,
    scope: &str,
) -> Redirect {
    let state = laravel::str::random(40);
    session.put("state", &state);

    let fields = [
        ("client_id", client_id),
        ("redirect_uri", redirect_uri),
        ("scope", scope),
        ("response_type", "code"),
        ("state", state.as_str()),
    ];
    let query = fields
        .iter()
        .map(|(key, value)| format!("{key}={}", url_encode(value)))
        .collect::<Vec<_>>()
        .join("&");

    Redirect::to(format!("{base}?{query}"))
}

/// PHP's `urlencode()`: `A-Z a-z 0-9 - _ .` stay, a space becomes `+`, the rest is `%XX`.
fn url_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.') {
            encoded.push(char::from(byte));
        } else if byte == b' ' {
            encoded.push('+');
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}
