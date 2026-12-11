use futago_laravel::identity;
use futago_laravel::inertia_url::page_url;
use futago_laravel::legacy_session::{self, LegacySession};
use futago_laravel::php::{Key, Value};
use laravel::http::{Next, Redirect, Request, Response, StatusCode, middleware};
use laravel::prelude::*;

/// Laravel's `auth` middleware on the PHP session: a guest gets `401` JSON when the request
/// expects JSON, otherwise `redirect()->guest(route('login'))`, which stores `url.intended` in
/// the PHP session for the Rust or PHP login to send the user back.
#[middleware]
pub async fn authenticate(request: Request, next: Next) -> laravel::Result<Response> {
    if identity::user_id(&request).is_ok() {
        return Ok(next.run(request).await);
    }
    if request.expects_json() {
        let body = Json(serde_json::json!({ "message": "Unauthenticated." }));
        return Ok((StatusCode::UNAUTHORIZED, body).into_response());
    }
    let mut response = Redirect::to("/login").into_response();
    let Some(config) = legacy_session::config() else {
        return Ok(response);
    };
    let mut session = LegacySession::start(config, &request).await;
    // `Redirector::guest`: the requested URL for a GET, else the previous one.
    let intended = if *request.method() == laravel::http::Method::GET {
        let path_and_query = request.uri().path_and_query().map_or("/", |path| path.as_str());
        Some(format!("{}{}", request.origin(), page_url(path_and_query)))
    } else {
        session.previous_url().map(str::to_owned)
    };
    if let Some(intended) = intended {
        let mut url = session
            .get("url")
            .and_then(Value::as_array)
            .map(<[_]>::to_vec)
            .unwrap_or_default();
        match url.iter_mut().find(|(key, _)| *key == Key::from("intended")) {
            Some(slot) => slot.1 = Value::from(intended),
            None => url.push((Key::from("intended"), Value::from(intended))),
        }
        session.put("url", Value::Array(url));
    }
    let cookies = session.save(config).await?;
    legacy_session::attach_cookies(&mut response, &cookies);
    Ok(response)
}
