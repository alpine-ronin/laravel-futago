use futago_laravel::identity;
use laravel::http::Request;
use laravel::inertia::{self, Page};

pub async fn index(request: Request) -> laravel::Result<Page> {
    identity::user_id(&request)?;

    Ok(inertia::render("Reports/Index", ()))
}
