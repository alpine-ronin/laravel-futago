use laravel::model::model;
use laravel::time::Timestamp;

#[model]
pub struct Tag {
    pub id: i64,
    pub name: String,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}
