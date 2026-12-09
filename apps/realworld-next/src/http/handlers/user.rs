use laravel::prelude::*;

use crate::http::guards;
use crate::http::resources::user::UserResource;
use crate::models::User;

/// `UserController::show()`: the `auth:api` user as `UserResource`, with a freshly signed token.
pub async fn show(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    let token = guards::issue_token(user.id)?;

    Ok(UserResource {
        username: user.username,
        email: user.email,
        bio: user.bio,
        image: user.image,
        token,
    }
    .into_response())
}
