use laravel::db;

/// Whether route binding by `id` finds a theme. `HasUlids` refuses anything but a ULID before
/// querying.
pub async fn exists(id: &str) -> laravel::Result<bool> {
    if !is_ulid(id) {
        return Ok(false);
    }
    let found = db::query!("SELECT id FROM themes WHERE id = {id}")
        .select_one_as::<String>()
        .await?;

    Ok(found.is_some())
}

/// `$user->themes()->create()` with the serialized properties: the new theme's id.
pub async fn create(
    user_id: i64,
    name: &str,
    thumbnail: Option<&str>,
    properties: &str,
) -> laravel::Result<String> {
    let id = laravel::str::ulid().to_string().to_lowercase();
    let seconds = laravel::now().timestamp().as_second();
    db::query!(
        "INSERT INTO themes (name, thumbnail, properties, user_id, id, updated_at, created_at) \
         VALUES ({name}, {thumbnail}, {properties}, {user_id}, {id}, \
         to_timestamp({seconds}) AT TIME ZONE 'UTC', to_timestamp({seconds}) AT TIME ZONE 'UTC')"
    )
    .insert()
    .await?;

    Ok(id)
}

/// `Str::isUlid()`.
fn is_ulid(value: &str) -> bool {
    value.len() == 26
        && value.as_bytes()[0] <= b'7'
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                && !matches!(byte.to_ascii_uppercase(), b'I' | b'L' | b'O' | b'U')
        })
}
