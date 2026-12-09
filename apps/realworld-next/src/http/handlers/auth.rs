use laravel::http::StatusCode;
use laravel::model::create;
use laravel::prelude::*;

use crate::http::guards;
use crate::http::requests::login::validate_login;
use crate::http::requests::new_user::{NewUserRequest, bcrypt_bytes, new_user_data};
use crate::http::requests::validation::{ValidationErrorResponse, ValidationErrors};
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

/// `AuthController::login()`: validates `LoginRequest`, then `Auth::attempt()` on the `web`
/// guard. A match answers `UserResource`; otherwise a `422` with a `user` error.
pub async fn login(request: Request) -> laravel::Result<Response> {
    let data = new_user_data(&request);
    let (email, password) = match validate_login(&data).await? {
        Ok(credentials) => credentials,
        Err(errors) => return Ok(ValidationErrorResponse::from(errors).into_response()),
    };

    let user = User::query().filter(User::email.eq(email)).first().await?;
    let user = match user {
        Some(user)
            if laravel::hash::check(bcrypt_bytes(&password), user.password.as_str()).await =>
        {
            user
        }
        _ => {
            let mut errors = ValidationErrors::default();
            errors.add("user", "These credentials do not match our records.");
            return Ok(ValidationErrorResponse::invalid(errors).into_response());
        }
    };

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
