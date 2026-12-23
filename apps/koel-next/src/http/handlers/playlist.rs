use std::path::{Component, Path, PathBuf};

use futago_laravel::cast::{php_int, php_number_string, php_size};
use futago_laravel::form_request::wrapped_input;
use futago_laravel::json_api::json_date;
use laravel::config::Section;
use laravel::http::{NoContent, StatusCode};
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::{ProfileConfig, php_json_response, php_truthy_str, unauthenticated};
use super::remote::KoelGlobals;
use crate::http::guards;
use crate::http::handlers::playlist_folder_playlists;
use crate::models::playlist::{self as playlists, Owner, Playlist};
use crate::models::playlist_folder::{self as folders, PlaylistFolder};
use crate::models::user::AuditContext;

/// `PlaylistController::index` behind `auth`: `PlaylistResource::collection()` of
/// `PlaylistRepository::getAllAccessibleByUser($this->user)`. On the community license the
/// accessible playlists are the user's own, and none is collaborative (`isPlus()` is false).
pub async fn index(
    koel: Section<KoelGlobals>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    let owned = playlists::all_owned_by(user_id).await?;
    let ids: Vec<String> = owned.iter().map(|playlist| playlist.id.clone()).collect();
    let mut owners = playlists::owners(&ids).await?;
    let mut folder_ids = playlists::folder_ids_of_user(&ids, user_id).await?;

    let mut resources = Vec::with_capacity(owned.len());
    for playlist in owned {
        let owner = owners
            .remove(&playlist.id)
            .ok_or_else(|| laravel::Error::msg("Playlist has no owner"))?;
        let folder_id = folder_ids.remove(&playlist.id);
        resources.push(playlist_resource(
            playlist, owner, folder_id, user_id, &koel, &profile,
        )?);
    }

    Ok(php_json_response(StatusCode::OK, &Value::Array(resources)))
}

/// `Route::apiResource('playlists', PlaylistController::class)` behind `auth`: `PlaylistController`
/// has no `show` method, so PHP gives the same answer as the playlist-folder playlist routes,
/// Koel's unauthenticated body for a guest and Laravel's non-debug server error otherwise,
/// without resolving the playlist.
pub async fn show(request: Request) -> laravel::Result<Response> {
    playlist_folder_playlists::show(request).await
}

/// `PlaylistController::destroy` behind `auth`: `SubstituteBindings` answers a missing playlist
/// before `authorize('own')` refuses another user's. A playlist without an owner fails as
/// `Playlist::owner()`'s `LogicException` does.
pub async fn destroy(
    images: Section<ImagesDisk>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    let playlist_id = request.route("playlist").unwrap_or_default();
    let Some(playlist) = playlists::find(playlist_id).await? else {
        return Ok(exception_response(
            StatusCode::NOT_FOUND,
            &format!("No query results for model [App\\Models\\Playlist] {playlist_id}"),
        ));
    };
    let owners = playlists::owners(std::slice::from_ref(&playlist.id)).await?;
    let Some(owner) = owners.get(&playlist.id) else {
        return Ok(exception_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Server Error",
        ));
    };
    if owner.id != user_id {
        return Ok(exception_response(
            StatusCode::FORBIDDEN,
            "This action is unauthorized.",
        ));
    }

    let audit = audit_context(&request, user_id);
    playlists::delete(&playlist, &audit).await?;
    if let Some(cover) = playlist.cover.as_deref() {
        delete_cover(cover, &images, &profile);
    }

    Ok(NoContent.into_response())
}

/// `PlaylistController::update` behind `auth`: `SubstituteBindings` answers a missing playlist, then
/// `PlaylistUpdateRequest` validates, and only then does `authorize('own')` refuse another user's
/// playlist. The folder needs no second check: validation has found it among the user's.
pub async fn update(
    koel: Section<KoelGlobals>,
    images: Section<ImagesDisk>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    let playlist_id = request.route("playlist").unwrap_or_default();
    let Some(playlist) = playlists::find(playlist_id).await? else {
        return Ok(exception_response(
            StatusCode::NOT_FOUND,
            &format!("No query results for model [App\\Models\\Playlist] {playlist_id}"),
        ));
    };

    let input = UpdateInput::read(&request);
    let owned_folders = folders::parents_owned_by(user_id).await?;
    let errors = input.errors(|folder_id| owned_folders.contains_key(folder_id));
    if !errors.is_empty() {
        return Ok(validation_failed(errors));
    }

    let owners = playlists::owners(std::slice::from_ref(&playlist.id)).await?;
    let Some(owner) = owners.get(&playlist.id) else {
        return Ok(server_error());
    };
    if owner.id != user_id {
        return Ok(exception_response(
            StatusCode::FORBIDDEN,
            "This action is unauthorized.",
        ));
    }
    let Some(name) = input.name.as_ref().and_then(string_argument) else {
        return Ok(server_error());
    };

    let mut updated = Playlist {
        name,
        ..playlist.clone()
    };
    input.apply_to(&mut updated);
    if let Some(cover) = &input.cover {
        match cover.as_str() {
            None => updated.cover = Some(String::new()),
            Some(source) => {
                if let Some(file_name) = store_cover(source, &images, &profile) {
                    updated.cover = Some(file_name);
                }
            }
        }
    }

    let audit = audit_context(&request, user_id);
    if let Err(error) = save_update(&playlist, &updated, &input, &audit).await {
        laravel::report(error);
        return Ok(server_error());
    }
    if let Some(old_cover) = playlist.cover.as_deref()
        && updated.cover != playlist.cover
    {
        delete_cover(old_cover, &images, &profile);
    }

    let id = playlist.id;
    let refreshed = playlists::find(&id)
        .await?
        .ok_or_else(|| laravel::Error::msg("The updated playlist vanished."))?;
    let owner = playlists::owners(std::slice::from_ref(&id))
        .await?
        .remove(&id)
        .ok_or_else(|| laravel::Error::msg("Playlist has no owner"))?;
    let folder_id = playlists::folder_ids_of_user(std::slice::from_ref(&id), user_id)
        .await?
        .remove(&id);

    let resource = playlist_resource(refreshed, owner, folder_id, user_id, &koel, &profile)?;
    Ok(php_json_response(StatusCode::OK, &resource))
}

/// `PlaylistService::updatePlaylist()` once the cover is stored: the playlist, then the folder it
/// moves to, created first when only its name is given.
async fn save_update(
    playlist: &Playlist,
    updated: &Playlist,
    input: &UpdateInput,
    audit: &AuditContext,
) -> laravel::Result<()> {
    playlists::update(playlist, updated, audit).await?;

    let user_id = audit.user_id.unwrap_or_default();
    let folder_name = input
        .folder_name
        .as_ref()
        .and_then(Value::as_str)
        .filter(|name| php_truthy_str(name));
    let folder_id = match (
        input.folder_id.as_ref().and_then(Value::as_str),
        folder_name,
    ) {
        (Some(folder_id), _) => Some(folder_id.to_owned()),
        (None, Some(folder_name)) => Some(create_folder(folder_name, user_id, audit).await?),
        (None, None) => None,
    };
    playlists::move_to_folder(&playlist.id, user_id, folder_id.as_deref()).await
}

/// `PlaylistFolderService::createFolder($user, $folderName)`: the id of the new root folder.
async fn create_folder(name: &str, user_id: i64, audit: &AuditContext) -> laravel::Result<String> {
    let folder = PlaylistFolder {
        id: laravel::str::uuid7().to_string(),
        name: name.to_owned(),
        parent_id: None,
        user_id,
        created_at: Some(laravel::now().timestamp()),
    };
    // The `created` audit lists the attributes in the order Eloquent sets them.
    let new_values = Map::from_iter([
        ("name".to_owned(), Value::from(name)),
        ("parent_id".to_owned(), Value::Null),
        ("user_id".to_owned(), Value::from(user_id)),
        ("id".to_owned(), Value::from(folder.id.as_str())),
    ]);
    let new_values = playlists::php_json_encode(&Value::Object(new_values));
    folders::create(&folder, &new_values, audit).await?;

    Ok(folder.id)
}

/// The messages of each field that failed, in the order of the rules.
type FieldErrors = Vec<(&'static str, Vec<String>)>;

/// `PlaylistUpdateRequest`'s input: `None` for an absent field, `Null` for an empty one.
struct UpdateInput {
    name: Option<Value>,
    description: Option<Value>,
    rules: Option<Value>,
    folder_id: Option<Value>,
    folder_name: Option<Value>,
    limit: Option<Value>,
    order: Option<Value>,
    cover: Option<Value>,
}

impl UpdateInput {
    fn read(request: &Request) -> Self {
        let input = |field| present_input(request, field);
        Self {
            name: input("name"),
            description: input("description"),
            rules: input("rules"),
            folder_id: input("folder_id"),
            folder_name: input("folder_name"),
            limit: input("limit"),
            order: input("order"),
            cover: input("cover"),
        }
    }

    /// `PlaylistUpdateRequest::rules()`.
    fn errors(&self, owns_folder: impl Fn(&str) -> bool) -> FieldErrors {
        let mut errors = vec![
            ("name", Vec::new()),
            ("description", Vec::new()),
            ("rules", Vec::new()),
            (
                "folder_id",
                folder_id_errors(&self.folder_id, &self.folder_name, owns_folder),
            ),
            (
                "folder_name",
                folder_name_errors(&self.folder_name, &self.folder_id),
            ),
            ("limit", Vec::new()),
            ("limit.value", Vec::new()),
            ("limit.unit", Vec::new()),
            ("order", Vec::new()),
            ("cover", Vec::new()),
        ];
        let mut fail = |field: &str, message: &str| {
            if let Some((_, messages)) = errors.iter_mut().find(|(name, _)| *name == field) {
                messages.push(message.to_owned());
            }
        };

        if !is_filled(&self.name) {
            fail("name", "The name field is required.");
        }
        if non_null(&self.description).is_some_and(|description| !description.is_string()) {
            fail("description", "The description must be a string.");
        }
        if let Some(rules) = non_null(&self.rules) {
            if !rules.is_object() {
                fail("rules", "The rules must be an array.");
            }
            if playlists::encode_rules(rules.clone()).is_none() {
                fail("rules", "Invalid smart playlist rules");
            }
        }
        if non_null(&self.limit).is_some_and(|limit| !limit.is_object()) {
            fail("limit", "The limit must be an array.");
        }
        for message in limit_value_errors(&self.limit) {
            fail("limit.value", message);
        }
        if let Some(message) = limit_unit_error(&self.limit) {
            fail("limit.unit", message);
        }
        if non_null(&self.order).is_some_and(|order| !is_one_of(order, playlists::ORDERS)) {
            fail("order", "The selected order is invalid.");
        }
        if let Some(cover) = non_null(&self.cover) {
            if !cover.is_string() {
                fail("cover", "The cover must be a string.");
            }
            // `ValidImageData` only decodes the base64: an image without transformations is never
            // read.
            let decodes = string_argument(cover)
                .and_then(|cover| base64_decode(image_base64(&cover)))
                .is_some_and(|bytes| !bytes.is_empty() && bytes != b"0");
            if !decodes {
                fail("cover", "Invalid image for cover");
            }
        }

        errors.retain(|(_, messages)| !messages.is_empty());
        errors
    }

    /// `PlaylistUpdateData`'s attributes but the name and the cover. Without rules the limit and
    /// order are cleared; with rules they stay as they are unless one of them is given.
    fn apply_to(&self, playlist: &mut Playlist) {
        playlist.description = self
            .description
            .as_ref()
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        playlist.rules = self
            .rules
            .clone()
            .filter(is_non_empty_array)
            .and_then(playlists::encode_rules);

        if playlist.rules.is_some() && self.limit.is_none() && self.order.is_none() {
            return;
        }
        let has_rules = playlist.rules.is_some();
        let limit = self
            .limit
            .as_ref()
            .filter(|limit| has_rules && is_non_empty_array(limit));
        playlist.smart_limit = limit.map(|limit| php_int(&limit["value"]));
        playlist.smart_limit_unit =
            limit.and_then(|limit| limit["unit"].as_str().map(str::to_owned));
        playlist.smart_order = self
            .order
            .as_ref()
            .filter(|_| has_rules)
            .and_then(|order| order.as_str().map(str::to_owned));
    }
}

/// `prohibits:folder_name`, then `exists` among the signed-in user's folders, which a failed
/// `prohibits` skips.
fn folder_id_errors(
    folder_id: &Option<Value>,
    folder_name: &Option<Value>,
    owns_folder: impl Fn(&str) -> bool,
) -> Vec<String> {
    let Some(id) = non_null(folder_id) else {
        return Vec::new();
    };
    if is_filled(folder_id) && is_filled(folder_name) {
        return vec!["The folder id field prohibits folder name from being present.".to_owned()];
    }
    if id.as_str().is_some_and(owns_folder) {
        Vec::new()
    } else {
        vec!["The selected folder id is invalid.".to_owned()]
    }
}

/// `prohibits:folder_id`, `string` and `max:191`, whose errors add up.
fn folder_name_errors(folder_name: &Option<Value>, folder_id: &Option<Value>) -> Vec<String> {
    let Some(name) = non_null(folder_name) else {
        return Vec::new();
    };
    let mut errors = Vec::new();
    if is_filled(folder_name) && is_filled(folder_id) {
        errors.push("The folder name field prohibits folder id from being present.".to_owned());
    }
    if !name.is_string() {
        errors.push("The folder name must be a string.".to_owned());
    }
    if php_size(name) > FOLDER_NAME_MAX {
        errors.push(format!(
            "The folder name may not be greater than {FOLDER_NAME_MAX} characters."
        ));
    }
    errors
}

/// `limit.value`: `required_with:limit`, which stops the other rules when it fails, then
/// `numeric`, `integer`, `min:1` and `max:100000`.
fn limit_value_errors(limit: &Option<Value>) -> Vec<&'static str> {
    let value = limit.as_ref().and_then(|limit| limit.get("value"));
    if !is_filled(&value.cloned()) {
        return if is_filled(limit) {
            vec!["The limit.value field is required when limit is present."]
        } else {
            Vec::new()
        };
    }
    let Some(value) = value else {
        return Vec::new();
    };

    let number = playlists::php_numeric(value);
    let size = number.unwrap_or_else(|| php_size(value) as f64);
    let mut errors = Vec::new();
    if number.is_none() {
        errors.push("The limit.value must be a number.");
    }
    if !string_argument(value).is_some_and(|value| is_php_integer(&value)) {
        errors.push("The limit.value must be an integer.");
    }
    if size < 1.0 {
        errors.push("The limit.value must be at least 1.");
    }
    if size > 100_000.0 {
        errors.push("The limit.value may not be greater than 100000.");
    }
    errors
}

/// `limit.unit`: `required_with:limit`, then a `SmartPlaylistLimitUnit`.
fn limit_unit_error(limit: &Option<Value>) -> Option<&'static str> {
    let unit = limit.as_ref().and_then(|limit| limit.get("unit")).cloned();
    if !is_filled(&unit) {
        return is_filled(limit)
            .then_some("The limit.unit field is required when limit is present.");
    }
    unit.is_some_and(|unit| !is_one_of(&unit, playlists::LIMIT_UNITS))
        .then_some("The selected limit.unit is invalid.")
}

/// `folder_name`'s `max`.
const FOLDER_NAME_MAX: usize = 191;

/// Laravel's `validateRequired()` on input whose blank strings are already `null`.
fn is_filled(value: &Option<Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(fields)) => !fields.is_empty(),
        Some(_) => true,
    }
}

fn non_null(value: &Option<Value>) -> Option<&Value> {
    value.as_ref().filter(|value| !value.is_null())
}

fn is_non_empty_array(value: &Value) -> bool {
    value.as_object().is_some_and(|fields| !fields.is_empty())
}

fn is_one_of(value: &Value, cases: &[&str]) -> bool {
    value.as_str().is_some_and(|value| cases.contains(&value))
}

/// `filter_var($value, FILTER_VALIDATE_INT)` of the value as a string.
fn is_php_integer(value: &str) -> bool {
    let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
    let is_canonical = digits == "0" || !digits.starts_with('0');
    is_canonical && digits.bytes().all(|byte| byte.is_ascii_digit()) && value.parse::<i64>().is_ok()
}

/// A value passed to a `string` parameter without strict types, `None` for a `TypeError`.
fn string_argument(value: &Value) -> Option<String> {
    match value {
        Value::String(string) => Some(string.clone()),
        Value::Number(number) => Some(php_number_string(number)),
        Value::Bool(true) => Some("1".to_owned()),
        Value::Bool(false) => Some(String::new()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

/// `$request->input($field)`, `None` when the field is absent. An array comes as an object.
/// `wrapped_input()` alone answers alike for a scalar and a list of one, and for an empty list,
/// `null` and no input.
fn present_input(request: &Request, field: &str) -> Option<Value> {
    let mut input = wrapped_input(request, field);
    match input_is_array(request, field) {
        Some(true) => Some(Value::Object(input)),
        None if input.is_empty() => None,
        _ => Some(input.remove("0").unwrap_or_default()),
    }
}

/// Whether the field is an array, `None` when it is absent. The body's field wins over the query
/// string's.
fn input_is_array(request: &Request, field: &str) -> Option<bool> {
    let content_type = request.header("content-type").unwrap_or_default();
    let body = request
        .content()
        .map(|bytes| bytes.as_ref())
        .unwrap_or_default();

    let from_body = if content_type.contains("/json") || content_type.contains("+json") {
        serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|input| input.get(field).map(|v| v.is_array() || v.is_object()))
    } else if content_type
        .to_ascii_lowercase()
        .starts_with("application/x-www-form-urlencoded")
    {
        last_field_is_array(&String::from_utf8_lossy(body), field)
    } else {
        None
    };

    from_body.or_else(|| last_field_is_array(request.uri().query().unwrap_or_default(), field))
}

/// Whether the last `field` of URL-encoded input is a `field[…]`, `None` when it has no `field`.
fn last_field_is_array(input: &str, field: &str) -> Option<bool> {
    input.rsplit('&').find_map(|pair| {
        let name = pair.split('=').next().unwrap_or_default();
        let name = name
            .replace("%5B", "[")
            .replace("%5b", "[")
            .replace("%5D", "]")
            .replace("%5d", "]");
        match name.strip_prefix(field)? {
            "" => Some(false),
            rest => (rest.starts_with('[') && rest.contains(']')).then_some(true),
        }
    })
}

/// `Str::after($value, 'base64,')`.
fn image_base64(value: &str) -> &str {
    value
        .split_once("base64,")
        .map_or(value, |(_, encoded)| encoded)
}

/// `base64_decode($encoded, true)`: whitespace is skipped and the padding may be left out, but not
/// be wrong.
fn base64_decode(encoded: &str) -> Option<Vec<u8>> {
    let mut decoded = Vec::with_capacity(encoded.len() / 4 * 3);
    let (mut buffer, mut digits, mut padding) = (0_u32, 0_usize, 0_usize);
    for byte in encoded.bytes() {
        let digit = match byte {
            b' ' | b'\t' | b'\r' | b'\n' => continue,
            b'=' => {
                padding += 1;
                continue;
            }
            _ if padding > 0 => return None,
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(digit);
        digits += 1;
        match digits % 4 {
            2 => decoded.push((buffer >> 4) as u8),
            3 => decoded.push((buffer >> 2) as u8),
            0 => decoded.push(buffer as u8),
            _ => {}
        }
    }
    let is_padded_well = padding == 0 || (padding <= 2 && (digits + padding).is_multiple_of(4));
    (digits % 4 != 1 && is_padded_well).then_some(decoded)
}

/// `ImageStorage::storeOptionalImage()` of a non-empty source: the new cover's file name, `None`
/// to keep the current cover, as when PHP cannot read the image.
///
/// PHP scales the image down and encodes it as AVIF or WebP. No image codec is available here, so
/// the image is stored as it was sent, under the extension of its own format. An SVG, which PHP
/// sanitizes, is never stored: unsanitized, it could carry scripts.
fn store_cover(source: &str, images: &ImagesDisk, profile: &ProfileConfig) -> Option<String> {
    if !source.starts_with("data:") || images.driver != "local" {
        return None;
    }
    let bytes = base64_decode(image_base64(source))?;
    let extension = image_extension(&bytes)?;

    let file_name = format!("{}.{extension}", laravel::str::ulid()).to_lowercase();
    let directory = images_directory(profile);
    let stored = std::fs::create_dir_all(&directory)
        .and_then(|()| std::fs::write(directory.join(&file_name), bytes));
    if let Err(error) = stored {
        laravel::report(error);
        return None;
    }
    Some(file_name)
}

/// The extension of the image formats PHP's GD reads, by their signature.
fn image_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(b"\xFF\xD8\xFF") {
        Some("jpg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("webp")
    } else if matches!(bytes.get(4..12), Some(b"ftypavif" | b"ftypavis")) {
        Some("avif")
    } else if bytes.starts_with(b"BM") {
        Some("bmp")
    } else {
        None
    }
}

/// The root of the `images` disk's `local` driver.
fn images_directory(profile: &ProfileConfig) -> PathBuf {
    laravel::config()
        .app
        .public_path(profile.image_storage_dir.trim_start_matches('/'))
}

fn audit_context(request: &Request, user_id: i64) -> AuditContext {
    AuditContext {
        user_id: Some(user_id),
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    }
}

/// Laravel's `ValidationException` rendered as JSON.
fn validation_failed(errors: FieldErrors) -> Response {
    let mut messages = errors.iter().flat_map(|(_, messages)| messages);
    let first = messages.next().cloned().unwrap_or_default();
    let message = match messages.count() {
        0 => first,
        1 => format!("{first} (and 1 more error)"),
        others => format!("{first} (and {others} more errors)"),
    };

    let errors = errors
        .into_iter()
        .map(|(field, messages)| (field.to_owned(), Value::from(messages)))
        .collect();
    let body = Map::from_iter([
        ("message".to_owned(), Value::from(message)),
        ("errors".to_owned(), Value::Object(errors)),
    ]);
    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &Value::Object(body))
}

/// Laravel's non-debug JSON for an unexpected exception.
fn server_error() -> Response {
    exception_response(StatusCode::INTERNAL_SERVER_ERROR, "Server Error")
}

/// The driver of `config('filesystems.disks.images')`.
#[derive(Clone, Section)]
pub struct ImagesDisk {
    #[env("IMAGE_STORAGE_DRIVER", default = "local")]
    pub driver: String,
}

/// `PlaylistObserver::deleted()`: removes the cover from the `images` disk. Only the `local`
/// driver is supported.
fn delete_cover(cover: &str, images: &ImagesDisk, profile: &ProfileConfig) {
    let file_name = Path::new(cover.trim_start_matches('/'));
    let stays_on_disk = file_name
        .components()
        .all(|component| matches!(component, Component::Normal(_)));
    if images.driver != "local" || !php_truthy_str(cover) || !stays_on_disk {
        return;
    }

    let path = images_directory(profile).join(file_name);
    // PHP wraps this in `rescue(..., report: false)`: a cover that cannot be removed never fails
    // the request.
    let _ = std::fs::remove_file(path);
}

/// Laravel's non-debug exception JSON: `JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES |
/// JSON_UNESCAPED_UNICODE`, which `futago_laravel::json_api::model_not_found`'s compact body
/// does not match byte for byte.
fn exception_response(status: StatusCode, message: &str) -> Response {
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    (status, body).with_header("content-type", "application/json")
}

/// `PlaylistResource::toArray()` outside the embed route. `PlaylistPolicy::edit` and `delete`
/// both reduce to `ownedBy($user)`.
fn playlist_resource(
    playlist: Playlist,
    owner: Owner,
    folder_id: Option<String>,
    user_id: i64,
    koel: &KoelGlobals,
    profile: &ProfileConfig,
) -> laravel::Result<Value> {
    let rule_groups = playlist.rule_groups();
    let is_smart = Playlist::is_smart(rule_groups.as_ref());
    let limit = playlist.smart_playlist_limit()?;
    let order = playlist.smart_order()?;
    let cover = playlist
        .cover
        .as_deref()
        .filter(|cover| !cover.is_empty() && *cover != "0")
        .map(|cover| image_storage_url(cover, koel, profile));
    let owned_by_user = owner.id == user_id;

    let mut permissions = Map::new();
    permissions.insert("edit".to_owned(), Value::Bool(owned_by_user));
    permissions.insert("delete".to_owned(), Value::Bool(owned_by_user));

    let mut fields = Map::new();
    for (key, value) in [
        ("type", Value::from("playlists")),
        ("id", Value::from(playlist.id)),
        ("name", Value::from(playlist.name)),
        ("description", Value::from(playlist.description)),
        ("folder_id", Value::from(folder_id)),
        ("user_id", Value::from(owner.public_id.clone())),
        ("owner_id", Value::from(owner.public_id)),
        ("is_smart", Value::Bool(is_smart)),
        ("is_collaborative", Value::Bool(false)),
        ("rules", rule_groups.unwrap_or(Value::Null)),
        ("limit", limit),
        ("order", order),
        ("cover", Value::from(cover)),
        ("created_at", json_date(playlist.created_at)),
        ("permissions", Value::Object(permissions)),
    ] {
        fields.insert(key.to_owned(), value);
    }
    Ok(Value::Object(fields))
}

/// `image_storage_url()`: the images disk's URL when one is set, as its local adapter joins it,
/// otherwise `static_url()` of the image storage directory.
fn image_storage_url(file_name: &str, koel: &KoelGlobals, profile: &ProfileConfig) -> String {
    match profile
        .image_storage_url
        .as_deref()
        .filter(|url| php_truthy_str(url))
    {
        Some(url) => format!(
            "{}/{}",
            url.trim_end_matches('/'),
            file_name.trim_start_matches('/')
        ),
        None => static_url(
            &koel.cdn_url,
            &format!("{}/{file_name}", profile.image_storage_dir),
        ),
    }
}

/// Koel's `static_url()`: the CDN when one is set, otherwise `asset()`.
fn static_url(cdn_url: &str, name: &str) -> String {
    let cdn_url = cdn_url.trim_matches(|character| character == '/' || character == ' ');
    if cdn_url.is_empty() {
        laravel::url::to(name)
    } else {
        format!("{cdn_url}/{}", name.trim_start_matches('/').trim())
    }
}
