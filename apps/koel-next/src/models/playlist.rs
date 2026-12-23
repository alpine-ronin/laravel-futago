use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::Path;

use futago_laravel::legacy_rate_limiter::sha1_hex;
use futago_laravel::legacy_session;
use laravel::db;
use laravel::time::Timestamp;
use serde_json::{Map, Value};

use super::user::AuditContext;

/// `Playlist`'s alias in Koel's morph map, as `audits` stores it.
const MORPH_TYPE: &str = "playlist";
/// The class name `audits` stores for the signed-in user.
const USER_MORPH_TYPE: &str = "App\\Models\\User";

/// `SmartPlaylistLimitUnit` values.
pub const LIMIT_UNITS: &[&str] = &["songs", "minutes", "hours"];

/// `SmartPlaylistOrder` values.
pub const ORDERS: &[&str] = &[
    "random",
    "most_played",
    "least_played",
    "recently_added",
    "recently_played",
    "least_recently_played",
    "highest_rated",
    "title",
];

/// `SmartPlaylistModel` values.
const RULE_MODELS: &[&str] = &[
    "album.name",
    "artist.name",
    "created_at",
    "updated_at",
    "favorite",
    "genre",
    "interactions.last_played_at",
    "length",
    "interactions.play_count",
    "playlist",
    "rating",
    "title",
    "interactions.user_id",
    "year",
];

/// `SmartPlaylistOperator` values.
const RULE_OPERATORS: &[&str] = &[
    "is",
    "isNot",
    "contains",
    "notContain",
    "isBetween",
    "isGreaterThan",
    "isLessThan",
    "beginsWith",
    "endsWith",
    "inLast",
    "notInLast",
    "isNotBetween",
];

/// The columns `PlaylistResource` reads from `playlists`.
#[derive(Clone, db::FromRow)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub description: String,
    pub rules: Option<String>,
    pub cover: Option<String>,
    pub smart_limit: Option<i64>,
    pub smart_limit_unit: Option<String>,
    pub smart_order: Option<String>,
    pub created_at: Option<Timestamp>,
}

impl Playlist {
    /// The `rules` attribute through `SmartPlaylistRulesCast`, as `toArray()` gives it.
    pub fn rule_groups(&self) -> Option<Value> {
        let stored = self
            .rules
            .as_deref()
            .filter(|rules| php_truthy_str(rules))?;
        rule_groups(serde_json::from_str(stored).ok()?)
    }

    /// `is_smart`: `(bool) $this->rule_groups?->isNotEmpty()`.
    pub fn is_smart(rule_groups: Option<&Value>) -> bool {
        match rule_groups {
            Some(Value::Array(groups)) => !groups.is_empty(),
            Some(Value::Object(groups)) => !groups.is_empty(),
            _ => false,
        }
    }

    /// `smart_playlist_limit` as `SmartPlaylistLimit::toArray()`: `null` unless both `smart_limit`
    /// and `smart_limit_unit` are set. An unknown unit fails as the enum cast's `ValueError` does.
    pub fn smart_playlist_limit(&self) -> laravel::Result<Value> {
        let Some(limit) = self.smart_limit.filter(|limit| *limit != 0) else {
            return Ok(Value::Null);
        };
        let Some(unit) = self.smart_limit_unit.as_deref() else {
            return Ok(Value::Null);
        };
        let unit = enum_value(unit, LIMIT_UNITS, "App\\Enums\\SmartPlaylistLimitUnit")?;

        let mut fields = Map::new();
        fields.insert("value".to_owned(), Value::from(limit));
        fields.insert("unit".to_owned(), Value::from(unit));
        Ok(Value::Object(fields))
    }

    /// `smart_order` through its enum cast.
    pub fn smart_order(&self) -> laravel::Result<Value> {
        match self.smart_order.as_deref() {
            None => Ok(Value::Null),
            Some(order) => {
                enum_value(order, ORDERS, "App\\Enums\\SmartPlaylistOrder").map(Value::from)
            }
        }
    }

    /// The raw attributes as the playlist's audits store them: in column order, without the
    /// timestamps.
    fn audited_values(&self) -> Map<String, Value> {
        let mut fields = Map::new();
        for (key, value) in [
            ("id", Value::from(self.id.as_str())),
            ("name", Value::from(self.name.as_str())),
            ("rules", Value::from(self.rules.as_deref())),
            ("cover", Value::from(self.cover.as_deref())),
            ("description", Value::from(self.description.as_str())),
            ("smart_limit", Value::from(self.smart_limit)),
            (
                "smart_limit_unit",
                Value::from(self.smart_limit_unit.as_deref()),
            ),
            ("smart_order", Value::from(self.smart_order.as_deref())),
        ] {
            fields.insert(key.to_owned(), value);
        }
        fields
    }
}

/// `json_encode()` with its default flags, which escape `/` and everything but ASCII.
pub fn php_json_encode(value: &Value) -> String {
    let mut encoded = String::new();
    for character in value.to_string().chars() {
        match character {
            '/' => encoded.push_str("\\/"),
            character if character.is_ascii() => encoded.push(character),
            character => {
                for unit in character.encode_utf16(&mut [0; 2]) {
                    encoded.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    encoded
}

/// `BackedEnum::from()`.
fn enum_value<'a>(value: &'a str, cases: &[&str], enum_class: &str) -> laravel::Result<&'a str> {
    if cases.contains(&value) {
        Ok(value)
    } else {
        Err(laravel::Error::msg(format!(
            "\"{value}\" is not a valid backing value for enum {enum_class}"
        )))
    }
}

/// `SmartPlaylistRulesCast::set()`: the rules' JSON as the column stores it, `None` when
/// `SmartPlaylistRuleGroupCollection::create()` refuses them.
pub fn encode_rules(rules: Value) -> Option<String> {
    rule_groups(rules).map(|groups| php_json_encode(&groups))
}

/// `rescue(fn () => SmartPlaylistRuleGroupCollection::create(json_decode($value, true)))`:
/// `None` when any group or rule fails its assertions.
fn rule_groups(decoded: Value) -> Option<Value> {
    let groups = php_array_entries(decoded)?;
    let mut normalized = Vec::with_capacity(groups.len());
    for (key, group) in groups {
        normalized.push((key, rule_group(group)?));
    }
    Some(php_array(normalized))
}

/// `SmartPlaylistRuleGroup::make($array)->toArray()`.
fn rule_group(group: Value) -> Option<Value> {
    let Value::Object(mut group) = group else {
        return None;
    };
    let id = match group.remove("id") {
        Some(Value::String(id)) if is_uuid(&id) => id,
        _ => return None,
    };
    let rules = match group.remove("rules") {
        None | Some(Value::Null) => Vec::new(),
        Some(rules) => php_array_entries(rules)?,
    };

    let mut normalized = Vec::with_capacity(rules.len());
    for (key, rule) in rules {
        normalized.push((key, rule_json(rule)?));
    }

    let mut fields = Map::new();
    fields.insert("id".to_owned(), Value::from(id));
    fields.insert("rules".to_owned(), php_array(normalized));
    Some(Value::Object(fields))
}

/// `SmartPlaylistRule::make($config)->toArray()`, after `assertConfig()`.
fn rule_json(rule: Value) -> Option<Value> {
    let Value::Object(mut config) = rule else {
        return None;
    };
    let id = match config.remove("id") {
        None | Some(Value::Null) => laravel::str::uuid().to_string(),
        Some(Value::String(id)) if !php_truthy_str(&id) || is_uuid(&id) => id,
        Some(Value::Bool(false)) => String::new(),
        Some(Value::Number(number)) if number.as_f64() == Some(0.0) => "0".to_owned(),
        Some(_) => return None,
    };
    let operator = config
        .get("operator")
        .and_then(Value::as_str)
        .filter(|operator| RULE_OPERATORS.contains(operator))?
        .to_owned();
    let model = config
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| RULE_MODELS.contains(model))?
        .to_owned();
    if !supports_operator(&model, &operator) {
        return None;
    }

    let values = php_array_entries(config.remove("value")?)?;
    let expected = if matches!(operator.as_str(), "isBetween" | "isNotBetween") {
        2
    } else {
        1
    };
    if values.len() != expected
        || !values
            .iter()
            .all(|(_, value)| value_is_valid(&model, &operator, value))
    {
        return None;
    }
    let values = values
        .into_iter()
        .map(|(key, value)| (key, php_normalize(value)))
        .collect();

    let mut fields = Map::new();
    fields.insert("id".to_owned(), Value::from(id));
    fields.insert("model".to_owned(), Value::from(model));
    fields.insert("operator".to_owned(), Value::from(operator));
    fields.insert("value".to_owned(), php_array(values));
    Some(Value::Object(fields))
}

/// `SmartPlaylistModel::supportsOperator()`.
fn supports_operator(model: &str, operator: &str) -> bool {
    match model {
        "favorite" | "playlist" => matches!(operator, "is" | "isNot"),
        "rating" => matches!(
            operator,
            "is" | "isNot" | "isGreaterThan" | "isLessThan" | "isBetween"
        ),
        _ => true,
    }
}

/// `SmartPlaylistRule::assertValue()`.
fn value_is_valid(model: &str, operator: &str, value: &Value) -> bool {
    if matches!(operator, "inLast" | "notInLast") {
        return integerish(value).is_some();
    }
    match model {
        "rating" => integerish(value).is_some_and(|rating| (0.0..=5.0).contains(&rating)),
        "favorite" => value.is_boolean(),
        "playlist" => value.as_str().is_some_and(is_uuid),
        "interactions.last_played_at" | "created_at" | "updated_at" => {
            value.as_str().is_some_and(is_ymd_date)
        }
        "length" | "interactions.play_count" | "year" => php_numeric(value).is_some(),
        _ => value.is_string(),
    }
}

/// Webmozart's `Assert::integerish()`: numeric and equal to its `(int)` cast. The number, when so.
fn integerish(value: &Value) -> Option<f64> {
    php_numeric(value).filter(|number| number.fract() == 0.0)
}

/// PHP's `is_numeric()`, with the number it reads.
pub fn php_numeric(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(string) => numeric_string(string),
        _ => None,
    }
}

/// A PHP numeric string: optional surrounding whitespace, a sign, digits with an optional
/// fraction, and an optional exponent.
fn numeric_string(string: &str) -> Option<f64> {
    const WHITESPACE: [char; 6] = [' ', '\t', '\n', '\r', '\u{b}', '\u{c}'];
    let trimmed = string.trim_matches(WHITESPACE);
    let bytes = trimmed.as_bytes();
    let digits = |from: usize| {
        bytes[from..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count()
    };

    let mut end = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let integer_digits = digits(end);
    end += integer_digits;
    let mut fraction_digits = 0;
    if bytes.get(end) == Some(&b'.') {
        fraction_digits = digits(end + 1);
        end += 1 + fraction_digits;
    }
    if integer_digits + fraction_digits == 0 {
        return None;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let exponent_digits = digits(end + 1 + sign);
        if exponent_digits == 0 {
            return None;
        }
        end += 1 + sign + exponent_digits;
    }
    if end != bytes.len() {
        return None;
    }
    trimmed.parse().ok()
}

/// `Carbon::canBeCreatedFromFormat($value, 'Y-m-d')`: Carbon's pattern for the format.
fn is_ymd_date(value: &str) -> bool {
    let parts: Vec<&str> = value.split('-').collect();
    let [year, month, day] = parts.as_slice() else {
        return false;
    };
    let all_digits = |part: &str, length: usize| {
        part.len() == length && part.bytes().all(|byte| byte.is_ascii_digit())
    };
    all_digits(year, 4)
        && all_digits(month, 2)
        && all_digits(day, 2)
        && (1..=12).contains(&month.parse::<u8>().unwrap_or(0))
        && (1..=31).contains(&day.parse::<u8>().unwrap_or(0))
}

/// Webmozart's `Assert::uuid()`.
fn is_uuid(value: &str) -> bool {
    let value = value
        .replace("urn:", "")
        .replace("uuid:", "")
        .replace(['{', '}'], "");
    has_uuid_format(&value)
}

/// `Str::isUuid()`.
fn has_uuid_format(value: &str) -> bool {
    let groups: Vec<&str> = value.split('-').collect();
    groups.len() == 5
        && groups.iter().zip([8, 4, 4, 4, 12]).all(|(group, length)| {
            group.len() == length && group.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}

/// The entries of a PHP array decoded from JSON, `None` for anything else.
fn php_array_entries(value: Value) -> Option<Vec<(String, Value)>> {
    match value {
        Value::Array(items) => Some(
            items
                .into_iter()
                .enumerate()
                .map(|(index, item)| (index.to_string(), item))
                .collect(),
        ),
        Value::Object(fields) => Some(fields.into_iter().collect()),
        _ => None,
    }
}

/// A PHP array as `json_encode` writes it: a list when its keys are `0..n` in order.
fn php_array(entries: Vec<(String, Value)>) -> Value {
    let is_list = entries
        .iter()
        .enumerate()
        .all(|(index, (key, _))| *key == index.to_string());
    if is_list {
        Value::Array(entries.into_iter().map(|(_, value)| value).collect())
    } else {
        Value::Object(entries.into_iter().collect())
    }
}

/// A value decoded into PHP arrays, then encoded back.
fn php_normalize(value: Value) -> Value {
    match php_array_entries(value.clone()) {
        Some(entries) => php_array(
            entries
                .into_iter()
                .map(|(key, item)| (key, php_normalize(item)))
                .collect(),
        ),
        None => value,
    }
}

/// PHP's `(bool)` on a string: false only for `""` and `"0"`.
fn php_truthy_str(string: &str) -> bool {
    !string.is_empty() && string != "0"
}

/// `Playlist::owner`: the first of the playlist's users whose pivot role is `owner`.
pub struct Owner {
    pub id: i64,
    pub public_id: Option<String>,
}

#[derive(db::FromRow)]
struct OwnerRow {
    playlist_id: String,
    id: i64,
    public_id: Option<String>,
}

#[derive(db::FromRow)]
struct FolderRow {
    playlist_id: String,
    folder_id: String,
}

/// `PlaylistRepository::getAllAccessibleByUser()` on the community license, where
/// `accessibleByUser()` is `$user->ownedPlaylists()`. No `ORDER BY`, as in PHP.
pub async fn all_owned_by(user_id: i64) -> laravel::Result<Vec<Playlist>> {
    db::query!(
        "SELECT id, name, description, rules, cover, smart_limit::bigint AS smart_limit, \
         smart_limit_unit, smart_order, created_at FROM playlists \
         WHERE playlists.id IN ( \
             SELECT playlists.id FROM playlists \
             JOIN playlist_user ON playlist_user.playlist_id = playlists.id \
             WHERE playlist_user.user_id = {user_id} AND playlist_user.role = 'owner' \
         )"
    )
    .select_as::<Playlist>()
    .await
}

/// `$user->playlists->modelKeys()`: the playlists the user owns or collaborates on.
pub async fn ids_of_user(user_id: i64) -> laravel::Result<Vec<String>> {
    db::query!(
        "SELECT playlists.id FROM playlists \
         JOIN playlist_user ON playlist_user.playlist_id = playlists.id \
         WHERE playlist_user.user_id = {user_id}"
    )
    .select_as::<String>()
    .await
}

/// Route binding by `id`. `HasUuids` refuses anything but a UUID before querying.
pub async fn find(id: &str) -> laravel::Result<Option<Playlist>> {
    if !has_uuid_format(id) {
        return Ok(None);
    }
    db::query!(
        "SELECT id, name, description, rules, cover, smart_limit::bigint AS smart_limit, \
         smart_limit_unit, smart_order, created_at FROM playlists WHERE id = {id}"
    )
    .select_one_as::<Playlist>()
    .await
}

/// `$playlist->delete()`, then its `deleted` audit. The foreign keys detach the songs, users,
/// folders and collaboration tokens.
pub async fn delete(playlist: &Playlist, audit: &AuditContext) -> laravel::Result<()> {
    let id = &playlist.id;
    db::query!("DELETE FROM playlists WHERE id = {id}")
        .update()
        .await?;

    insert_audit("deleted", id, playlist.audited_values(), None, audit).await
}

/// `$playlist->update()`, then the `updated` audit of the changed attributes. Does nothing when
/// none changed.
pub async fn update(
    playlist: &Playlist,
    updated: &Playlist,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let mut old_values = playlist.audited_values();
    let mut new_values = updated.audited_values();
    new_values.retain(|key, value| old_values.get(key) != Some(&*value));
    old_values.retain(|key, _| new_values.contains_key(key));
    if new_values.is_empty() {
        return Ok(());
    }

    let Playlist {
        name,
        description,
        rules,
        cover,
        smart_limit,
        smart_limit_unit,
        smart_order,
        ..
    } = updated;
    let (id, seconds) = (&playlist.id, laravel::now().timestamp().as_second());
    db::query!(
        "UPDATE playlists SET name = {name}, description = {description}, rules = {rules}, \
         cover = {cover}, smart_limit = {smart_limit}, smart_limit_unit = {smart_limit_unit}, \
         smart_order = {smart_order}, \
         updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' WHERE id = {id}"
    )
    .update()
    .await?;

    insert_audit("updated", id, old_values, Some(new_values), audit).await
}

/// Takes the playlist out of all the user's folders, then puts it in the given one, if any.
pub async fn move_to_folder(
    playlist_id: &str,
    user_id: i64,
    folder_id: Option<&str>,
) -> laravel::Result<()> {
    db::transaction(async |_| {
        db::query!(
            "DELETE FROM playlist_playlist_folder WHERE playlist_id = {playlist_id} \
             AND folder_id IN (SELECT id FROM playlist_folders WHERE user_id = {user_id})"
        )
        .delete()
        .await?;

        if let Some(folder_id) = folder_id {
            db::table("playlist_playlist_folder")
                .insert(db::values! { folder_id: folder_id, playlist_id: playlist_id })
                .await?;
        }

        Ok(())
    })
    .await
}

/// An audit of the playlist. PHP encodes the lacking `new_values` as an empty list.
async fn insert_audit(
    event: &str,
    id: &str,
    old_values: Map<String, Value>,
    new_values: Option<Map<String, Value>>,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let old_values = php_json_encode(&Value::Object(old_values));
    let new_values = new_values.map_or_else(
        || "[]".to_owned(),
        |values| php_json_encode(&Value::Object(values)),
    );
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

/// `$playlist->users()->attach($user, ['role' => 'collaborator'])`.
pub async fn add_collaborator(playlist_id: &str, user_id: i64) -> laravel::Result<()> {
    let seconds = laravel::now().timestamp().as_second();
    db::query!(
        "INSERT INTO playlist_user (playlist_id, user_id, role, created_at, updated_at) \
         VALUES ({playlist_id}, {user_id}, 'collaborator', \
         to_timestamp({seconds}) AT TIME ZONE 'UTC', to_timestamp({seconds}) AT TIME ZONE 'UTC')"
    )
    .update()
    .await?;

    Ok(())
}

/// The `MakePlaylistSongsPublic` listener, i.e. `PlaylistService::makePlaylistContentPublic()`:
/// publishes the owner's private songs in the playlist, then invalidates the library summaries.
pub async fn make_content_public(playlist_id: &str, owner_id: i64) -> laravel::Result<()> {
    let seconds = laravel::now().timestamp().as_second();
    db::query!(
        "UPDATE songs SET is_public = true, \
         updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' \
         WHERE owner_id = {owner_id} AND is_public = false \
         AND id IN (SELECT song_id FROM playlist_song WHERE playlist_id = {playlist_id})"
    )
    .update()
    .await?;

    mark_legacy_library_changed().await
}

/// `LibrarySummaryService::markLibraryChanged()` in the PHP app's file cache: only that app caches
/// library summaries. The key is `cache_key('library changed at')`, an MD5 PostgreSQL computes.
async fn mark_legacy_library_changed() -> laravel::Result<()> {
    let Some(config) = legacy_session::config() else {
        return Ok(());
    };
    let key = db::query!("SELECT md5('koel-hash:library changed at')")
        .select_one_as::<String>()
        .await?
        .unwrap_or_default();
    let changed_at = laravel::now().timestamp().as_microsecond();
    if let Err(error) = cache_forever(&config.cache(), &key, changed_at) {
        laravel::report(error);
    }

    Ok(())
}

/// `Cache::forever()` on the PHP app's `file` store: the furthest 10-digit expiry, then the
/// serialized value.
fn cache_forever(directory: &Path, key: &str, value: i64) -> std::io::Result<()> {
    let hash = sha1_hex(key);
    let directory = directory.join(&hash[..2]).join(&hash[2..4]);
    std::fs::create_dir_all(&directory)?;

    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(hash))?;
    file.lock()?;
    file.set_len(0)?;
    file.write_all(format!("9999999999i:{value};").as_bytes())
}

/// Each playlist's `owner`, from the eager-loaded `users` relation, keyed by playlist id.
pub async fn owners(playlist_ids: &[String]) -> laravel::Result<HashMap<String, Owner>> {
    if playlist_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = db::query!(
        "SELECT playlist_user.playlist_id, users.id::bigint AS id, users.public_id FROM users \
         JOIN playlist_user ON playlist_user.user_id = users.id \
         WHERE playlist_user.playlist_id IN ({...playlist_ids}) AND playlist_user.role = 'owner'"
    )
    .select_as::<OwnerRow>()
    .await?;

    let mut owners = HashMap::new();
    for row in rows {
        owners.entry(row.playlist_id).or_insert(Owner {
            id: row.id,
            public_id: row.public_id,
        });
    }
    Ok(owners)
}

/// `PlaylistFolderService::getFolderForPlaylist($playlist, $user)`: the first of each playlist's
/// eager-loaded `folders` that belongs to the user, keyed by playlist id.
pub async fn folder_ids_of_user(
    playlist_ids: &[String],
    user_id: i64,
) -> laravel::Result<HashMap<String, String>> {
    if playlist_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = db::query!(
        "SELECT playlist_playlist_folder.playlist_id, playlist_folders.id AS folder_id \
         FROM playlist_folders \
         JOIN playlist_playlist_folder ON playlist_playlist_folder.folder_id = playlist_folders.id \
         WHERE playlist_playlist_folder.playlist_id IN ({...playlist_ids}) \
         AND playlist_folders.user_id = {user_id}"
    )
    .select_as::<FolderRow>()
    .await?;

    let mut folder_ids = HashMap::new();
    for row in rows {
        folder_ids.entry(row.playlist_id).or_insert(row.folder_id);
    }
    Ok(folder_ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_forever_replaces_the_entry_of_phps_file_store() {
        let directory = std::env::temp_dir().join(format!("koel-cache-{}", laravel::str::uuid()));
        for value in [1_234_567, 89] {
            cache_forever(&directory, "abc", value).unwrap();
        }

        let entry = directory.join("a9/99/a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(std::fs::read_to_string(entry).unwrap(), "9999999999i:89;");
        std::fs::remove_dir_all(directory).unwrap();
    }
}
