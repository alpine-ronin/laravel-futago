use std::collections::{HashMap, HashSet};

use laravel::db;
use laravel::time::Timestamp;

use super::user::AuditContext;

/// The class name `audits` stores: Koel's morph map leaves `PlaylistFolder` out.
const MORPH_TYPE: &str = "App\\Models\\PlaylistFolder";
/// The class name `audits` stores for the signed-in user.
const USER_MORPH_TYPE: &str = "App\\Models\\User";

#[derive(db::FromRow)]
pub struct PlaylistFolder {
    pub id: String,
    pub name: String,
    pub parent_id: Option<String>,
    pub user_id: i64,
    pub created_at: Option<Timestamp>,
}

/// Route binding by `id`. `HasUuids` refuses anything but a UUID before querying.
pub async fn find(id: &str) -> laravel::Result<Option<PlaylistFolder>> {
    if !is_uuid(id) {
        return Ok(None);
    }
    db::query!(
        "SELECT id, name, parent_id, user_id::bigint AS user_id, created_at \
         FROM playlist_folders WHERE id = {id}"
    )
    .select_one_as::<PlaylistFolder>()
    .await
}

/// `$user->playlistFolders()->create()`, then the `created` audit with the folder's `new_values`
/// JSON.
pub async fn create(
    folder: &PlaylistFolder,
    new_values: &str,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let (id, name, parent_id, user_id, created_at) = (
        &folder.id,
        &folder.name,
        &folder.parent_id,
        folder.user_id,
        folder.created_at.map(|created_at| created_at.as_second()),
    );
    db::query!(
        "INSERT INTO playlist_folders (id, name, parent_id, user_id, updated_at, created_at) \
         VALUES ({id}, {name}, {parent_id}, {user_id}, \
         to_timestamp({created_at}) AT TIME ZONE 'UTC', \
         to_timestamp({created_at}) AT TIME ZONE 'UTC')"
    )
    .update()
    .await?;

    insert_audit("created", id, "[]", new_values, audit).await
}

/// `$folder->delete()`, then the `deleted` audit with the folder's `old_values` JSON. The foreign
/// keys move subfolders to the root and detach the playlists.
pub async fn delete(id: &str, old_values: &str, audit: &AuditContext) -> laravel::Result<()> {
    db::query!("DELETE FROM playlist_folders WHERE id = {id}")
        .update()
        .await?;

    insert_audit("deleted", id, old_values, "[]", audit).await
}

/// `$folder->save()` of a changed name or parent, then the `updated` audit with the JSON of the
/// changed attributes.
pub async fn update(
    folder: &PlaylistFolder,
    old_values: &str,
    new_values: &str,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let (id, name, parent_id) = (&folder.id, &folder.name, &folder.parent_id);
    let seconds = laravel::now().timestamp().as_second();
    db::query!(
        "UPDATE playlist_folders SET name = {name}, parent_id = {parent_id}, \
         updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' WHERE id = {id}"
    )
    .update()
    .await?;

    insert_audit("updated", id, old_values, new_values, audit).await
}

/// `PlaylistFolderRepository::getAllOwnedBy()`, as each folder's parent id by folder id.
pub async fn parents_owned_by(user_id: i64) -> laravel::Result<HashMap<String, Option<String>>> {
    let folders = db::query!(
        "SELECT id, name, parent_id, user_id::bigint AS user_id, created_at \
         FROM playlist_folders WHERE user_id = {user_id}"
    )
    .select_as::<PlaylistFolder>()
    .await?;

    Ok(folders
        .into_iter()
        .map(|folder| (folder.id, folder.parent_id))
        .collect())
}

/// `PlaylistFolderService::movingFolderWouldCreateCycle()`: whether the folder is its new parent or
/// one of that parent's ancestors. PHP never returns when the ancestors already form a cycle
/// without the folder; this stops there.
pub fn moving_would_create_cycle(
    id: &str,
    new_parent_id: &str,
    parents: &HashMap<String, Option<String>>,
) -> bool {
    let mut visited = HashSet::new();
    let mut ancestor = Some(new_parent_id);
    while let Some(ancestor_id) = ancestor {
        if ancestor_id == id {
            return true;
        }
        if !visited.insert(ancestor_id) {
            return false;
        }
        ancestor = parents.get(ancestor_id).and_then(Option::as_deref);
    }
    false
}

async fn insert_audit(
    event: &str,
    id: &str,
    old_values: &str,
    new_values: &str,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let seconds = laravel::now().timestamp().as_second();
    let user_type = audit.user_id.map(|_| USER_MORPH_TYPE);
    let (user_id, url, ip_address, user_agent) = (
        audit.user_id,
        &audit.url,
        &audit.ip_address,
        &audit.user_agent,
    );
    db::query!(
        "INSERT INTO audits (old_values, new_values, event, auditable_id, auditable_type, user_id, \
         user_type, tags, ip_address, user_agent, url, updated_at, created_at) \
         VALUES ({old_values}, {new_values}, {event}, {id}, {MORPH_TYPE}, {user_id}, \
         {user_type}, NULL, CAST({ip_address} AS inet), {user_agent}, {url}, \
         to_timestamp({seconds}) AT TIME ZONE 'UTC', to_timestamp({seconds}) AT TIME ZONE 'UTC')"
    )
    .update()
    .await?;

    Ok(())
}

/// `$folder->playlists()->detach($playlistIds)`, which detaches nothing for an empty list.
pub async fn detach_playlists(id: &str, playlist_ids: &[String]) -> laravel::Result<()> {
    if playlist_ids.is_empty() {
        return Ok(());
    }
    db::query!(
        "DELETE FROM playlist_playlist_folder \
         WHERE folder_id = {id} AND playlist_id IN ({...playlist_ids})"
    )
    .update()
    .await?;

    Ok(())
}

/// `PlaylistFolderService::addPlaylistsToFolder()`: takes the playlists out of all the folders of
/// the folder's owner, then attaches them. A playlist given twice breaks the pivot's unique key.
pub async fn add_playlists(
    folder: &PlaylistFolder,
    playlist_ids: &[String],
) -> laravel::Result<()> {
    if playlist_ids.is_empty() {
        return Ok(());
    }
    db::transaction(async |_| {
        db::query!(
            "DELETE FROM playlist_playlist_folder WHERE playlist_id IN ({...playlist_ids}) \
             AND folder_id IN (SELECT id FROM playlist_folders WHERE user_id = {folder.user_id})"
        )
        .delete()
        .await?;

        let rows: Vec<_> = playlist_ids
            .iter()
            .map(|playlist_id| {
                db::values! { folder_id: folder.id.as_str(), playlist_id: playlist_id.as_str() }
            })
            .collect();
        db::table("playlist_playlist_folder").insert(rows).await?;

        Ok(())
    })
    .await
}

/// `Str::isUuid()`.
pub fn is_uuid(value: &str) -> bool {
    let groups: Vec<&str> = value.split('-').collect();
    groups.len() == 5
        && groups.iter().zip([8, 4, 4, 4, 12]).all(|(group, length)| {
            group.len() == length && group.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}
