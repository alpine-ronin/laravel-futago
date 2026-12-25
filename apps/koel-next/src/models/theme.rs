use futago_laravel::cast::php_number_string;
use laravel::db;
use serde_json::{Map, Value};

use super::playlist::php_numeric;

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

/// The columns `ThemeResource` reads.
#[derive(db::FromRow)]
pub struct Theme {
    pub id: String,
    pub name: String,
    pub thumbnail: Option<String>,
    properties: String,
}

/// `ThemeProperties`.
pub struct ThemeProperties {
    pub fg_color: String,
    pub bg_color: String,
    pub bg_image: String,
    pub highlight_color: String,
    pub font_family: String,
    pub font_size: f64,
}

impl Theme {
    /// `ThemePropertiesCast::get()`: the empty properties when the stored ones are unreadable.
    pub fn properties(&self) -> ThemeProperties {
        self.stored_properties().unwrap_or(ThemeProperties {
            fg_color: String::new(),
            bg_color: String::new(),
            bg_image: String::new(),
            highlight_color: String::new(),
            font_family: String::new(),
            font_size: 13.0,
        })
    }

    fn stored_properties(&self) -> Option<ThemeProperties> {
        let stored: Map<String, Value> = serde_json::from_str(&self.properties).ok()?;
        let string = |key: &str| match stored.get(key) {
            None | Some(Value::Null) => Some(String::new()),
            Some(Value::String(string)) => Some(string.clone()),
            Some(Value::Number(number)) => Some(php_number_string(number)),
            Some(Value::Bool(flag)) => Some(if *flag { "1" } else { "" }.to_owned()),
            Some(_) => None,
        };

        Some(ThemeProperties {
            fg_color: string("--color-fg")?,
            bg_color: string("--color-bg")?,
            bg_image: string("--bg-image")?,
            highlight_color: string("--color-highlight")?,
            font_family: string("--font-family")?,
            font_size: match stored.get("--font-size") {
                None | Some(Value::Null) => 13.0,
                Some(Value::Bool(flag)) => f64::from(*flag),
                Some(size) => php_numeric(size)?,
            },
        })
    }
}

/// `ThemeRepository::findUserThemeById()`.
pub async fn find_of_user(id: &str, user_id: i64) -> laravel::Result<Option<Theme>> {
    db::query!(
        "SELECT id, name, thumbnail, properties FROM themes \
         WHERE user_id = {user_id} AND id = {id} LIMIT 1"
    )
    .select_one_as::<Theme>()
    .await
}

/// `Str::isUlid()`.
pub(super) fn is_ulid(value: &str) -> bool {
    value.len() == 26
        && value.as_bytes()[0] <= b'7'
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                && !matches!(byte.to_ascii_uppercase(), b'I' | b'L' | b'O' | b'U')
        })
}
