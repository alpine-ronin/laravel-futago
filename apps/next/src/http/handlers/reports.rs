use laravel::http::Request;
use laravel::inertia::{self, Page};

use crate::http::identity;

pub async fn index(request: Request) -> laravel::Result<Page> {
    identity::user_id(&request)?;

    Ok(inertia::render("Reports/Index", ()))
}
