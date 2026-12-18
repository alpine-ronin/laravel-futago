use laravel::prelude::*;

/// `FetchDemoCreditsController`, open to guests: `response()->json()` of the decoded
/// `resources/demo-credits.json`, and an empty `[]` when reading it fails. Koel ships no such
/// file, so PHP always answers `[]`.
pub async fn show() -> Response {
    "[]".with_header("content-type", "application/json")
}
