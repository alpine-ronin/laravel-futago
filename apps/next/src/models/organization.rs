use laravel::model::model;

#[model]
pub struct Organization {
    pub id: i64,
    pub account_id: i64,
    pub name: String,
}
