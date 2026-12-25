use laravel::db;
use serde_json::{Map, Value};

use super::user::{AuditContext, php_json_encode};

/// The class name `audits` stores: Koel's morph map leaves `Setting` out.
const MORPH_TYPE: &str = "App\\Models\\Setting";
/// The class name `audits` stores for the signed-in user.
const USER_MORPH_TYPE: &str = "App\\Models\\User";

const AI: &str = "ai";
const BRANDING: &str = "branding";
const YOUTUBE_API_KEY: &str = "youtube_api_key";

/// What `App\Values\AiSettings` holds that an update reads.
#[derive(Default)]
pub struct AiSettings {
    pub provider: Option<String>,
    pub api_key: Option<String>,
}

/// The images of `App\Values\Branding`.
pub struct Branding {
    pub logo: Option<String>,
    pub cover: Option<String>,
}

#[derive(db::FromRow)]
struct Setting {
    id: i64,
    value: String,
}

/// `YouTubeService::updateApiKey()`: stores the key encrypted, or an empty string to remove it.
pub async fn update_youtube_api_key(
    organization_id: &str,
    api_key: Option<&str>,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let value = match api_key {
        Some(api_key) => laravel::crypt::encrypt_string(api_key)?,
        None => String::new(),
    };

    set(YOUTUBE_API_KEY, &Value::from(value), organization_id, audit).await
}

/// `SettingService::getAiSettings()`: a key that can't be decrypted is missing.
pub async fn ai_settings(organization_id: &str) -> laravel::Result<AiSettings> {
    let stored = db::query!(
        "SELECT value FROM settings WHERE key = {AI} AND organization_id = {organization_id} LIMIT 1"
    )
    .select_one_as::<String>()
    .await?;
    let Some(Value::Object(stored)) = stored.and_then(|value| serde_json::from_str(&value).ok())
    else {
        return Ok(AiSettings::default());
    };

    let field = |name: &str| {
        stored
            .get(name)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };
    let api_key = field("api_key").and_then(|encrypted| {
        laravel::crypt::decrypt_string(encrypted)
            .map_err(laravel::report)
            .ok()
    });

    Ok(AiSettings {
        provider: field("provider").map(str::to_owned),
        api_key,
    })
}

/// `SettingService::updateAiSettings()`'s write: the key is stored encrypted, or null without one.
pub async fn update_ai_settings(
    organization_id: &str,
    enabled: bool,
    provider: &str,
    api_key: Option<&str>,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let encrypted_api_key = api_key.map(laravel::crypt::encrypt_string).transpose()?;
    let value = Value::Object(Map::from_iter([
        ("enabled".to_owned(), Value::Bool(enabled)),
        ("provider".to_owned(), Value::from(provider)),
        ("api_key".to_owned(), Value::from(encrypted_api_key)),
    ]));

    set(AI, &value, organization_id, audit).await
}

/// The images in the organization's `branding` setting, as stored: an update replaces its name
/// without reading it.
pub async fn branding(organization_id: &str) -> laravel::Result<Branding> {
    let stored = db::query!(
        "SELECT value FROM settings \
         WHERE key = {BRANDING} AND organization_id = {organization_id} LIMIT 1"
    )
    .select_one_as::<String>()
    .await?
    .and_then(|value| serde_json::from_str::<Value>(&value).ok())
    .unwrap_or_default();
    let field = |name: &str| stored.get(name).and_then(Value::as_str).map(str::to_owned);

    Ok(Branding {
        logo: field("logo"),
        cover: field("cover"),
    })
}

/// `SettingService::updateBranding()`'s write.
pub async fn update_branding(
    organization_id: &str,
    name: &str,
    images: &Branding,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let value = Value::Object(Map::from_iter([
        ("name".to_owned(), Value::from(name)),
        ("logo".to_owned(), Value::from(images.logo.as_deref())),
        ("cover".to_owned(), Value::from(images.cover.as_deref())),
    ]));

    set(BRANDING, &value, organization_id, audit).await
}

/// `Setting::set()`: `updateOrCreate()` of the organization's setting, its value cast to `json`,
/// then the `created` or `updated` audit. An equal stored value writes nothing.
async fn set(
    key: &str,
    value: &Value,
    organization_id: &str,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let encoded = php_json_encode(value);
    let stored = db::query!(
        "SELECT id, value FROM settings \
         WHERE key = {key} AND organization_id = {organization_id} LIMIT 1"
    )
    .select_one_as::<Setting>()
    .await?;

    let Some(stored) = stored else {
        let id = db::query!(
            "INSERT INTO settings (key, organization_id, value) \
             VALUES ({key}, {organization_id}, {encoded}) RETURNING id"
        )
        .select_one_as::<i64>()
        .await?
        .ok_or_else(|| laravel::Error::msg("the settings insert returned no id"))?;

        let new_values = audited_values([
            ("key", Value::from(key)),
            ("organization_id", Value::from(organization_id)),
            ("value", Value::from(encoded)),
            ("id", Value::from(id)),
        ]);
        return insert_audit("created", id, "[]", &new_values, audit).await;
    };

    if serde_json::from_str::<Value>(&stored.value).is_ok_and(|stored| stored == *value) {
        return Ok(());
    }

    let id = stored.id;
    db::query!("UPDATE settings SET value = {encoded} WHERE id = {id}")
        .update()
        .await?;

    let old_values = audited_values([("value", Value::from(stored.value))]);
    let new_values = audited_values([("value", Value::from(encoded))]);
    insert_audit("updated", id, &old_values, &new_values, audit).await
}

/// An audit's values, encoded as `Audit`'s `json` cast does.
fn audited_values<const N: usize>(fields: [(&str, Value); N]) -> String {
    php_json_encode(&Value::Object(Map::from_iter(
        fields.map(|(key, value)| (key.to_owned(), value)),
    )))
}

async fn insert_audit(
    event: &str,
    id: i64,
    old_values: &str,
    new_values: &str,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let auditable_id = id.to_string();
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
         VALUES ({old_values}, {new_values}, {event}, {auditable_id}, {MORPH_TYPE}, {user_id}, \
         {user_type}, NULL, CAST({ip_address} AS inet), {user_agent}, {url}, \
         to_timestamp({seconds}) AT TIME ZONE 'UTC', to_timestamp({seconds}) AT TIME ZONE 'UTC')"
    )
    .update()
    .await?;

    Ok(())
}
