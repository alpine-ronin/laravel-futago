use laravel::db;

#[derive(db::FromRow)]
pub struct PasskeyOwnership {
    pub id: i64,
    pub user_id: i64,
}

/// Route binding by `id`.
///
/// # Errors
///
/// Fails when PostgreSQL does, which includes an `id` that it refuses as a `bigint`: PHP sends it
/// unchecked too.
pub async fn find(id: &str) -> laravel::Result<Option<PasskeyOwnership>> {
    db::query!(
        "SELECT id, user_id::bigint AS user_id FROM passkeys \
         WHERE id = CAST(CAST({id} AS text) AS bigint)"
    )
    .select_one_as::<PasskeyOwnership>()
    .await
}

/// `DeletePasskey`: nothing listens to the `PasskeyDeleted` event it dispatches.
pub async fn delete(id: i64) -> laravel::Result<()> {
    db::query!("DELETE FROM passkeys WHERE id = {id}")
        .delete()
        .await?;

    Ok(())
}
