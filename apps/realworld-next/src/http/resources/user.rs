use laravel::prelude::*;
use serde_json::{Map, Value};

/// `UserResource` under the `user` wrapping key.
pub struct UserResource {
    pub username: String,
    pub email: String,
    pub bio: Option<String>,
    pub image: Option<String>,
    pub token: String,
}

impl IntoResponse for UserResource {
    fn into_response(self) -> Response {
        let mut user = Map::new();
        user.insert("username".to_owned(), Value::from(self.username));
        user.insert("bio".to_owned(), Value::from(self.bio));
        user.insert("image".to_owned(), Value::from(self.image));
        user.insert("email".to_owned(), Value::from(self.email));
        user.insert("token".to_owned(), Value::from(self.token));

        let mut body = Map::new();
        body.insert("user".to_owned(), Value::Object(user));

        Json(body).into_response()
    }
}
