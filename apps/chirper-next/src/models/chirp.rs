use laravel::model::{BelongsTo, model};
use laravel::time::Timestamp;

use crate::models::User;

#[model]
pub struct Chirp {
    pub id: i64,
    pub creator_id: i64,
    pub message: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub creator: BelongsTo<User>,
}
