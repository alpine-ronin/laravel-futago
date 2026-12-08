use laravel::prelude::*;
use serde_json::{Map, Value};

use crate::models::Tag;

/// `TagsCollection`: the tag names wrapped under `tags`.
pub struct TagsResponse {
    pub tags: Vec<String>,
}

// `serde` is not a direct dependency, so the DTO maps itself to JSON instead of deriving `Serialize`.
impl IntoResponse for TagsResponse {
    fn into_response(self) -> Response {
        let mut body = Map::new();
        body.insert("tags".to_owned(), Value::from(self.tags));

        Json(body).into_response()
    }
}

/// Names in `Tag::all()` order, like the PHP code (no `ORDER BY`).
pub async fn list() -> laravel::Result<TagsResponse> {
    let tags = Tag::all().await?.into_iter().map(|tag| tag.name).collect();

    Ok(TagsResponse { tags })
}
