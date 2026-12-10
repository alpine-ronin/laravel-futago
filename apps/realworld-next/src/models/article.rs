use laravel::model::{BelongsToMany, model};
use laravel::time::Timestamp;

use crate::models::Tag;

#[model]
pub struct Article {
    pub id: i64,
    pub author_id: i64,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub body: String,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,

    #[belongs_to_many]
    pub tags: BelongsToMany<Tag>,
}
