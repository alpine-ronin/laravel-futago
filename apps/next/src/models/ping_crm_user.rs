use laravel::model::model;

#[model]
pub struct User {
    pub id: i64,
    pub account_id: i64,
    pub first_name: String,
    pub last_name: String,
    pub email: String,
    pub owner: bool,
}
