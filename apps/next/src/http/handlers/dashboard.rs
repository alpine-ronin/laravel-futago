use futago_laravel::identity;
use laravel::http::Request;
use laravel::inertia::{self, Page};

pub async fn show(request: Request) -> laravel::Result<Page> {
    identity::user_id(&request)?;

    Ok(inertia::render("Dashboard/Index", ()))
}
