use laravel::prelude::*;

use crate::http::guards;
use crate::http::requests::new_user::new_user_data;
use crate::http::requests::update_user::UpdateUserRequest;
use crate::http::requests::validation::{ValidationErrorResponse, ValidationErrors};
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

/// `UserController::update()`: validates `UpdateUserRequest`, refuses an input with no field
/// with a `422`, then updates the `auth:api` user and answers `UserResource`.
pub async fn update(
    Authenticated(mut user): Authenticated<User>,
    request: Request,
) -> laravel::Result<Response> {
    let data = new_user_data(&request);
    let input = match UpdateUserRequest::validate(&data, user.id).await? {
        Ok(input) => input,
        Err(errors) => return Ok(ValidationErrorResponse::from(errors).into_response()),
    };

    if input.is_empty() {
        let mut errors = ValidationErrors::default();
        errors.add("any", "At least one field must be present.");
        return Ok(ValidationErrorResponse::invalid(errors).into_response());
    }

    let mut update = user.update();
    if let Some(username) = input.username {
        update = update.username(username);
    }
    if let Some(email) = input.email {
        update = update.email(email);
    }
    if let Some(bio) = input.bio {
        update = update.bio(bio);
    }
    if let Some(image) = input.image {
        update = update.image(image);
    }
    update.await?;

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
