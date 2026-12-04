use laravel::http::Request;
use laravel::inertia::{self, Page};

pub async fn show(request: Request) -> laravel::Result<Page> {
    local_user_id(&request)?;

    Ok(inertia::render("Dashboard/Index", ()))
}

pub(crate) fn local_user_id(request: &Request) -> laravel::Result<i64> {
    if !laravel::config().app.env.is_local() {
        laravel::abort!(401);
    }

    let Some(user_id) = request
        .header("X-Futago-User")
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|id| *id > 0)
    else {
        laravel::abort!(401);
    };

    Ok(user_id)
}
