use std::time::Duration;

use futago_laravel::legacy_rate_limiter::{RateLimiter, sha1_hex};
use futago_laravel::{legacy_session, php};
use laravel::db;
use laravel::time::civil;
use serde_json::{Map, Value};

/// `config('lemonsqueezy.store_id')`.
const STORE_ID: i64 = 62_685;

const STATUS_CACHE_KEY: &str = "license_status";

pub const STATUS_CACHE_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// `LicenseService::UNKNOWN_STATUS_CACHE_TTL_IN_MINUTES`.
pub const UNKNOWN_STATUS_CACHE_TTL: Duration = Duration::from_secs(15 * 60);

const DATE_FORMAT: &str = "%Y-%m-%d %H:%M:%S";

#[derive(db::FromRow)]
pub struct License {
    pub id: i64,
    key: String,
    instance: Option<String>,
}

impl License {
    /// The key as `EncryptedValueCast` stores it: serialized, then encrypted.
    pub fn decrypt_key(&self) -> laravel::Result<String> {
        laravel::crypt::decrypt_string(&self.key)
    }

    /// The license's key, from its decrypted form, and its instance's id.
    pub fn credentials(&self, serialized_key: &str) -> laravel::Result<(String, String)> {
        let key = php::unserialize(serialized_key.as_bytes())?
            .as_str()
            .ok_or_else(|| laravel::Error::msg("The stored license key is not a string."))?
            .to_owned();
        let instance: Value = serde_json::from_str(self.instance.as_deref().unwrap_or("null"))?;

        Ok((key, string(property(&instance, "id")?)?))
    }
}

pub async fn latest() -> laravel::Result<Option<License>> {
    db::query!("SELECT id::bigint, key, instance FROM licenses ORDER BY created_at DESC LIMIT 1")
        .select_one_as::<License>()
        .await
}

/// Whether the license API's answer names Koel's official store.
pub fn is_from_official_store(body: &Value) -> laravel::Result<bool> {
    Ok(property(property(body, "meta")?, "store_id")?.as_i64() == Some(STORE_ID))
}

/// `LicenseService::updateOrCreateLicenseFromApiResponseBody()`: returns the license's id.
pub async fn update_or_create(body: &Value) -> laravel::Result<i64> {
    let license_key = property(body, "license_key")?;
    let key = string(property(license_key, "key")?)?;
    let Some(hash_salt) = laravel::config().app.key.clone() else {
        return Err(laravel::Error::msg(
            "No application encryption key has been specified.",
        ));
    };
    let hash = sha1_hex(&format!("{key}{hash_salt}"));
    let encrypted_key = encrypt(key)?;
    let instance = instance_json(property(body, "instance")?)?;
    let meta = meta_json(property(body, "meta")?)?;
    let created_at = date(property(license_key, "created_at")?)?;
    let expires_at = date(property(license_key, "expires_at")?)?;
    let seconds = laravel::now().timestamp().as_second();

    db::query!(
        "INSERT INTO licenses (hash, key, instance, meta, created_at, expires_at, updated_at) \
         VALUES ({hash}, {encrypted_key}, {instance}, {meta}, CAST({created_at} AS timestamp), \
         CAST({expires_at} AS timestamp), to_timestamp({seconds}) AT TIME ZONE 'UTC') \
         ON CONFLICT (hash) DO UPDATE SET key = excluded.key, instance = excluded.instance, \
         meta = excluded.meta, created_at = excluded.created_at, \
         expires_at = excluded.expires_at, updated_at = excluded.updated_at \
         RETURNING id::bigint"
    )
    .select_one_as::<i64>()
    .await?
    .ok_or_else(|| laravel::Error::msg("the licenses upsert returned no id"))
}

/// `Crypt::encrypt()`, which serializes the value first.
fn encrypt(value: String) -> laravel::Result<String> {
    let serialized = String::from_utf8(php::serialize(&php::Value::from(value)))?;

    laravel::crypt::encrypt_string(&serialized)
}

/// `LicenseInstance::fromJsonObject()->toJson()`: Carbon reads a missing date as now.
fn instance_json(instance: &Value) -> laravel::Result<String> {
    let created_at = match date(instance.get("created_at").unwrap_or(&Value::Null))? {
        Some(created_at) => created_at,
        None => laravel::now().timestamp().strftime(DATE_FORMAT).to_string(),
    };

    Ok(json_object([
        ("id", string(property(instance, "id")?)?),
        ("name", string(property(instance, "name")?)?),
        ("created_at", created_at),
    ]))
}

/// `LicenseMeta::fromJson()->toJson()`: only the customer's id is cast, so only it may be null.
fn meta_json(meta: &Value) -> laravel::Result<String> {
    let customer_id = match property(meta, "customer_id")? {
        Value::Null => String::new(),
        customer_id => string(customer_id)?,
    };

    Ok(json_object([
        ("customer_id", customer_id),
        ("customer_name", string(property(meta, "customer_name")?)?),
        ("customer_email", string(property(meta, "customer_email")?)?),
    ]))
}

fn json_object(fields: [(&str, String); 3]) -> String {
    let fields: Map<String, Value> = fields
        .into_iter()
        .map(|(name, value)| (name.to_owned(), Value::from(value)))
        .collect();

    Value::Object(fields).to_string()
}

/// `$object->$name`: Laravel turns PHP's undefined property warning into an exception.
fn property<'a>(object: &'a Value, name: &str) -> laravel::Result<&'a Value> {
    object
        .get(name)
        .ok_or_else(|| laravel::Error::msg(format!("Undefined property: stdClass::${name}")))
}

/// A `string` parameter's value: PHP converts a number and refuses null.
fn string(value: &Value) -> laravel::Result<String> {
    match value {
        Value::String(string) => Ok(string.clone()),
        Value::Number(number) => Ok(number.to_string()),
        _ => Err(laravel::Error::msg(format!(
            "The license API returned {value} where a string is expected."
        ))),
    }
}

/// `Carbon::parse($value)->format('Y-m-d H:i:s')`: the time as written, whatever its offset, with
/// its fraction dropped.
fn date(value: &Value) -> laravel::Result<Option<String>> {
    if value.is_null() {
        return Ok(None);
    }
    let date: civil::DateTime = string(value)?.trim_end_matches(['Z', 'z']).parse()?;

    Ok(Some(date.strftime(DATE_FORMAT).to_string()))
}

/// The license's cached status. It is cached with the license's id, so that a license the PHP app
/// deleted or replaced doesn't leave its status behind.
pub async fn cached_status(license_id: i64) -> laravel::Result<Option<bool>> {
    let status = laravel::cache::get::<(i64, bool)>(STATUS_CACHE_KEY).await?;

    Ok(status.and_then(|(cached_id, is_valid)| (cached_id == license_id).then_some(is_valid)))
}

pub async fn cache_status(license_id: i64, is_valid: bool, ttl: Duration) -> laravel::Result<()> {
    laravel::cache::put(STATUS_CACHE_KEY, (license_id, is_valid), ttl).await
}

/// Drops the status in the PHP app's file cache, where an invalid one would hide the activation for
/// a week. The PHP app then validates the license itself.
pub fn forget_legacy_status() {
    if let Some(config) = legacy_session::config()
        && let Err(error) = RateLimiter::new(config).clear(STATUS_CACHE_KEY)
    {
        laravel::report(error);
    }
}
