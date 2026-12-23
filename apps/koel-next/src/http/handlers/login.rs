use std::cmp::Ordering;
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::time::Duration;

use futago_laravel::form_request::wrapped_input;
use futago_laravel::legacy_rate_limiter::{RateLimiter, sha1_hex};
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php;
use laravel::db;
use laravel::http::StatusCode;
use laravel::prelude::*;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::profile::{php_json_response, unauthenticated};
use crate::http::guards;
use crate::models::user as users;

/// `Cache::forever()`, which laravel-rust's cache lacks: ten years.
const FOREVER: Duration = Duration::from_secs(10 * 365 * 24 * 60 * 60);

/// The COSE identifiers of the supported algorithms.
const ES256: i128 = -7;
const RS256: i128 = -257;

const INVALID_CREDENTIAL: &str = "Invalid passkey credential.";
const ADDRESS_REJECTED: &str = "Passkeys can't be used from this address.";
const NOT_AN_ASSERTION: &str = "Unable to verify passkey. Please try again.";
const NOT_RECOGNIZED: &str = "Passkey not recognized. It may have been removed from your account.";
const VERIFICATION_REJECTED: &str = "Unable to verify this passkey.";

const BASE64_URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// How deep CBOR data may nest. PHP's 1000 would risk the stack, and authenticators nest 4 levels.
const CBOR_MAX_DEPTH: usize = 128;

/// Validation messages by field, in the order of the rules.
type FieldErrors = Vec<(&'static str, Vec<String>)>;

/// Why `PasskeyService::verifyLogin()` throws.
enum Refusal {
    /// `InvalidLoginTokenException`.
    LoginToken,
    /// `InvalidPasskeyException`, with its message.
    Passkey(&'static str),
}

/// `Passkey\LoginController`, a public route: a passkey logs its user in without a two-factor
/// challenge.
pub async fn store(request: Request) -> laravel::Result<Response> {
    // PHP's `throttle` middleware resolves the user, so a bearer token whose id part is not an
    // integer fails the request.
    guards::user_id(&request).await?;

    let (login_token, credential) = match validated(&request) {
        Ok(input) => input,
        Err(errors) => return Ok(validation_errors(errors)),
    };
    let Some(credential) = Credential::from_json(&credential) else {
        return Ok(invalid_credential(INVALID_CREDENTIAL));
    };

    match verify_and_log_in(&request, &login_token, &credential).await {
        Ok(Ok(response)) => Ok(response),
        Ok(Err(Refusal::LoginToken)) => Ok(exception_response(
            StatusCode::UNAUTHORIZED,
            "Invalid credentials",
        )),
        Ok(Err(Refusal::Passkey(message))) => Ok(invalid_credential(message)),
        Err(error) => {
            laravel::report(error);
            Ok(exception_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Server Error",
            ))
        }
    }
}

async fn verify_and_log_in(
    request: &Request,
    login_token: &str,
    credential: &Credential,
) -> laravel::Result<Result<Response, Refusal>> {
    let user_id = match verify_login(request, login_token, credential).await? {
        Ok(user_id) => user_id,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let is_pending_deletion = users::is_pending_deletion(user_id)
        .await?
        .ok_or_else(|| laravel::Error::msg("the passkey's user no longer exists"))?;
    if is_pending_deletion {
        return Ok(Ok(unauthenticated()));
    }

    let api_token = users::create_token(user_id, r#"["*"]"#).await?;
    let audio_token = users::create_token(user_id, r#"["audio"]"#).await?;
    remember_audio_token(&api_token, &audio_token).await?;

    let body = object([
        ("token", Value::from(api_token)),
        ("audio-token", Value::from(audio_token)),
    ]);
    Ok(Ok(php_json_response(StatusCode::OK, &body)))
}

/// `PasskeyService::verifyLogin()`: the id of the passkey's user. The options are spent whatever
/// comes next.
async fn verify_login(
    request: &Request,
    login_token: &str,
    credential: &Credential,
) -> laravel::Result<Result<i64, Refusal>> {
    let Some(options) = pull_login_options(login_token).await? else {
        return Ok(Err(Refusal::LoginToken));
    };

    let app_origin = Origin::parse(&laravel::config().app.url);
    let relying_party_id = app_origin
        .as_ref()
        .map(|origin| origin.host.clone())
        .unwrap_or_default();
    let origins = allowed_origins(request, app_origin, &relying_party_id);
    let origin = Origin::parse(&credential.client_data.origin);
    let is_allowed = origin.as_ref().is_some_and(|origin| {
        origins
            .iter()
            .any(|allowed| allowed.normalized() == origin.normalized())
    });
    if !is_allowed {
        return Ok(Err(Refusal::Passkey(ADDRESS_REJECTED)));
    }

    let options = VerificationOptions::from_json(&options, relying_party_id)
        .ok_or_else(|| laravel::Error::msg("the passkey login options are unreadable"))?;
    let Some(assertion) = &credential.assertion else {
        return Ok(Err(Refusal::Passkey(NOT_AN_ASSERTION)));
    };
    // `CheckAllowedOrigins` compares again, this time minding the case.
    let is_exact_origin = origin.is_some_and(|origin| origins.contains(&origin));

    let credential_id = base64_url_encode(&credential.id);
    db::transaction(async |_| {
        let Some(passkey) = db::query!(
            "SELECT id, user_id::bigint AS user_id, credential::text AS credential \
             FROM passkeys WHERE credential_id = {credential_id} LIMIT 1 FOR UPDATE"
        )
        .select_one_as::<StoredPasskey>()
        .await?
        else {
            return Ok(Err(Refusal::Passkey(NOT_RECOGNIZED)));
        };

        let mut record: Map<String, Value> = serde_json::from_str(&passkey.credential)?;
        if !is_exact_origin
            || !verify_assertion(&credential.client_data, assertion, &options, &record)?
        {
            return Ok(Err(Refusal::Passkey(VERIFICATION_REJECTED)));
        }

        update_record(&mut record, &assertion.authenticator_data);
        let (id, record) = (passkey.id, users::php_json_encode(&Value::Object(record)));
        let seconds = laravel::now().timestamp().as_second();
        db::query!(
            "UPDATE passkeys SET credential = CAST({record} AS json), \
             last_used_at = to_timestamp({seconds}) AT TIME ZONE 'UTC', \
             updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' WHERE id = {id}"
        )
        .update()
        .await?;

        Ok(Ok(passkey.user_id))
    })
    .await
}

#[derive(db::FromRow)]
struct StoredPasskey {
    id: i64,
    user_id: i64,
    credential: String,
}

/// What `AuthenticatorAssertionResponseValidator::check()` changes in the `CredentialRecord`.
fn update_record(record: &mut Map<String, Value>, data: &AuthenticatorData) {
    record.insert("counter".to_owned(), Value::from(data.sign_count));
    for (key, flag) in [
        ("backupEligible", AuthenticatorData::BACKUP_ELIGIBLE),
        ("backupStatus", AuthenticatorData::BACKED_UP),
    ] {
        record.insert(key.to_owned(), Value::Bool(data.has(flag)));
    }
    if record.get("uvInitialized") == Some(&Value::Bool(false)) {
        let is_verified = data.has(AuthenticatorData::USER_VERIFIED);
        record.insert("uvInitialized".to_owned(), Value::Bool(is_verified));
    }
}

/// `AuthenticatorAssertionResponseValidator::check()` but for the origin: whether every ceremony
/// step accepts the assertion for the stored `CredentialRecord`.
///
/// # Errors
///
/// Fails on an unreadable record, and on a key or signature for which PHP answers a 500 too.
fn verify_assertion(
    client_data: &ClientData,
    assertion: &Assertion,
    options: &VerificationOptions,
    record: &Map<String, Value>,
) -> laravel::Result<bool> {
    let stored_bytes = |key: &str| {
        record
            .get(key)
            .and_then(Value::as_str)
            .and_then(base64_decode)
            .ok_or_else(|| laravel::Error::msg(format!("the stored passkey has no valid {key}")))
    };
    let credential_id = stored_bytes("publicKeyCredentialId")?;
    let user_handle = stored_bytes("userHandle")?;
    let public_key = stored_bytes("credentialPublicKey")?;
    let stored_count = record
        .get("counter")
        .and_then(Value::as_u64)
        .ok_or_else(|| laravel::Error::msg("the stored passkey has no valid counter"))?;

    let data = &assertion.authenticator_data;
    let relying_party_id_hash = Sha256::digest(options.relying_party_id.as_bytes());
    let is_valid = (options.allowed_ids.is_empty() || options.allowed_ids.contains(&credential_id))
        && (assertion.user_handle.is_empty() || assertion.user_handle == user_handle)
        && ["webauthn.create", "webauthn.get"].contains(&client_data.kind.as_str())
        && !options.challenge.is_empty()
        && client_data.challenge == options.challenge
        && !client_data.has_top_origin
        && data.relying_party_id_hash == relying_party_id_hash[..]
        && data.has(AuthenticatorData::USER_PRESENT)
        && (!options.requires_user_verification || data.has(AuthenticatorData::USER_VERIFIED))
        && (data.has(AuthenticatorData::BACKUP_ELIGIBLE)
            || !data.has(AuthenticatorData::BACKED_UP));
    if !is_valid {
        return Ok(false);
    }

    let mut signed = assertion.signed_data.clone();
    signed.extend(client_data.hash);
    if !PublicKey::from_cose(&public_key)?.verify(&signed, &assertion.signature)? {
        return Ok(false);
    }

    let count = u64::from(data.sign_count);
    Ok((count == 0 && stored_count == 0) || count > stored_count)
}

/// `Cache::pull(cache_key('passkey login options', $loginToken))`: from this app's cache, or from
/// the PHP app's file cache as long as that app still serves `GET /api/me/passkey-login-options`.
async fn pull_login_options(login_token: &str) -> laravel::Result<Option<Value>> {
    let key = login_options_cache_key(login_token).await?;
    if let Some(options) = laravel::cache::pull::<Value>(&key).await? {
        return Ok(Some(options));
    }
    let Some(config) = legacy_session::config() else {
        return Ok(None);
    };

    let options = legacy_cached_string(config, &key)?;
    if options.is_some() {
        RateLimiter::new(config).clear(&key)?;
    }
    Ok(options
        .map(|options| serde_json::from_str(&options))
        .transpose()?)
}

/// `cache_key('passkey login options', $loginToken)`, an MD5 PostgreSQL computes. The text goes as
/// hex: any token may be sent, and PostgreSQL refuses a NUL in a string.
async fn login_options_cache_key(login_token: &str) -> laravel::Result<String> {
    let plain_key = hex::encode(format!("koel-hash:passkey login options.{login_token}"));
    db::query!("SELECT md5(decode({plain_key}, 'hex'))")
        .select_one_as::<String>()
        .await?
        .ok_or_else(|| laravel::Error::msg("PostgreSQL computed no MD5"))
}

/// `Cache::forever("app.composite-tokens.$apiToken", $audioToken)`, in this app's cache for its
/// logout routes, and in the PHP app's for the password change it still serves.
async fn remember_audio_token(api_token: &str, audio_token: &str) -> laravel::Result<()> {
    let key = format!("app.composite-tokens.{api_token}");
    laravel::cache::put(&key, audio_token, FOREVER).await?;

    if let Some(config) = legacy_session::config()
        && let Err(error) = legacy_cache_forever(config, &key, audio_token)
    {
        laravel::report(error);
    }

    Ok(())
}

fn legacy_cache_path(config: &LegacyConfig, key: &str) -> PathBuf {
    let hash = sha1_hex(key);
    config
        .cache()
        .join(&hash[..2])
        .join(&hash[2..4])
        .join(&hash)
}

/// `Cache::get($key)` on the PHP app's `file` store, for a string: 10 digits of expiry, then the
/// serialized value.
fn legacy_cached_string(config: &LegacyConfig, key: &str) -> laravel::Result<Option<String>> {
    let contents = match fs::read(legacy_cache_path(config, key)) {
        Ok(contents) => contents,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };

    let Some((expiry, value)) = contents.split_at_checked(10) else {
        return Ok(None);
    };
    let is_fresh = std::str::from_utf8(expiry)
        .ok()
        .and_then(|expiry| expiry.parse::<i64>().ok())
        .is_some_and(|expiry| laravel::now().timestamp().as_second() < expiry);
    if !is_fresh {
        return Ok(None);
    }

    Ok(php::unserialize(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned)))
}

/// `Cache::forever()` on the PHP app's `file` store: the furthest 10-digit expiry, then the
/// serialized value.
fn legacy_cache_forever(config: &LegacyConfig, key: &str, value: &str) -> io::Result<()> {
    let path = legacy_cache_path(config, key);
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)?;
    }

    let mut contents = b"9999999999".to_vec();
    contents.extend(php::serialize(&php::Value::from(value)));

    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    file.lock()?;
    file.set_len(0)?;
    file.write_all(&contents)
}

/// `PasskeyLoginRequest`'s login token and credential, or its messages by field. A failed
/// `required` stops the field's other rules, and only them.
fn validated(request: &Request) -> Result<(String, Value), FieldErrors> {
    let login_token = input(request, "login_token");
    let credential = input(request, "credential");
    let member = |key: &str| credential.get(key).unwrap_or(&Value::Null);
    let string_errors = |label: &str, value: &Value| match value {
        value if is_blank(value) => vec![format!("The {label} field is required.")],
        Value::String(_) => Vec::new(),
        _ => vec![format!("The {label} must be a string.")],
    };
    let array_errors = |label: &str, value: &Value| match value {
        value if is_blank(value) => vec![format!("The {label} field is required.")],
        Value::Array(_) | Value::Object(_) => Vec::new(),
        _ => vec![format!("The {label} must be an array.")],
    };

    let kind = member("type");
    let mut kind_errors = string_errors("credential.type", kind);
    if !is_blank(kind) && kind.as_str() != Some("public-key") {
        kind_errors.push("The selected credential.type is invalid.".to_owned());
    }
    let errors: FieldErrors = [
        ("login_token", string_errors("login token", &login_token)),
        ("credential", array_errors("credential", &credential)),
        (
            "credential.id",
            string_errors("credential.id", member("id")),
        ),
        // `Str::snake()` splits the attribute's name in the messages.
        (
            "credential.rawId",
            string_errors("credential.raw id", member("rawId")),
        ),
        ("credential.type", kind_errors),
        (
            "credential.response",
            array_errors("credential.response", member("response")),
        ),
    ]
    .into_iter()
    .filter(|(_, messages)| !messages.is_empty())
    .collect();

    match login_token {
        Value::String(login_token) if errors.is_empty() => Ok((login_token, credential)),
        _ => Err(errors),
    }
}

/// What fails `required`, once `ConvertEmptyStringsToNull` ran.
fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        _ => false,
    }
}

/// `$request->input($field)`, null when it is absent. `wrapped_input()` alone answers alike for a
/// scalar and a list of one, and for null and an empty array.
fn input(request: &Request, field: &str) -> Value {
    let mut input = wrapped_input(request, field);
    if input_is_array(request, field) {
        return Value::Object(input);
    }
    input.remove("0").unwrap_or_default()
}

/// Whether the input is an array. The body's value wins over the query string's.
fn input_is_array(request: &Request, field: &str) -> bool {
    let content_type = request.header("content-type").unwrap_or_default();
    let body = request
        .content()
        .map(|bytes| bytes.as_ref())
        .unwrap_or_default();

    let from_body = if content_type.contains("/json") || content_type.contains("+json") {
        serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|input| {
                input
                    .get(field)
                    .map(|value| value.is_array() || value.is_object())
            })
    } else if content_type
        .to_ascii_lowercase()
        .starts_with("application/x-www-form-urlencoded")
    {
        last_value_is_array(&String::from_utf8_lossy(body), field)
    } else {
        None
    };

    from_body
        .or_else(|| last_value_is_array(request.uri().query().unwrap_or_default(), field))
        .unwrap_or(false)
}

/// Whether the last `field` of URL-encoded input is a `field[…]`, `None` when it has none.
fn last_value_is_array(input: &str, field: &str) -> Option<bool> {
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

/// `InvalidPasskeyException::make()`, a `ValidationException` for `credential`.
fn invalid_credential(message: &str) -> Response {
    validation_errors(vec![("credential", vec![message.to_owned()])])
}

/// Laravel's `ValidationException` rendered as JSON.
fn validation_errors(errors: FieldErrors) -> Response {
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

    php_json_response(
        StatusCode::UNPROCESSABLE_ENTITY,
        &object([
            ("message", Value::from(message)),
            ("errors", Value::Object(errors)),
        ]),
    )
}

/// Laravel's non-debug exception JSON, pretty-printed: `json_api::model_not_found`'s compact body
/// does not match it byte for byte.
fn exception_response(status: StatusCode, message: &str) -> Response {
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    (status, body).with_header("content-type", "application/json")
}

fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Object(Map::from_iter(
        fields.map(|(key, value)| (key.to_owned(), value)),
    ))
}

/// A web origin without its scheme's default port.
#[derive(Clone, PartialEq)]
struct Origin {
    scheme: String,
    host: String,
    port: Option<u16>,
}

impl Origin {
    fn parse(url: &str) -> Option<Self> {
        let (scheme, rest) = url.split_once("://")?;
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let authority = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) if !port.ends_with(']') => (host, port),
            _ => (authority, ""),
        };
        let port = match port {
            "" => None,
            port => Some(port.parse::<u16>().ok()?),
        };
        let default_port = match scheme.to_ascii_lowercase().as_str() {
            "http" => Some(80),
            "https" => Some(443),
            _ => None,
        };

        (!host.is_empty()).then(|| Self {
            scheme: scheme.to_owned(),
            host: host.to_owned(),
            port: port.filter(|port| Some(*port) != default_port),
        })
    }

    /// `PasskeyService::originOf()`, whose URI parser ignores the case.
    fn normalized(&self) -> Self {
        Self {
            scheme: self.scheme.to_ascii_lowercase(),
            host: self.host.to_ascii_lowercase(),
            port: self.port,
        }
    }
}

/// `Passkeys::allowedOrigins()` once `AllowPasskeysFromRequestOrigin` ran: `APP_URL`, and the
/// request's own origin when its host is the relying party ID or a subdomain of it.
fn allowed_origins(
    request: &Request,
    app_origin: Option<Origin>,
    relying_party_id: &str,
) -> Vec<Origin> {
    let request_origin = Origin::parse(&request.origin())
        .map(|origin| origin.normalized())
        .filter(|origin| {
            origin.host == relying_party_id
                || origin.host.ends_with(&format!(".{relying_party_id}"))
        });
    app_origin.into_iter().chain(request_origin).collect()
}

/// What the ceremony checks of the `PublicKeyCredentialRequestOptions`.
struct VerificationOptions {
    challenge: Vec<u8>,
    relying_party_id: String,
    allowed_ids: Vec<Vec<u8>>,
    requires_user_verification: bool,
}

impl VerificationOptions {
    fn from_json(options: &Value, default_relying_party_id: String) -> Option<Self> {
        let allowed_ids = options["allowCredentials"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|descriptor| base64_url_decode(descriptor["id"].as_str()?))
            .collect::<Option<Vec<_>>>()?;

        Some(Self {
            challenge: base64_url_decode(options["challenge"].as_str()?)?,
            relying_party_id: options["rpId"]
                .as_str()
                .map_or(default_relying_party_id, str::to_owned),
            allowed_ids,
            requires_user_verification: options["userVerification"] == "required",
        })
    }
}

/// `CollectedClientData`.
struct ClientData {
    kind: String,
    challenge: Vec<u8>,
    origin: String,
    has_top_origin: bool,
    /// The SHA-256 of the JSON as the browser encoded it, which the authenticator signs.
    hash: [u8; 32],
}

impl ClientData {
    fn from_json(json: &[u8]) -> Option<Self> {
        let data: Value = serde_json::from_slice(json).ok()?;
        let non_empty = |key: &str| data[key].as_str().filter(|value| !value.is_empty());
        let top_origin = &data["topOrigin"];
        let cross_origin = &data["crossOrigin"];
        if !(top_origin.is_null() || top_origin.is_string())
            || !(cross_origin.is_null() || cross_origin.is_boolean())
        {
            return None;
        }

        Some(Self {
            kind: non_empty("type")?.to_owned(),
            challenge: base64_url_decode(non_empty("challenge")?)?,
            origin: non_empty("origin")?.to_owned(),
            has_top_origin: top_origin.is_string(),
            hash: Sha256::digest(json).into(),
        })
    }
}

/// A `PublicKeyCredential`.
struct Credential {
    id: Vec<u8>,
    client_data: ClientData,
    /// `None` when the credential registers a passkey, rather than signs in with one.
    assertion: Option<Assertion>,
}

/// `AuthenticatorAssertionResponse`.
struct Assertion {
    authenticator_data: AuthenticatorData,
    /// The authenticator data as signed.
    signed_data: Vec<u8>,
    signature: Vec<u8>,
    user_handle: Vec<u8>,
}

impl Credential {
    /// `CarriesPasskeyCredential::credential()`, `None` for what it can't deserialize.
    fn from_json(credential: &Value) -> Option<Self> {
        let id = base64_url_decode(credential["id"].as_str()?)?;
        if id != base64_decode(credential["rawId"].as_str()?)? {
            return None;
        }

        let response = &credential["response"];
        let client_data = base64_url_decode(response["clientDataJSON"].as_str()?)?;
        let client_data = ClientData::from_json(&client_data)?;
        if let Some(attestation_object) = response.get("attestationObject") {
            let transports = &response["transports"];
            if !(transports.is_null() || transports.is_array() || transports.is_object()) {
                return None;
            }
            check_attestation_object(&base64_decode(attestation_object.as_str()?)?)?;
            return Some(Self {
                id,
                client_data,
                assertion: None,
            });
        }

        let signature = base64_decode(response["signature"].as_str()?)?;
        let user_handle = match &response["userHandle"] {
            Value::Null => Vec::new(),
            user_handle => base64_decode(user_handle.as_str()?)?,
        };
        let signed_data = base64_decode(response["authenticatorData"].as_str()?)?;
        Some(Self {
            id,
            client_data,
            assertion: Some(Assertion {
                authenticator_data: AuthenticatorData::parse(&signed_data)?,
                signed_data,
                signature,
                user_handle,
            }),
        })
    }
}

/// `Some` when the attestation object can be deserialized. Laravel's passkeys support only the
/// `none` format, whose statement is empty.
fn check_attestation_object(attestation_object: &[u8]) -> Option<()> {
    let object = CborReader::read_all(attestation_object)?;
    let member = |key: &str| object.get(&Cbor::Text(key.as_bytes().to_vec()));
    let has_empty_statement = match member("attStmt") {
        None => true,
        Some(Cbor::Map(entries)) => entries.is_empty(),
        Some(Cbor::List(items)) => items.is_empty(),
        Some(_) => false,
    };
    if member("fmt")?.as_bytes()? != b"none" || !has_empty_statement {
        return None;
    }

    AuthenticatorData::parse(member("authData")?.as_bytes()?).map(|_| ())
}

/// `AuthenticatorData`.
struct AuthenticatorData {
    relying_party_id_hash: Vec<u8>,
    flags: u8,
    sign_count: u32,
}

impl AuthenticatorData {
    const USER_PRESENT: u8 = 0b0000_0001;
    const USER_VERIFIED: u8 = 0b0000_0100;
    const BACKUP_ELIGIBLE: u8 = 0b0000_1000;
    const BACKED_UP: u8 = 0b0001_0000;
    const ATTESTED_CREDENTIAL: u8 = 0b0100_0000;
    const EXTENSIONS: u8 = 0b1000_0000;

    fn parse(data: &[u8]) -> Option<Self> {
        let mut reader = CborReader::new(data);
        let parsed = Self {
            relying_party_id_hash: reader.take(32)?.to_vec(),
            flags: reader.take(1)?[0],
            sign_count: u32::from_be_bytes(reader.take(4)?.try_into().ok()?),
        };

        if parsed.has(Self::ATTESTED_CREDENTIAL) {
            reader.take(16)?;
            let length = u16::from_be_bytes(reader.take(2)?.try_into().ok()?);
            reader.take(usize::from(length))?;
            if !matches!(reader.value(0)?, Cbor::Map(_)) {
                return None;
            }
        }
        if parsed.has(Self::EXTENSIONS) {
            let Cbor::Map(extensions) = reader.value(0)? else {
                return None;
            };
            let is_named = |(name, _): &(Cbor, Cbor)| matches!(name, Cbor::Text(_));
            if !extensions.iter().all(is_named) {
                return None;
            }
        }

        reader.is_at_end().then_some(parsed)
    }

    fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }
}

/// A CBOR data item, as far as WebAuthn reads it.
#[derive(PartialEq)]
enum Cbor {
    Int(i128),
    Bytes(Vec<u8>),
    Text(Vec<u8>),
    List(Vec<Cbor>),
    Map(Vec<(Cbor, Cbor)>),
    /// A tagged item, a float or a simple value.
    Other,
}

impl Cbor {
    fn get(&self, key: &Cbor) -> Option<&Cbor> {
        let Self::Map(entries) = self else {
            return None;
        };
        entries
            .iter()
            .find_map(|(entry_key, value)| (entry_key == key).then_some(value))
    }

    fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes(bytes) | Self::Text(bytes) => Some(bytes),
            _ => None,
        }
    }
}

/// Reads CBOR, `None` for malformed data. Indefinite lengths, which CTAP2 forbids, are refused.
struct CborReader<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> CborReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, position: 0 }
    }

    /// The only item of the data.
    fn read_all(data: &'a [u8]) -> Option<Cbor> {
        let mut reader = Self::new(data);
        let value = reader.value(0)?;
        reader.is_at_end().then_some(value)
    }

    fn is_at_end(&self) -> bool {
        self.position == self.data.len()
    }

    fn take(&mut self, length: usize) -> Option<&'a [u8]> {
        let end = self.position.checked_add(length)?;
        let bytes = self.data.get(self.position..end)?;
        self.position = end;
        Some(bytes)
    }

    fn value(&mut self, depth: usize) -> Option<Cbor> {
        if depth > CBOR_MAX_DEPTH {
            return None;
        }

        let head = self.take(1)?[0];
        let argument = match head & 0b0001_1111 {
            immediate @ 0..24 => u64::from(immediate),
            size @ 24..28 => self
                .take(1 << (size - 24))?
                .iter()
                .fold(0, |argument, byte| (argument << 8) | u64::from(*byte)),
            _ => return None,
        };

        Some(match head >> 5 {
            0 => Cbor::Int(i128::from(argument)),
            1 => Cbor::Int(-1 - i128::from(argument)),
            2 => Cbor::Bytes(self.take(usize::try_from(argument).ok()?)?.to_vec()),
            3 => Cbor::Text(self.take(usize::try_from(argument).ok()?)?.to_vec()),
            4 => {
                let mut items = Vec::new();
                for _ in 0..argument {
                    items.push(self.value(depth + 1)?);
                }
                Cbor::List(items)
            }
            5 => {
                let mut entries = Vec::new();
                let mut keys = HashSet::new();
                let data = self.data;
                for _ in 0..argument {
                    let key_start = self.position;
                    let key = self.value(depth + 1)?;
                    if !keys.insert(&data[key_start..self.position]) {
                        return None;
                    }
                    entries.push((key, self.value(depth + 1)?));
                }
                Cbor::Map(entries)
            }
            6 => {
                self.value(depth + 1)?;
                Cbor::Other
            }
            _ => Cbor::Other,
        })
    }
}

/// The COSE key of a passkey. No dependency of the app exposes signature verification, which only
/// handles public data and so needs no constant time.
enum PublicKey {
    Es256 { x: Vec<u8>, y: Vec<u8> },
    Rs256 { modulus: Vec<u8>, exponent: Vec<u8> },
}

impl PublicKey {
    /// # Errors
    ///
    /// Fails on the keys for which `Cose\Key` throws an `InvalidArgumentException`.
    fn from_cose(key: &[u8]) -> laravel::Result<Self> {
        let invalid = || laravel::Error::msg("the stored passkey has an invalid public key");
        let key = CborReader::read_all(key).ok_or_else(invalid)?;
        let parameter = |label: i128| key.get(&Cbor::Int(label));
        let is_named = |label: i128, id: i128, name: &str| match parameter(label) {
            Some(Cbor::Int(value)) => *value == id,
            Some(Cbor::Text(value)) => value == name.as_bytes(),
            _ => false,
        };
        let bytes = |label: i128| {
            parameter(label)
                .and_then(Cbor::as_bytes)
                .map(<[u8]>::to_vec)
        };

        let allows_verify = match parameter(4) {
            None => true,
            // PHP decodes CBOR integers as strings, among which it doesn't find the integer 2.
            Some(Cbor::List(operations)) => operations.contains(&Cbor::Text(b"verify".to_vec())),
            Some(_) => false,
        };
        if !allows_verify {
            return Err(invalid());
        }

        let is_es256 = parameter(3) == Some(&Cbor::Int(ES256));
        let is_rs256 = parameter(3) == Some(&Cbor::Int(RS256));
        match (bytes(-1), bytes(-2), bytes(-3)) {
            (_, Some(x), Some(y))
                if is_es256
                    && is_named(1, 2, "EC")
                    && is_named(-1, 1, "P-256")
                    && x.len() == 32
                    && y.len() == 32 =>
            {
                Ok(Self::Es256 { x, y })
            }
            (Some(modulus), Some(exponent), _)
                if is_rs256
                    && is_named(1, 3, "RSA")
                    && modulus.iter().any(|byte| *byte != 0)
                    && !exponent.is_empty() =>
            {
                Ok(Self::Rs256 { modulus, exponent })
            }
            _ => Err(invalid()),
        }
    }

    /// # Errors
    ///
    /// Fails, as PHP does, on an ES256 signature that is neither raw nor DER, and on an RSA key
    /// shorter than 2048 bits.
    fn verify(&self, message: &[u8], signature: &[u8]) -> laravel::Result<bool> {
        let digest: [u8; 32] = Sha256::digest(message).into();
        match self {
            Self::Es256 { x, y } => {
                let (r, s) = es256_signature(signature).ok_or_else(|| {
                    laravel::Error::msg("the passkey signature is not an ECDSA one")
                })?;
                Ok(verify_es256(x, y, &digest, &r, &s))
            }
            Self::Rs256 { modulus, exponent } => {
                verify_rs256(modulus, exponent, &digest, signature)
            }
        }
    }
}

/// `CoseSignatureFixer::fix()` for ES256: the integers of a raw signature, or of a DER one.
fn es256_signature(signature: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    if signature.len() == 64 {
        let (r, s) = signature.split_at(32);
        return Some((r.to_vec(), s.to_vec()));
    }

    let (0x30, content) = signature.split_first().map(|(tag, rest)| (*tag, rest))? else {
        return None;
    };
    let (length, content) = der_length(content)?;
    if length != content.len() {
        return None;
    }
    // PHP ignores what follows the two integers within the sequence.
    let (r, content) = der_integer(content)?;
    let (s, _) = der_integer(content)?;
    Some((r.to_vec(), s.to_vec()))
}

/// A DER length of at most 255, in its shortest form.
fn der_length(content: &[u8]) -> Option<(usize, &[u8])> {
    match content {
        [length @ 0..=0x7f, rest @ ..] | [0x81, length @ 0x80..=0xff, rest @ ..] => {
            Some((usize::from(*length), rest))
        }
        _ => None,
    }
}

/// A positive DER integer of at most 32 bytes without its sign byte, and what follows it.
fn der_integer(content: &[u8]) -> Option<(&[u8], &[u8])> {
    let (0x02, content) = content.split_first().map(|(tag, rest)| (*tag, rest))? else {
        return None;
    };
    let (length, content) = der_length(content)?;
    let (integer, rest) = content.split_at_checked(length)?;
    let integer = match integer {
        [0, unsigned @ ..] if unsigned.first().is_some_and(|byte| *byte >= 0x80) => unsigned,
        [1..0x80, ..] => integer,
        _ => return None,
    };
    (integer.len() <= 32).then_some((integer, rest))
}

/// RSASSA-PKCS1-v1_5 with SHA-256 (RFC 8017, section 8.2.2), with the bounds of `RsaKeyValidator`
/// and OpenSSL on the key.
///
/// # Errors
///
/// Fails on a modulus shorter than 2048 bits, whose warning Laravel turns into an exception.
fn verify_rs256(
    modulus: &[u8],
    exponent: &[u8],
    digest: &[u8; 32],
    signature: &[u8],
) -> laravel::Result<bool> {
    const DIGEST_INFO: &[u8] =
        b"\x30\x31\x30\x0d\x06\x09\x60\x86\x48\x01\x65\x03\x04\x02\x01\x05\x00\x04\x20";

    let modulus = without_leading_zeros(modulus);
    let exponent = without_leading_zeros(exponent);
    let (modulus_bits, exponent_bits) = (bit_length(modulus), bit_length(exponent));
    let is_odd = |number: &[u8]| number.last().is_some_and(|byte| byte & 1 == 1);
    if !is_odd(modulus) || !is_odd(exponent) || exponent == [1] || exponent_bits > 256 {
        return Ok(false);
    }
    if modulus_bits < 2048 {
        return Err(laravel::Error::msg(
            "the passkey's RSA key is shorter than 2048 bits",
        ));
    }
    if modulus_bits > 16384
        || (modulus_bits > 3072 && exponent_bits > 64)
        || signature.len() != modulus.len()
    {
        return Ok(false);
    }

    let size = modulus.len().div_ceil(8);
    let modulus_words = words(modulus, size);
    let signature = words(signature, size);
    if compare(&signature, &modulus_words) != Ordering::Less {
        return Ok(false);
    }

    let mut encoded = vec![0xff; modulus.len()];
    encoded[..2].copy_from_slice(&[0, 1]);
    let digest_at = encoded.len() - digest.len();
    let info_at = digest_at - DIGEST_INFO.len();
    encoded[info_at - 1] = 0;
    encoded[info_at..digest_at].copy_from_slice(DIGEST_INFO);
    encoded[digest_at..].copy_from_slice(digest);

    let field = Modulus::new(modulus_words);
    let exponent = words(exponent, exponent.len().div_ceil(8));
    let opened = field.leave(&field.pow(&field.enter(&signature), &exponent));
    Ok(opened == words(&encoded, size))
}

/// The P-256 curve (FIPS 186), its numbers as `words()`.
const P256_PRIME: [u64; 4] = [
    0xffff_ffff_ffff_ffff,
    0x0000_0000_ffff_ffff,
    0x0000_0000_0000_0000,
    0xffff_ffff_0000_0001,
];
const P256_ORDER: [u64; 4] = [
    0xf3b9_cac2_fc63_2551,
    0xbce6_faad_a717_9e84,
    0xffff_ffff_ffff_ffff,
    0xffff_ffff_0000_0000,
];
const P256_B: [u64; 4] = [
    0x3bce_3c3e_27d2_604b,
    0x651d_06b0_cc53_b0f6,
    0xb3eb_bd55_7698_86bc,
    0x5ac6_35d8_aa3a_93e7,
];
const P256_GENERATOR: [[u64; 4]; 2] = [
    [
        0xf4a1_3945_d898_c296,
        0x7703_7d81_2deb_33a0,
        0xf8bc_e6e5_63a4_40f2,
        0x6b17_d1f2_e12c_4247,
    ],
    [
        0xcbb6_4068_37bf_51f5,
        0x2bce_3357_6b31_5ece,
        0x8ee7_eb4a_7c0f_9e16,
        0x4fe3_42e2_fe1a_7f9b,
    ],
];

/// ECDSA on P-256 (FIPS 186-5, section 6.4.2). A key that is not on the curve verifies nothing.
fn verify_es256(x: &[u8], y: &[u8], digest: &[u8; 32], r: &[u8], s: &[u8]) -> bool {
    let field = Modulus::new(P256_PRIME.to_vec());
    let order = Modulus::new(P256_ORDER.to_vec());
    let [x, y, digest, r, s] = [x, y, digest, r, s].map(|bytes| words(bytes, 4));
    let is_scalar = |number: &[u64]| {
        number.iter().any(|word| *word != 0) && compare(number, &P256_ORDER) == Ordering::Less
    };
    let is_coordinate = |number: &[u64]| compare(number, &P256_PRIME) == Ordering::Less;
    if !is_scalar(&r) || !is_scalar(&s) || !is_coordinate(&x) || !is_coordinate(&y) {
        return false;
    }

    let (x, y) = (field.enter(&x), field.enter(&y));
    // y² = x³ - 3x + b
    let three_x = field.add(&field.add(&x, &x), &x);
    let cube = field.mul(&field.mul(&x, &x), &x);
    let right = field.add(&field.sub(&cube, &three_x), &field.enter(&P256_B));
    if field.mul(&y, &y) != right {
        return false;
    }

    let inverse = order.invert(&order.enter(&s));
    let generator_factor = order.leave(&order.mul(&order.enter(&digest), &inverse));
    let key_factor = order.leave(&order.mul(&order.enter(&r), &inverse));

    let key = Some((x, y));
    let [generator_x, generator_y] = P256_GENERATOR.map(|number| field.enter(&number));
    let generator = Some((generator_x, generator_y));
    let both = add_points(&field, &generator, &key);
    let mut sum = None;
    for index in (0..256).rev() {
        sum = add_points(&field, &sum, &sum);
        sum = match (bit(&generator_factor, index), bit(&key_factor, index)) {
            (true, true) => add_points(&field, &sum, &both),
            (true, false) => add_points(&field, &sum, &generator),
            (false, true) => add_points(&field, &sum, &key),
            (false, false) => sum,
        };
    }

    // Entering and leaving reduces the coordinate modulo the order.
    sum.is_some_and(|(x, _)| order.leave(&order.enter(&field.leave(&x))) == r)
}

/// A point of P-256 with its coordinates in Montgomery form, `None` at infinity.
type Point = Option<(Vec<u64>, Vec<u64>)>;

fn add_points(field: &Modulus, left: &Point, right: &Point) -> Point {
    let (Some((x1, y1)), Some((x2, y2))) = (left, right) else {
        return left.clone().or_else(|| right.clone());
    };

    let (rise, run) = if x1 != x2 {
        (field.sub(y2, y1), field.sub(x2, x1))
    } else if y1 == y2 && y1.iter().any(|word| *word != 0) {
        // The tangent's slope is (3x² - 3) / 2y.
        let square = field.sub(&field.mul(x1, x1), &field.one);
        (
            field.add(&field.add(&square, &square), &square),
            field.add(y1, y1),
        )
    } else {
        return None;
    };
    let slope = field.mul(&rise, &field.invert(&run));
    let x = field.sub(&field.sub(&field.mul(&slope, &slope), x1), x2);
    let y = field.sub(&field.mul(&slope, &field.sub(x1, &x)), y1);
    Some((x, y))
}

/// Arithmetic modulo an odd number. Numbers have as many words as the modulus, and `mul()`, `pow()`
/// and `invert()` take and give them in Montgomery form.
struct Modulus {
    words: Vec<u64>,
    /// `-modulus⁻¹` modulo 2⁶⁴.
    negated_inverse: u64,
    /// 1 in Montgomery form.
    one: Vec<u64>,
    /// What `mul()` turns a number into its Montgomery form with.
    factor: Vec<u64>,
}

impl Modulus {
    fn new(words: Vec<u64>) -> Self {
        // Each of Newton's steps doubles the number of correct bits, from 1.
        let inverse = (0..6).fold(1_u64, |inverse, _| {
            inverse.wrapping_mul(2_u64.wrapping_sub(words[0].wrapping_mul(inverse)))
        });
        let mut unit = vec![0; words.len()];
        unit[0] = 1;

        let mut modulus = Self {
            words,
            negated_inverse: inverse.wrapping_neg(),
            one: Vec::new(),
            factor: Vec::new(),
        };
        let bits = 64 * modulus.words.len();
        let shift = |number: Vec<u64>| (0..bits).fold(number, |n, _| modulus.add(&n, &n));
        let one = shift(unit);
        let factor = shift(one.clone());
        (modulus.one, modulus.factor) = (one, factor);
        modulus
    }

    fn enter(&self, number: &[u64]) -> Vec<u64> {
        self.mul(number, &self.factor)
    }

    fn leave(&self, number: &[u64]) -> Vec<u64> {
        let mut unit = vec![0; self.words.len()];
        unit[0] = 1;
        self.mul(number, &unit)
    }

    fn add(&self, left: &[u64], right: &[u64]) -> Vec<u64> {
        let (sum, carry) = add_words(left, right);
        self.reduce(sum, carry)
    }

    fn sub(&self, left: &[u64], right: &[u64]) -> Vec<u64> {
        let (difference, borrow) = sub_words(left, right);
        if borrow {
            add_words(&difference, &self.words).0
        } else {
            difference
        }
    }

    /// Montgomery's product, `left × right / 2^(64 × size)`.
    fn mul(&self, left: &[u64], right: &[u64]) -> Vec<u64> {
        let size = self.words.len();
        let mut product = vec![0_u64; size + 2];
        for word in left {
            add_product(&mut product, *word, right);
            let multiple = product[0].wrapping_mul(self.negated_inverse);
            add_product(&mut product, multiple, &self.words);
            // The lowest word is now zero.
            product.rotate_left(1);
        }

        let carry = product[size] != 0;
        product.truncate(size);
        self.reduce(product, carry)
    }

    fn pow(&self, base: &[u64], exponent: &[u64]) -> Vec<u64> {
        (0..64 * exponent.len())
            .rev()
            .skip_while(|index| !bit(exponent, *index))
            .fold(self.one.clone(), |power, index| {
                let square = self.mul(&power, &power);
                if bit(exponent, index) {
                    self.mul(&square, base)
                } else {
                    square
                }
            })
    }

    /// The inverse of a number that is not zero, for a prime modulus (Fermat's little theorem).
    fn invert(&self, number: &[u64]) -> Vec<u64> {
        let mut two = vec![0; self.words.len()];
        two[0] = 2;
        self.pow(number, &sub_words(&self.words, &two).0)
    }

    /// Brings a number, and its carry, from below twice the modulus to below the modulus.
    fn reduce(&self, number: Vec<u64>, carry: bool) -> Vec<u64> {
        if carry || compare(&number, &self.words) != Ordering::Less {
            sub_words(&number, &self.words).0
        } else {
            number
        }
    }
}

/// `sum += factor × number`, where `sum` has two more words than `number`.
fn add_product(sum: &mut [u64], factor: u64, number: &[u64]) {
    let mut carry = 0_u128;
    let (low, high) = sum.split_at_mut(number.len());
    for (word, other) in low.iter_mut().zip(number) {
        carry += u128::from(*word) + u128::from(factor) * u128::from(*other);
        *word = carry as u64;
        carry >>= 64;
    }
    for word in high {
        carry += u128::from(*word);
        *word = carry as u64;
        carry >>= 64;
    }
}

fn add_words(left: &[u64], right: &[u64]) -> (Vec<u64>, bool) {
    let mut carry = false;
    let sum = left
        .iter()
        .zip(right)
        .map(|(left, right)| {
            let (sum, first) = left.overflowing_add(*right);
            let (sum, second) = sum.overflowing_add(u64::from(carry));
            carry = first || second;
            sum
        })
        .collect();
    (sum, carry)
}

fn sub_words(left: &[u64], right: &[u64]) -> (Vec<u64>, bool) {
    let mut borrow = false;
    let difference = left
        .iter()
        .zip(right)
        .map(|(left, right)| {
            let (difference, first) = left.overflowing_sub(*right);
            let (difference, second) = difference.overflowing_sub(u64::from(borrow));
            borrow = first || second;
            difference
        })
        .collect();
    (difference, borrow)
}

fn compare(left: &[u64], right: &[u64]) -> Ordering {
    left.iter().rev().cmp(right.iter().rev())
}

fn bit(number: &[u64], index: usize) -> bool {
    number[index / 64] >> (index % 64) & 1 == 1
}

/// A big-endian number as `size` words, the least significant first.
fn words(bytes: &[u8], size: usize) -> Vec<u64> {
    let mut words = vec![0; size];
    for (word, chunk) in words.iter_mut().zip(bytes.rchunks(8)) {
        *word = chunk
            .iter()
            .fold(0, |word, byte| (word << 8) | u64::from(*byte));
    }
    words
}

fn without_leading_zeros(number: &[u8]) -> &[u8] {
    let start = number.iter().take_while(|byte| **byte == 0).count();
    &number[start..]
}

/// The length in bits of a big-endian number without leading zeros.
fn bit_length(number: &[u8]) -> usize {
    number
        .first()
        .map_or(0, |first| 8 * number.len() - first.leading_zeros() as usize)
}

/// `Base64UrlSafe::encodeUnpadded()`.
fn base64_url_encode(bytes: &[u8]) -> String {
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let triple = chunk.iter().enumerate().fold(0u32, |acc, (index, byte)| {
            acc | (u32::from(*byte) << (16 - 8 * index))
        });
        for index in 0..=chunk.len() {
            let sextet = (triple >> (18 - 6 * index)) & 0x3f;
            encoded.push(char::from(BASE64_URL[sextet as usize]));
        }
    }
    encoded
}

/// `Base64UrlSafe::decodeNoPadding()`: refuses padding, a length no encoding has and unused bits
/// that are set.
fn base64_url_decode(encoded: &str) -> Option<Vec<u8>> {
    let (bytes, unused_bits) = decode_sextets(encoded)?;
    (encoded.len() % 4 != 1 && unused_bits == 0).then_some(bytes)
}

/// `Webauthn\Util\Base64::decode()`: either alphabet, padded or not.
fn base64_decode(encoded: &str) -> Option<Vec<u8>> {
    let encoded = encoded.trim_end_matches('=');
    let (bytes, _) = if encoded.contains(['+', '/']) {
        if encoded.contains(['-', '_']) {
            return None;
        }
        decode_sextets(&encoded.replace('+', "-").replace('/', "_"))?
    } else {
        decode_sextets(encoded)?
    };
    Some(bytes)
}

/// The decoded base64url bytes and the bits left over.
fn decode_sextets(encoded: &str) -> Option<(Vec<u8>, u32)> {
    let mut bytes = Vec::with_capacity(encoded.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0;
    for character in encoded.bytes() {
        let sextet = BASE64_URL.iter().position(|&symbol| symbol == character)?;
        buffer = (buffer << 6) | sextet as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some((bytes, buffer))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 6979, appendix A.2.5: the P-256 key and its signature of "sample" with SHA-256.
    const X: &str = "60fed4ba255a9d31c961eb74c6356d68c049b8923b61fa6ce669622e60f29fb6";
    const Y: &str = "7903fe1008b8bc99a41ae9e95628bc64f2f1b20c2d7e9f5177a3c294d4462299";
    const SAMPLE: &str = "efd48b2aacb6a8fd1140dd9cd45e81d69d2c877b56aaf991c34d0ea84eaf3716\
                          f7cb1c942d657c41d436c7a1b6e29f65f3e900dbb9aff4064dc4ab2f843acda8";

    fn es256_key() -> PublicKey {
        PublicKey::Es256 {
            x: hex::decode(X).unwrap(),
            y: hex::decode(Y).unwrap(),
        }
    }

    #[test]
    fn es256_verifies_the_rfc_6979_signature_and_nothing_else() {
        let key = es256_key();
        let sample = hex::decode(SAMPLE).unwrap();
        assert!(key.verify(b"sample", &sample).unwrap());

        assert!(!key.verify(b"another message", &sample).unwrap());
        for index in [0, 31, 32, 63] {
            let mut forged = sample.clone();
            forged[index] ^= 1;
            assert!(!key.verify(b"sample", &forged).unwrap(), "byte {index}");
        }

        let order = hex::decode("ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551");
        let order = order.unwrap();
        for out_of_range in [
            [&[0; 32], &sample[32..]].concat(),
            [&sample[..32], &[0; 32]].concat(),
            [&order, &sample[32..]].concat(),
            [&sample[..32], &order].concat(),
            vec![0; 64],
        ] {
            assert!(!key.verify(b"sample", &out_of_range).unwrap());
        }

        let mut y = hex::decode(Y).unwrap();
        y[31] ^= 1;
        let off_the_curve = PublicKey::Es256 {
            x: hex::decode(X).unwrap(),
            y,
        };
        assert!(!off_the_curve.verify(b"sample", &sample).unwrap());
    }

    #[test]
    fn es256_reads_der_signatures_and_fails_on_malformed_ones() {
        let sample = hex::decode(SAMPLE).unwrap();
        let (r, s) = sample.split_at(32);
        let der = [b"\x30\x46\x02\x21\0", r, b"\x02\x21\0", s].concat();
        assert!(es256_key().verify(b"sample", &der).unwrap());

        let negative = [b"\x30\x44\x02\x20", r, b"\x02\x20", s].concat();
        let trailing = [&der[..], &[0]].concat();
        for malformed in [&b""[..], b"signature", &der[..60], &negative, &trailing] {
            assert!(es256_key().verify(b"sample", malformed).is_err());
        }
    }

    #[test]
    fn rs256_refuses_weak_keys() {
        let signature = [0; 256];
        for exponent in [vec![1], vec![2], vec![0xff; 33]] {
            let key = PublicKey::Rs256 {
                modulus: vec![0xff; 256],
                exponent,
            };
            assert!(!key.verify(b"message", &signature).unwrap());
        }
        let short = PublicKey::Rs256 {
            modulus: vec![0xff; 128],
            exponent: vec![1, 0, 1],
        };
        assert!(short.verify(b"message", &signature).is_err());
    }
}
