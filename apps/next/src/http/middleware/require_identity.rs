use laravel::http::{Next, Request, Response, middleware};

use crate::http::identity;

#[middleware]
pub async fn require_identity(request: Request, next: Next) -> laravel::Result<Response> {
    identity::user_id(&request)?;

    Ok(next.run(request).await)
}
