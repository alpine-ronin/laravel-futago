use laravel::http::{Next, Request, Response, StatusCode, header, middleware};

/// Gives every redirect the shape of Laravel's `RedirectResponse`: an absolute `Location` built
/// like `UrlGenerator::to`, Symfony's HTML body and a `text/html` content type.
#[middleware]
pub async fn laravel_redirects(request: Request, next: Next) -> Response {
    let origin = request.origin();
    let referer = request.header(header::REFERER).map(str::to_owned);
    let mut response = next.run(request).await;

    let is_redirect = matches!(
        response.status(),
        StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT
    );
    let Some(location) = response
        .headers()
        .get(header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
    else {
        return response;
    };
    if !is_redirect || response.headers().contains_key(header::CONTENT_TYPE) {
        return response;
    }

    let target = laravel_url(&location, &origin, referer.as_deref());
    let Ok(target_header) = header::HeaderValue::from_str(&target) else {
        return response;
    };

    let mut redirect = Response::new(symfony_redirect_body(&target));
    *redirect.status_mut() = response.status();
    *redirect.extensions_mut() = std::mem::take(response.extensions_mut());
    let headers = redirect.headers_mut();
    *headers = std::mem::take(response.headers_mut());
    headers.insert(header::LOCATION, target_header);
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("text/html; charset=utf-8"),
    );
    redirect
}

/// `UrlGenerator::to`: a valid URL stays as it is, a path becomes `rtrim(root + path, '/')`.
/// `Redirect::back()` falls back to `{origin}/` where Laravel's `url()->previous()` gives
/// `url('/')`, which has no trailing slash; a `Referer` of exactly `{origin}/` is kept.
pub fn laravel_url(location: &str, origin: &str, referer: Option<&str>) -> String {
    let is_valid_url = location.starts_with('#')
        || location.starts_with("//")
        || location.starts_with("http://")
        || location.starts_with("https://")
        || location.starts_with("mailto:")
        || location.starts_with("tel:")
        || location.starts_with("sms:");
    if is_valid_url {
        let root_with_slash = format!("{origin}/");
        if location == root_with_slash && referer != Some(location) {
            return origin.to_owned();
        }
        return location.to_owned();
    }

    let (path, query) = location
        .find('?')
        .map_or((location, ""), |position| location.split_at(position));
    let joined = format!("{origin}/{}", path.trim_matches('/'));
    format!("{}{query}", joined.trim_matches('/'))
}

/// Symfony `RedirectResponse::setTargetUrl`'s body, with `htmlspecialchars(ENT_QUOTES)`.
pub fn symfony_redirect_body(url: &str) -> String {
    let url = url
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('\'', "&#039;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        "<!DOCTYPE html>
<html>
    <head>
        <meta charset=\"UTF-8\" />
        <meta http-equiv=\"refresh\" content=\"0;url='{url}'\" />

        <title>Redirecting to {url}</title>
    </head>
    <body>
        Redirecting to <a href=\"{url}\">{url}</a>.
    </body>
</html>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGIN: &str = "http://127.0.0.1:8000";

    #[test]
    fn a_path_becomes_an_absolute_url_without_trailing_slash() {
        assert_eq!(
            laravel_url("/organizations", ORIGIN, None),
            "http://127.0.0.1:8000/organizations"
        );
        assert_eq!(
            laravel_url("/contacts/?page=2", ORIGIN, None),
            "http://127.0.0.1:8000/contacts?page=2"
        );
        assert_eq!(laravel_url("/", ORIGIN, None), ORIGIN);
    }

    #[test]
    fn the_back_fallback_is_the_root_without_slash() {
        assert_eq!(laravel_url("http://127.0.0.1:8000/", ORIGIN, None), ORIGIN);
        assert_eq!(
            laravel_url("http://127.0.0.1:8000/", ORIGIN, Some("http://127.0.0.1:8000/")),
            "http://127.0.0.1:8000/"
        );
        assert_eq!(
            laravel_url("http://127.0.0.1:8000/contacts/", ORIGIN, None),
            "http://127.0.0.1:8000/contacts/"
        );
    }

    #[test]
    fn the_body_escapes_like_htmlspecialchars() {
        let body = symfony_redirect_body("http://x/?a=1&b='2'");
        assert!(body.contains("<title>Redirecting to http://x/?a=1&amp;b=&#039;2&#039;</title>"));
        assert!(body.ends_with("</html>"));
    }
}
