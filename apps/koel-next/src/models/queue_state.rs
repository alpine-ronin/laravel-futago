use laravel::db;
use serde_json::Value;

use super::user::php_json_encode;

#[derive(db::FromRow)]
struct StoredQueue {
    id: i64,
    song_ids: String,
}

/// `QueueService::updateQueueState()`: `updateOrCreate` of the user's queue. Eloquent compares the
/// decoded `song_ids`, so saving the same songs again writes nothing, not even `updated_at`.
pub async fn update_song_ids(user_id: i64, song_ids: &Value) -> laravel::Result<()> {
    let encoded = php_json_encode(song_ids);
    let stored = db::query!(
        "SELECT id::bigint AS id, song_ids FROM queue_states WHERE user_id = {user_id} LIMIT 1"
    )
    .select_one_as::<StoredQueue>()
    .await?;
    let seconds = laravel::now().timestamp().as_second();

    let Some(stored) = stored else {
        db::query!(
            "INSERT INTO queue_states (user_id, song_ids, updated_at, created_at) \
             VALUES ({user_id}, {encoded}, to_timestamp({seconds}) AT TIME ZONE 'UTC', \
             to_timestamp({seconds}) AT TIME ZONE 'UTC')"
        )
        .update()
        .await?;
        return Ok(());
    };

    let unchanged = serde_json::from_str::<Value>(&stored.song_ids)
        .is_ok_and(|song_ids| php_json_encode(&song_ids) == encoded);
    if unchanged {
        return Ok(());
    }

    let id = stored.id;
    db::query!(
        "UPDATE queue_states SET song_ids = {encoded}, \
         updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' WHERE id = {id}"
    )
    .update()
    .await?;

    Ok(())
}

/// `SongRepository::countAccessibleByIds()` on the community license, where every song and episode
/// is accessible. The ids travel as one JSON parameter, so a long queue can't exceed PostgreSQL's
/// limit of bound parameters, which PHP avoids by counting in chunks.
pub async fn count_accessible_songs(ids: &[String]) -> laravel::Result<i64> {
    let ids = Value::from(ids).to_string();
    let count = db::query!(
        "SELECT count(*) FROM songs \
         WHERE id IN (SELECT json_array_elements_text(CAST({ids} AS json)))"
    )
    .select_one_as::<i64>()
    .await?;

    Ok(count.unwrap_or(0))
}
