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

/// `Str::isUlid()`.
fn is_ulid(value: &str) -> bool {
    value.len() == 26
        && value.as_bytes()[0] <= b'7'
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                && !matches!(byte.to_ascii_uppercase(), b'I' | b'L' | b'O' | b'U')
        })
}
