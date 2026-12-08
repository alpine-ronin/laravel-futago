use laravel::http::{Request, StatusCode, header};
use laravel::prelude::*;

/// Sanctum's `CsrfCookieController::show` for `GET /sanctum/csrf-cookie`: an empty `204`; the web group
/// sets `XSRF-TOKEN`.
pub async fn csrf_cookie(request: Request) -> Response {
    let response = Response::new(()).with_status(StatusCode::NO_CONTENT);
    if expects_json(&request) {
        return response.with_header(header::CONTENT_TYPE, "application/json");
    }
    response
}

/// Laravel's `Request::expectsJson()`.
fn expects_json(request: &Request) -> bool {
    let accepts_any = request
        .acceptable_types()
        .first()
        .is_none_or(|preferred| preferred == "*/*" || preferred == "*");
    (request.ajax() && request.header("x-pjax").is_none() && accepts_any) || request.wants_json()
}
