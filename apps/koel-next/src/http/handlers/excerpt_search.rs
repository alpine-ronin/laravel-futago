use futago_laravel::form_request::wrapped_input;
use laravel::http::StatusCode;
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::php_json_response;
use crate::http::guards;

/// `ExcerptSearchController` behind `auth`. A guest gets Koel's `Handler` 401 before
/// `SearchRequest` validates `q`. For a valid `q`, `SearchService::excerptSearch` asks Scout's
/// `tntsearch` engine for each of songs, artists, albums, podcasts and radio stations; koel-next
/// has no TNTSearch index files, so every search throws, the service catches it, and
/// `ExcerptSearchResource` renders five empty collections.
pub async fn index(request: Request) -> laravel::Result<Response> {
    if guards::user_id(&request).await?.is_none() {
        return Ok(
            (StatusCode::UNAUTHORIZED, "{\"error\":\"Unauthenticated.\"}")
                .with_header("content-type", "application/json"),
        );
    }

    if wrapped_input(&request, "q").is_empty() {
        return Ok(validation_failed("The q field is required."));
    }

    Ok((
        StatusCode::OK,
        "{\"songs\":[],\"artists\":[],\"albums\":[],\"podcasts\":[],\"radio_stations\":[]}",
    )
        .with_header("content-type", "application/json"))
}

/// Laravel's `ValidationException` rendered as JSON for the `q` field.
fn validation_failed(message: &str) -> Response {
    let mut errors = Map::new();
    errors.insert("q".to_owned(), Value::from(vec![message]));
    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from(message));
    body.insert("errors".to_owned(), Value::Object(errors));

    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &Value::Object(body))
}
