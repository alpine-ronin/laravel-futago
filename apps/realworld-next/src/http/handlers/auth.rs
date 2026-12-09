use laravel::http::StatusCode;
use laravel::model::create;
use laravel::prelude::*;

use crate::http::guards;
use crate::http::requests::new_user::{NewUserRequest, bcrypt_bytes, new_user_data};
use crate::http::requests::validation::ValidationErrorResponse;
use crate::http::resources::user::UserResource;
use crate::models::User;

/// `AuthController::register()`: validates `NewUserRequest`, creates the user and answers `201`
/// with `UserResource`, whose token `App\Jwt\Generator` signs.
pub async fn register(request: Request) -> laravel::Result<Response> {
    let data = new_user_data(&request);
    let input = match NewUserRequest::validate(&data).await? {
        Ok(input) => input,
        Err(errors) => return Ok(ValidationErrorResponse::from(errors).into_response()),
    };

    let password = laravel::hash::make(bcrypt_bytes(&input.password)).await?;
    let user = create!(User {
        username: input.username,
        email: input.email,
        password,
    })
    .await?;
    let token = guards::issue_token(user.id)?;

    // `User::create()` doesn't read the row back, so the resource sees `bio` and `image` unset.
    let resource = UserResource {
        username: user.username,
        email: user.email,
        bio: None,
        image: None,
        token,
    };

    Ok((StatusCode::CREATED, resource).into_response())
}
