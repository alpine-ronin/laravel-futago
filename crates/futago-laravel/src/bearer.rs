//! A PHP guard that reads a token from the `Authorization` header, then from the query string,
//! as Laravel's `TokenGuard` and most hand-written API guards do. The app implements
//! [`BearerGuard`] for its own token format and forwards `RequestGuard::user()` to
//! [`BearerGuard::user_for_request`].

use std::future::Future;

use laravel::prelude::*;

pub trait BearerGuard: Send + Sync + 'static {
    /// The users the token authenticates.
    type User: Send;

    /// The `Authorization` scheme before the token: `Bearer` by default, `Token` in RealWorld.
    const SCHEME: &'static str = "Bearer";

    /// The query parameter read when the header has no token, or `None` for the header only.
    const QUERY_KEY: Option<&'static str> = None;

    /// The token's user, or `None` when the token doesn't authenticate anyone.
    ///
    /// # Errors
    ///
    /// Fails when the user can't be looked up or the app's key is missing.
    fn user_for_token(&self, token: &str) -> impl Future<Output = laravel::Result<Option<Self::User>>> + Send;

    /// `RequestGuard::user()`: the user of the request's token, `None` without one.
    ///
    /// # Errors
    ///
    /// As [`BearerGuard::user_for_token`].
    fn user_for_request(&self, request: &Request) -> impl Future<Output = laravel::Result<Option<Self::User>>> + Send {
        let token = token_for_request(request, Self::SCHEME, Self::QUERY_KEY);
        async move {
            match token {
                Some(token) => self.user_for_token(&token).await,
                None => Ok(None),
            }
        }
    }
}

/// `getTokenForRequest()`: the header's token after `"{scheme} "`, then the last `query_key`
/// value after PHP's `TrimStrings` and `ConvertEmptyStringsToNull`. PHP guards may fall back to
/// a body field last; a request guard can't read the body.
pub fn token_for_request(request: &Request, scheme: &str, query_key: Option<&str>) -> Option<String> {
    let header = request
        .header("authorization")
        .and_then(|value| value.strip_prefix(scheme)?.strip_prefix(' '))
        .filter(|token| !php_empty(token));
    if let Some(token) = header {
        return Some(token.to_owned());
    }

    query_token(request.uri().query()?, query_key?)
}

fn query_token(query: &str, key: &str) -> Option<String> {
    let value = form_urlencoded::parse(query.as_bytes())
        .filter(|(name, _)| name == key)
        .last()?
        .1;
    let trimmed = value.trim_matches(|c: char| c.is_whitespace() || c == '\u{FEFF}');

    (!php_empty(trimmed)).then(|| trimmed.to_owned())
}

/// PHP's `empty()` on a string.
fn php_empty(value: &str) -> bool {
    value.is_empty() || value == "0"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_token_is_trimmed_and_empty_is_absent() {
        assert_eq!(query_token("token=%20abc%20", "token").as_deref(), Some("abc"));
        assert_eq!(query_token("token=a&token=b", "token").as_deref(), Some("b"));
        assert_eq!(query_token("token=0", "token"), None);
        assert_eq!(query_token("token=%20", "token"), None);
        assert_eq!(query_token("other=abc", "token"), None);
    }
}
