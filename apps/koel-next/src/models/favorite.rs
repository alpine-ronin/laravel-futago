use std::collections::HashSet;

use laravel::db;
use serde_json::Value;

/// `App\Enums\Placement`.
#[derive(Clone, Copy)]
pub enum Placement {
    Before,
    After,
}

/// Those of the ids that are songs or episodes the user has as favorites. The ids travel as one
/// JSON parameter, so a long list can't exceed PostgreSQL's limit of bound parameters.
pub async fn favorite_playables(user_id: i64, ids: &[&str]) -> laravel::Result<HashSet<String>> {
    // PostgreSQL text can't hold a NUL, so no favorite has such an id.
    let ids: Vec<&str> = ids
        .iter()
        .copied()
        .filter(|id| !id.contains('\0'))
        .collect();
    let ids = Value::from(ids).to_string();
    let found = db::query!(
        "SELECT favoriteable_id FROM favorites \
         WHERE user_id = {user_id} AND favoriteable_type = 'playable' \
         AND favoriteable_id IN (SELECT json_array_elements_text(CAST({ids} AS json)))"
    )
    .select_as::<String>()
    .await?;

    Ok(found.into_iter().collect())
}

/// `FavoriteService::moveFavorites()`: shifts the favorites following the insertion point, then
/// numbers the moving ones into the gap. An id given twice takes its last place.
pub async fn move_favorites(
    user_id: i64,
    moving_ids: &[String],
    target: &str,
    placement: Placement,
) -> laravel::Result<()> {
    let ids = Value::from(moving_ids).to_string();
    let gap = i64::try_from(moving_ids.len())?;

    db::transaction(async |_| {
        let target_position = db::query!(
            "SELECT position::bigint FROM favorites \
             WHERE user_id = {user_id} AND favoriteable_id = {target} LIMIT 1"
        )
        .select_one_as::<i64>()
        .await?
        .ok_or_else(|| laravel::Error::msg("The target is no longer a favorite."))?;
        let first_position = match placement {
            Placement::Before => target_position,
            Placement::After => target_position + 1,
        };

        db::query!(
            "UPDATE favorites SET position = position + {gap} \
             WHERE user_id = {user_id} AND position >= {first_position} \
             AND favoriteable_id NOT IN (SELECT json_array_elements_text(CAST({ids} AS json)))"
        )
        .update()
        .await?;

        db::query!(
            "UPDATE favorites SET position = {first_position} + moving.rank - 1 \
             FROM (SELECT given.id, max(given.rank) AS rank \
             FROM json_array_elements_text(CAST({ids} AS json)) WITH ORDINALITY AS given(id, rank) \
             GROUP BY given.id) AS moving \
             WHERE favorites.user_id = {user_id} AND favorites.favoriteable_id = moving.id"
        )
        .update()
        .await?;

        Ok(())
    })
    .await
}
