use std::fmt::Write as _;

use futago_laravel::cast::{php_float_string, php_int, php_string_to_int};
use laravel::config::Section;
use laravel::db;
use laravel::http::StatusCode;
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::remote::KoelGlobals;
use crate::http::guards;

/// `Relation::getMorphClass()` of `App\Models\User`, which Koel's morph map leaves out.
const USER_MORPH_TYPE: &str = "App\\Models\\User";

/// The role `HasUserAttributes::role()` falls back to.
const DEFAULT_ROLE: &str = "user";

/// The settings `UserResource` reads besides those of `window.KOEL`.
#[derive(Clone, Section)]
pub struct ProfileConfig {
    /// `config('koel.image_storage_dir')`.
    #[env("IMAGE_STORAGE_DIR", default = "storage/images")]
    pub image_storage_dir: String,
    /// `config('filesystems.disks.images.url')`.
    #[env("IMAGE_STORAGE_URL")]
    pub image_storage_url: Option<String>,
    #[env("TRANSCODE_BIT_RATE")]
    pub transcode_bit_rate: Option<String>,
    #[env("OUTPUT_BIT_RATE")]
    pub output_bit_rate: Option<String>,
}

impl ProfileConfig {
    /// `(int) config('koel.streaming.bitrate')`: `env('TRANSCODE_BIT_RATE') ?: env('OUTPUT_BIT_RATE', 128)`.
    fn streaming_bitrate(&self) -> i64 {
        match (&self.transcode_bit_rate, &self.output_bit_rate) {
            (Some(bitrate), _) if php_truthy_str(bitrate) => php_string_to_int(bitrate),
            (_, Some(bitrate)) => php_string_to_int(bitrate),
            (_, None) => 128,
        }
    }
}

#[derive(db::FromRow)]
struct User {
    name: String,
    email: String,
    avatar: Option<String>,
    preferences: Option<String>,
    invitation_token: Option<String>,
    sso_provider: Option<String>,
    sso_id: Option<String>,
    public_id: Option<String>,
    subsonic_api_key: Option<String>,
    password: Option<String>,
    two_factor: bool,
}

/// `ProfileController::show`: `UserResource::make($this->user)` for the signed-in user, behind
/// `auth`. The resource always describes the current user, so every conditional field is present
/// and `UserPolicy` refuses `update` and `destroy` on oneself.
pub async fn show(
    koel: Section<KoelGlobals>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };
    let Some(user) = db::query!(
        "SELECT name, email, avatar, preferences, invitation_token, sso_provider, sso_id, \
         public_id, subsonic_api_key, password, two_factor_confirmed_at IS NOT NULL AS two_factor \
         FROM users WHERE id = {user_id}"
    )
    .select_one_as::<User>()
    .await?
    else {
        return Ok(unauthenticated());
    };

    let preferences = preferences(user.preferences.as_deref(), profile.streaming_bitrate())?;
    let role = role(user_id).await?;
    let abilities = abilities(user_id).await?;
    let subsonic_api_key = match &user.subsonic_api_key {
        Some(encrypted) => Some(laravel::crypt::decrypt_string(encrypted)?),
        None => None,
    };

    let resource = UserResource {
        avatar: avatar(user.avatar.as_deref(), &user.email, &koel, &profile),
        is_prospect: user.invitation_token.as_deref().is_some_and(php_truthy_str),
        has_password: user.password.as_deref().is_some_and(php_truthy_str),
        id: user.public_id,
        name: user.name,
        email: user.email,
        preferences,
        sso_provider: user.sso_provider,
        sso_id: user.sso_id,
        role,
        abilities,
        subsonic_api_key,
        two_factor: user.two_factor,
    };

    Ok((StatusCode::OK, php_json_encode(&resource.into_json()))
        .with_header("content-type", "application/json"))
}

/// `UserResource::toArray()` for the signed-in user.
struct UserResource {
    id: Option<String>,
    name: String,
    email: String,
    avatar: String,
    preferences: Map<String, Value>,
    is_prospect: bool,
    sso_provider: Option<String>,
    sso_id: Option<String>,
    role: String,
    abilities: Vec<String>,
    subsonic_api_key: Option<String>,
    two_factor: bool,
    has_password: bool,
}

impl UserResource {
    /// The resource's fields in PHP's order. `UserPolicy` refuses `update` and `destroy` on
    /// oneself, so both permissions are false.
    fn into_json(self) -> Value {
        let mut permissions = Map::new();
        permissions.insert("edit".to_owned(), Value::Bool(false));
        permissions.insert("delete".to_owned(), Value::Bool(false));

        let is_admin = self.role == "admin";
        let mut fields = Map::new();
        for (key, value) in [
            ("type", Value::from("users")),
            ("id", Value::from(self.id)),
            ("name", Value::from(self.name)),
            ("email", Value::from(self.email)),
            ("avatar", Value::from(self.avatar)),
            ("preferences", Value::Object(self.preferences)),
            ("is_prospect", Value::Bool(self.is_prospect)),
            ("sso_provider", Value::from(self.sso_provider)),
            ("sso_id", Value::from(self.sso_id)),
            ("is_admin", Value::Bool(is_admin)),
            ("role", Value::from(self.role)),
            ("abilities", Value::from(self.abilities)),
            ("subsonic_api_key", Value::from(self.subsonic_api_key)),
            ("two_factor", Value::Bool(self.two_factor)),
            ("has_password", Value::Bool(self.has_password)),
            ("permissions", Value::Object(permissions)),
        ] {
            fields.insert(key.to_owned(), value);
        }
        Value::Object(fields)
    }
}

/// Koel's `Handler` answer to a guest on an `auth` route.
fn unauthenticated() -> Response {
    (StatusCode::UNAUTHORIZED, r#"{"error":"Unauthenticated."}"#)
        .with_header("content-type", "application/json")
}

/// `HasUserAttributes::role()`: the user's sole Spatie role as `App\Enums\Acl\Role`, `user` when it
/// has none or an unknown one. `sole()` fails on several roles.
async fn role(user_id: i64) -> laravel::Result<String> {
    let names = db::query!(
        "SELECT roles.name FROM roles \
         JOIN model_has_roles ON model_has_roles.role_id = roles.id \
         WHERE model_has_roles.model_type = {USER_MORPH_TYPE} AND model_has_roles.model_id = {user_id}"
    )
    .select_as::<String>()
    .await?;

    match names.as_slice() {
        [name] if ["admin", "manager", DEFAULT_ROLE, "guest"].contains(&name.as_str()) => {
            Ok(name.clone())
        }
        [] | [_] => Ok(DEFAULT_ROLE.to_owned()),
        _ => Err(laravel::Error::msg(format!(
            "{} items were found.",
            names.len()
        ))),
    }
}

/// `getPermissionsViaRoles()->pluck('name')`: the permissions of the user's roles, sorted as
/// models, which compares their attributes from `id` on.
async fn abilities(user_id: i64) -> laravel::Result<Vec<String>> {
    db::query!(
        "SELECT permissions.name FROM permissions \
         JOIN role_has_permissions ON role_has_permissions.permission_id = permissions.id \
         JOIN model_has_roles ON model_has_roles.role_id = role_has_permissions.role_id \
         WHERE model_has_roles.model_type = {USER_MORPH_TYPE} AND model_has_roles.model_id = {user_id} \
         ORDER BY permissions.id"
    )
    .select_as::<String>()
    .await
}

/// `avatar_or_gravatar()` as a user resource's `avatar` field.
pub(super) fn avatar_field(
    stored: Option<&str>,
    email: &str,
    koel: &KoelGlobals,
    profile: &ProfileConfig,
) -> Value {
    Value::from(avatar(stored, email, koel, profile))
}

/// `avatar_or_gravatar()`.
fn avatar(
    stored: Option<&str>,
    email: &str,
    koel: &KoelGlobals,
    profile: &ProfileConfig,
) -> String {
    match stored.filter(|avatar| php_truthy_str(avatar)) {
        None => gravatar(email, koel),
        Some(avatar) if avatar.starts_with("http://") || avatar.starts_with("https://") => {
            avatar.to_owned()
        }
        Some(avatar) => image_storage_url(avatar, koel, profile),
    }
}

/// `gravatar($email)` with its default size of 192.
fn gravatar(email: &str, koel: &KoelGlobals) -> String {
    let email = email
        .trim_matches([' ', '\t', '\n', '\r', '\0', '\u{b}'])
        .to_lowercase();
    format!(
        "{}/{}?s=192&d={}",
        koel.gravatar_url,
        sha256_hex(email.as_bytes()),
        url_encode(&koel.gravatar_default)
    )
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

/// PHP's `urlencode()`: `A-Z a-z 0-9 - _ .` stay, a space becomes `+`, the rest is `%XX`.
fn url_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.') {
            encoded.push(char::from(byte));
        } else if byte == b' ' {
            encoded.push('+');
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// How `UserPreferences` normalises each stored preference, its key in output order (the
/// alphabetical order `glob()` discovers the preference classes in).
enum Kind {
    Boolean(bool),
    /// Kept as stored, then asserted one of the values.
    OneOf(&'static str, &'static [&'static str]),
    /// `ActiveExtraPanelTabPreference`: `null` by default.
    PanelTab,
    ViewMode,
    SortOrder,
    CrossfadeDuration,
    LyricsZoomLevel,
    Volume,
    PlaybackSpeed,
    TranscodeQuality,
    /// Kept as stored, with this default.
    Raw(Option<&'static str>),
    HomeBlocksOrder,
    CurrentEqualizerPreset,
    EqualizerPresets,
}

const ALBUM_SORT_FIELDS: &[&str] = &[
    "name",
    "artist_name",
    "year",
    "created_at",
    "length",
    "rating",
    "favorite",
];
const ARTIST_SORT_FIELDS: &[&str] = &["name", "created_at", "rating", "favorite"];
const GENRE_SORT_FIELDS: &[&str] = &["name", "song_count"];
const PODCAST_SORT_FIELDS: &[&str] = &["title", "last_played_at", "subscribed_at", "author"];
const RADIO_STATION_SORT_FIELDS: &[&str] = &["name", "created_at", "favorite"];
const REPEAT_MODES: &[&str] = &["NO_REPEAT", "REPEAT_ALL", "REPEAT_ONE"];

const PREFERENCES: &[(&str, Kind)] = &[
    ("active_extra_panel_tab", Kind::PanelTab),
    ("albums_favorites_only", Kind::Boolean(false)),
    ("albums_sort_field", Kind::OneOf("name", ALBUM_SORT_FIELDS)),
    ("albums_sort_order", Kind::SortOrder),
    ("albums_view_mode", Kind::ViewMode),
    ("artists_favorites_only", Kind::Boolean(false)),
    (
        "artists_sort_field",
        Kind::OneOf("name", ARTIST_SORT_FIELDS),
    ),
    ("artists_sort_order", Kind::SortOrder),
    ("artists_view_mode", Kind::ViewMode),
    ("confirm_before_closing", Kind::Boolean(false)),
    ("continuous_playback", Kind::Boolean(false)),
    ("crossfade_duration", Kind::CrossfadeDuration),
    ("current_equalizer_preset", Kind::CurrentEqualizerPreset),
    ("detect_duplicate_uploads", Kind::Boolean(true)),
    ("equalizer_presets", Kind::EqualizerPresets),
    ("genres_sort_field", Kind::OneOf("name", GENRE_SORT_FIELDS)),
    ("genres_sort_order", Kind::SortOrder),
    ("home_blocks_order", Kind::HomeBlocksOrder),
    ("include_public_media", Kind::Boolean(true)),
    ("lastfm_session_key", Kind::Raw(None)),
    ("listenbrainz_token", Kind::Raw(None)),
    ("lyrics_zoom_level", Kind::LyricsZoomLevel),
    ("make_uploads_public", Kind::Boolean(false)),
    ("music_playback_speed", Kind::PlaybackSpeed),
    ("normalize_volume", Kind::Boolean(true)),
    ("podcast_playback_speed", Kind::PlaybackSpeed),
    ("podcasts_favorites_only", Kind::Boolean(false)),
    (
        "podcasts_sort_field",
        Kind::OneOf("title", PODCAST_SORT_FIELDS),
    ),
    ("podcasts_sort_order", Kind::SortOrder),
    ("radio_stations_favorites_only", Kind::Boolean(false)),
    (
        "radio_stations_sort_field",
        Kind::OneOf("name", RADIO_STATION_SORT_FIELDS),
    ),
    ("radio_stations_sort_order", Kind::SortOrder),
    ("radio_stations_view_mode", Kind::ViewMode),
    ("repeat_mode", Kind::OneOf("NO_REPEAT", REPEAT_MODES)),
    ("show_album_art_overlay", Kind::Boolean(true)),
    ("show_now_playing_notification", Kind::Boolean(true)),
    ("show_waveform", Kind::Boolean(true)),
    ("stream_lossless_when_supported", Kind::Boolean(true)),
    ("support_bar_no_bugging", Kind::Boolean(false)),
    ("theme", Kind::Raw(Some("classic"))),
    ("transcode_on_mobile", Kind::Boolean(true)),
    ("transcode_quality", Kind::TranscodeQuality),
    ("visualizer", Kind::Raw(Some("default"))),
    ("volume", Kind::Volume),
];

/// The preferences `UserPreferencesCast` decrypts.
const ENCRYPTED_PREFERENCES: &[&str] = &["lastfm_session_key", "listenbrainz_token"];

/// `UserPreferencesCast::get()` then `UserPreferences::toArray()`.
fn preferences(
    stored: Option<&str>,
    streaming_bitrate: i64,
) -> laravel::Result<Map<String, Value>> {
    let decoded = stored
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or(Value::Null);
    let mut data = match decoded {
        Value::Object(data) => data,
        Value::Array(_) => Map::new(),
        scalar if php_truthy(&scalar) => {
            return Err(laravel::Error::msg(
                "UserPreferences::fromArray(): Argument #1 ($data) must be of type array",
            ));
        }
        _ => Map::new(),
    };

    for key in ENCRYPTED_PREFERENCES {
        if let Some(Value::String(encrypted)) = data.get(*key) {
            let decrypted =
                laravel::crypt::decrypt_string(encrypted).map_or(Value::Null, Value::String);
            data.insert((*key).to_owned(), decrypted);
        }
    }

    let mut preferences = Map::new();
    for (key, kind) in PREFERENCES {
        let stored = match data.get(*key) {
            Some(value) => Some(value),
            None if *key == "current_equalizer_preset" => data.get("equalizer"),
            None => None,
        };
        let value = match stored {
            None | Some(Value::Null) => default_value(kind, streaming_bitrate),
            Some(value) => cast(kind, value)?,
        };
        preferences.insert((*key).to_owned(), value);
    }
    Ok(preferences)
}

fn default_value(kind: &Kind, streaming_bitrate: i64) -> Value {
    match kind {
        Kind::Boolean(default) => Value::Bool(*default),
        Kind::OneOf(default, _) => Value::from(*default),
        Kind::PanelTab => Value::Null,
        Kind::ViewMode => Value::from("grid"),
        Kind::SortOrder => Value::from("asc"),
        Kind::CrossfadeDuration => Value::from(0),
        Kind::LyricsZoomLevel => Value::from(1),
        Kind::Volume => Value::from(7.0),
        Kind::PlaybackSpeed => Value::from(1.0),
        Kind::TranscodeQuality => Value::from(streaming_bitrate),
        Kind::Raw(default) => default.map_or(Value::Null, Value::from),
        Kind::HomeBlocksOrder | Kind::EqualizerPresets => Value::Array(Vec::new()),
        Kind::CurrentEqualizerPreset => EqualizerPreset {
            id: None,
            name: Some(Value::from("Default")),
            preamp: 0.0,
            gains: vec![0.0; 10],
        }
        .into_json(),
    }
}

/// Each preference's `cast()`, then its `assert()`, which fails the request as PHP's
/// `InvalidArgumentException` does.
fn cast(kind: &Kind, value: &Value) -> laravel::Result<Value> {
    let invalid = || laravel::Error::msg(format!("Invalid preference value: {value}"));
    let one_of = |value: Value, allowed: &[&str]| match value.as_str() {
        Some(found) if allowed.contains(&found) => Ok(value),
        _ => Err(invalid()),
    };

    match kind {
        Kind::Boolean(_) => Ok(Value::Bool(filter_validate_boolean(value))),
        Kind::OneOf(_, allowed) => one_of(value.clone(), allowed),
        Kind::PanelTab => one_of(value.clone(), &["Lyrics", "Artist", "Album", "YouTube"]),
        Kind::ViewMode => {
            let value = match value.as_str() {
                Some("thumbnails") => Value::from("grid"),
                Some("list") => Value::from("table"),
                _ => value.clone(),
            };
            one_of(value, &["grid", "table"])
        }
        Kind::SortOrder => one_of(
            Value::from(php_string(value).ok_or_else(invalid)?.to_ascii_lowercase()),
            &["asc", "desc"],
        ),
        Kind::CrossfadeDuration => {
            let duration = php_int(value);
            if (0..=15).contains(&duration) {
                Ok(Value::from(duration))
            } else {
                Err(invalid())
            }
        }
        Kind::LyricsZoomLevel => Ok(Value::from(php_int(value))),
        Kind::Volume => Ok(Value::from(php_float(value))),
        Kind::PlaybackSpeed => {
            let speed = php_float(value);
            if [0.75, 1.0, 1.25, 1.5, 1.75, 2.0].contains(&speed) {
                Ok(Value::from(speed))
            } else {
                Err(invalid())
            }
        }
        Kind::TranscodeQuality => {
            let quality = php_int(value);
            let allowed = [64, 96, 128, 192, 256, 320].contains(&quality);
            Ok(Value::from(if allowed { quality } else { 128 }))
        }
        Kind::Raw(_) => Ok(value.clone()),
        Kind::HomeBlocksOrder => Ok(Value::Array(
            php_array_values(value)
                .into_iter()
                .filter(|item| item.is_string())
                .cloned()
                .collect(),
        )),
        Kind::CurrentEqualizerPreset => {
            Ok(equalizer_preset(value).unwrap_or_else(|| default_value(kind, 0)))
        }
        Kind::EqualizerPresets => Ok(Value::Array(
            php_array_values(value)
                .into_iter()
                .filter_map(equalizer_preset)
                .filter(|preset| !preset["id"].is_null() && !preset["name"].is_null())
                .collect(),
        )),
    }
}

/// `EqualizerPreset::tryFromArray()->toArray()`.
fn equalizer_preset(data: &Value) -> Option<Value> {
    let Value::Object(data) = data else {
        return None;
    };
    let field = |key: &str| data.get(key).filter(|value| !value.is_null());

    let id = field("id");
    if id.is_some_and(|id| id.as_str().is_none_or(str::is_empty)) {
        return None;
    }
    let name = field("name");
    if name.is_some_and(|name| {
        name.as_str().is_none_or(|name| {
            name.trim_matches([' ', '\t', '\n', '\r', '\0', '\u{b}'])
                .is_empty()
        })
    }) {
        return None;
    }
    let preamp = field("preamp").filter(|preamp| is_numeric(preamp))?;
    let gains = field("gains").filter(|gains| gains.is_array() || gains.is_object())?;
    let gains = php_array_values(gains);
    if gains.len() != 10 || !gains.iter().all(|gain| is_numeric(gain)) {
        return None;
    }

    Some(
        EqualizerPreset {
            id: id.cloned(),
            name: name.cloned(),
            preamp: php_float(preamp),
            gains: gains.into_iter().map(php_float).collect(),
        }
        .into_json(),
    )
}

/// `EqualizerPreset::toArray()`.
struct EqualizerPreset {
    id: Option<Value>,
    name: Option<Value>,
    preamp: f64,
    gains: Vec<f64>,
}

impl EqualizerPreset {
    fn into_json(self) -> Value {
        let mut fields = Map::new();
        fields.insert("id".to_owned(), self.id.unwrap_or(Value::Null));
        fields.insert("name".to_owned(), self.name.unwrap_or(Value::Null));
        fields.insert("preamp".to_owned(), Value::from(self.preamp));
        fields.insert("gains".to_owned(), Value::from(self.gains));
        Value::Object(fields)
    }
}

/// The values of a PHP array decoded from JSON, empty for anything else.
fn php_array_values(value: &Value) -> Vec<&Value> {
    match value {
        Value::Array(items) => items.iter().collect(),
        Value::Object(map) => map.values().collect(),
        _ => Vec::new(),
    }
}

/// `filter_var($value, FILTER_VALIDATE_BOOLEAN)`.
fn filter_validate_boolean(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::Number(_) | Value::String(_) => php_string(value).is_some_and(|string| {
            let string = string.trim_matches([' ', '\t', '\n', '\r', '\u{b}', '\0']);
            ["1", "true", "on", "yes"].contains(&string.to_ascii_lowercase().as_str())
        }),
        _ => false,
    }
}

/// `(string) $value`, `None` for an array, which PHP refuses to convert.
fn php_string(value: &Value) -> Option<String> {
    match value {
        Value::Null => Some(String::new()),
        Value::Bool(flag) => Some(if *flag { "1" } else { "" }.to_owned()),
        Value::Number(number) => Some(match number.as_i64() {
            Some(integer) => integer.to_string(),
            None => php_float_string(number.as_f64().unwrap_or_default()),
        }),
        Value::String(string) => Some(string.clone()),
        Value::Array(_) | Value::Object(_) => None,
    }
}

/// `(float) $value`.
fn php_float(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::Number(number) => number.as_f64().unwrap_or_default(),
        Value::String(string) => {
            let trimmed = string.trim_start_matches(PHP_WHITESPACE);
            trimmed[..numeric_prefix(trimmed)]
                .parse()
                .unwrap_or_default()
        }
        Value::Array(items) => f64::from(u8::from(!items.is_empty())),
        Value::Object(map) => f64::from(u8::from(!map.is_empty())),
    }
}

/// `is_numeric($value)`.
fn is_numeric(value: &Value) -> bool {
    match value {
        Value::Number(_) => true,
        Value::String(string) => {
            let trimmed = string.trim_start_matches(PHP_WHITESPACE);
            let end = numeric_prefix(trimmed);
            end > 0 && trimmed[end..].trim_start_matches(PHP_WHITESPACE).is_empty()
        }
        _ => false,
    }
}

const PHP_WHITESPACE: [char; 6] = [' ', '\t', '\n', '\r', '\u{b}', '\u{c}'];

/// The length of a string's leading PHP number: a sign, digits with an optional fraction, and an
/// optional exponent. `0` when it starts with none.
fn numeric_prefix(string: &str) -> usize {
    let bytes = string.as_bytes();
    let digits_from = |start: usize| {
        start
            + bytes[start.min(bytes.len())..]
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count()
    };

    let start = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let mut end = digits_from(start);
    let mut has_digits = end > start;
    if bytes.get(end) == Some(&b'.') {
        let fraction_end = digits_from(end + 1);
        if has_digits || fraction_end > end + 1 {
            has_digits = true;
            end = fraction_end;
        }
    }
    if !has_digits {
        return 0;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let exponent_end = digits_from(end + 1 + sign);
        if exponent_end > end + 1 + sign {
            end = exponent_end;
        }
    }
    end
}

/// PHP's `(bool)` on a decoded JSON scalar.
fn php_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(string) => php_truthy_str(string),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// PHP's `(bool)` on a string: false only for `""` and `"0"`.
pub(super) fn php_truthy_str(string: &str) -> bool {
    !string.is_empty() && string != "0"
}

/// Laravel's `JsonResponse` of `value` with `status`, encoded as `php_json_encode` does.
pub(super) fn php_json_response(status: StatusCode, value: &Value) -> Response {
    (status, php_json_encode(value)).with_header("content-type", "application/json")
}

/// `json_encode($data)` with Laravel's default `JsonResponse` options: slashes escaped, other
/// than ASCII written as `\uXXXX`, and floats without a zero fraction.
fn php_json_encode(value: &Value) -> String {
    let mut out = String::new();
    write_json(&mut out, value);
    out
}

fn write_json(out: &mut String, value: &Value) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => match number.as_i64() {
            Some(integer) => {
                let _ = write!(out, "{integer}");
            }
            None => out.push_str(&php_json_float(number.as_f64().unwrap_or_default())),
        },
        Value::String(string) => write_json_string(out, string),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json(out, item);
            }
            out.push(']');
        }
        Value::Object(fields) => {
            out.push('{');
            for (index, (key, item)) in fields.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json_string(out, key);
                out.push(':');
                write_json(out, item);
            }
            out.push('}');
        }
    }
}

/// A float as `json_encode` writes it with `serialize_precision = -1`: the shortest digits that
/// read back, in exponent form below `1.0e-4` or from `1.0e+17`.
fn php_json_float(value: f64) -> String {
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or_default();
    if (-4..17).contains(&exponent) {
        return format!("{value}");
    }
    let fraction = if mantissa.contains('.') { "" } else { ".0" };
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("{mantissa}{fraction}e{sign}{}", exponent.abs())
}

fn write_json_string(out: &mut String, string: &str) {
    out.push('"');
    for character in string.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '/' => out.push_str("\\/"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ' '..='\u{7f}' => out.push(character),
            _ => {
                let mut units = [0u16; 2];
                for unit in character.encode_utf16(&mut units) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
}

/// `hash('sha256', $data)`: no dependency of the app exposes SHA-256.
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());

    for block in message.as_chunks::<64>().0 {
        let mut words = [0u32; 64];
        for (word, bytes) in words.iter_mut().zip(block.as_chunks::<4>().0) {
            *word = u32::from_be_bytes(*bytes);
        }
        for index in 16..64 {
            let s0 = words[index - 15].rotate_right(7)
                ^ words[index - 15].rotate_right(18)
                ^ (words[index - 15] >> 3);
            let s1 = words[index - 2].rotate_right(17)
                ^ words[index - 2].rotate_right(19)
                ^ (words[index - 2] >> 10);
            words[index] = words[index - 16]
                .wrapping_add(s0)
                .wrapping_add(words[index - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for (round, word) in K.iter().zip(words) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choice = (e & f) ^ (!e & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(choice)
                .wrapping_add(*round)
                .wrapping_add(word);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(majority);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (value, added) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *value = value.wrapping_add(added);
        }
    }

    state
        .iter()
        .fold(String::with_capacity(64), |mut hex, word| {
            let _ = write!(hex, "{word:08x}");
            hex
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_known_digests() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn floats_encode_like_php_json() {
        for (value, expected) in [
            (7.0, "7"),
            (1.25, "1.25"),
            (-0.0, "-0"),
            (0.0001, "0.0001"),
            (0.00001, "1.0e-5"),
            (1e17, "1.0e+17"),
            (1.5e20, "1.5e+20"),
            (1e16, "10000000000000000"),
        ] {
            assert_eq!(php_json_float(value), expected, "{value}");
        }
    }

    #[test]
    fn stored_preferences_are_cast_like_php() {
        let stored = r#"{"albums_view_mode":"thumbnails","albums_sort_order":"DESC","volume":"5.5",
            "transcode_quality":"100","equalizer":{"id":"a","name":"Rock","preamp":"1","gains":[1,2,3,4,5,6,7,8,9,"10"]},
            "home_blocks_order":["a",1,"b"],"show_waveform":"off","lyrics_zoom_level":"3"}"#;
        let preferences = preferences(Some(stored), 128).unwrap();

        assert_eq!(preferences["albums_view_mode"], "grid");
        assert_eq!(preferences["albums_sort_order"], "desc");
        assert_eq!(preferences["volume"], 5.5);
        assert_eq!(preferences["transcode_quality"], 128);
        assert_eq!(
            preferences["home_blocks_order"],
            Value::from(vec!["a", "b"])
        );
        assert_eq!(preferences["show_waveform"], false);
        assert_eq!(preferences["lyrics_zoom_level"], 3);
        assert_eq!(
            php_json_encode(&preferences["current_equalizer_preset"]),
            r#"{"id":"a","name":"Rock","preamp":1,"gains":[1,2,3,4,5,6,7,8,9,10]}"#
        );
    }

    #[test]
    fn invalid_stored_preferences_fail_like_phps_assertions() {
        assert!(preferences(Some(r#"{"repeat_mode":"SHUFFLE"}"#), 128).is_err());
        assert!(preferences(Some(r#"{"crossfade_duration":16}"#), 128).is_err());
        assert!(preferences(Some(r#""text""#), 128).is_err());
        assert!(preferences(Some("not json"), 128).is_ok());
    }
}
