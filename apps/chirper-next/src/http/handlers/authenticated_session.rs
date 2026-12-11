use laravel::prelude::*;
use laravel::view::View;

pub async fn create() -> View {
    view("auth.login", ())
}
