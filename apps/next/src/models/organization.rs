use laravel::model::model;
use laravel::time::Timestamp;

#[model]
pub struct Organization {
    pub id: i64,
    pub account_id: i64,
    pub name: String,
    pub phone: Option<String>,
    pub city: Option<String>,
    pub deleted_at: Option<Timestamp>,
}
