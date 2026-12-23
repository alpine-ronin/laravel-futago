use laravel::db;

use super::playlist_folder::is_uuid;

#[derive(db::FromRow)]
pub struct DuplicateUpload {
    pub id: String,
    pub user_id: i64,
    pub location: String,
    /// The value of a `SongStorageType`, whose `LOCAL` is an empty string.
    pub storage: String,
}

impl DuplicateUpload {
    /// Whether the `SongStorageType` cast accepts the stored value; PHP throws a `ValueError`
    /// otherwise, `local` included.
    pub fn has_known_storage(&self) -> bool {
        ["", "s3", "s3-lambda", "dropbox", "sftp", "webdav"].contains(&self.storage.as_str())
    }

    /// `SongStorageType::LOCAL`.
    pub fn is_local(&self) -> bool {
        self.storage.is_empty()
    }
}

/// Route binding by `id`. `HasUuids` refuses anything but a UUID before querying.
pub async fn find(id: &str) -> laravel::Result<Option<DuplicateUpload>> {
    if !is_uuid(id) {
        return Ok(None);
    }
    db::query!(
        "SELECT id::text AS id, user_id::bigint AS user_id, location, storage \
         FROM duplicate_uploads WHERE id = CAST(CAST({id} AS text) AS uuid)"
    )
    .select_one_as::<DuplicateUpload>()
    .await
}

/// `DuplicateUploadRepository::getAllForUser()`, without the songs it eager loads.
pub async fn all_for_user(user_id: i64) -> laravel::Result<Vec<DuplicateUpload>> {
    db::query!(
        "SELECT id::text AS id, user_id::bigint AS user_id, location, storage \
         FROM duplicate_uploads WHERE user_id = {user_id}"
    )
    .select_as::<DuplicateUpload>()
    .await
}

/// `$upload->delete()`.
pub async fn delete(id: &str) -> laravel::Result<()> {
    db::query!("DELETE FROM duplicate_uploads WHERE id = CAST(CAST({id} AS text) AS uuid)")
        .delete()
        .await?;

    Ok(())
}

/// `$upload->delete()` on each of the uploads, and on none added since they were read.
pub async fn delete_all(uploads: &[DuplicateUpload]) -> laravel::Result<()> {
    let ids: Vec<&str> = uploads.iter().map(|upload| upload.id.as_str()).collect();
    let ids = serde_json::Value::from(ids).to_string();
    db::query!(
        "DELETE FROM duplicate_uploads WHERE id IN \
         (SELECT CAST(json_array_elements_text(CAST({ids} AS json)) AS uuid))"
    )
    .delete()
    .await?;

    Ok(())
}
