use std::collections::HashSet;
use std::fmt::Write as _;
use std::{fs, io};

use futago_laravel::cast::php_size;
use futago_laravel::form_request::wrapped_input;
use futago_laravel::json_api::json_date;
use futago_laravel::legacy_rate_limiter::{RateLimiter, sha1_hex};
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php;
use laravel::config::Section;
use laravel::db;
use laravel::http::{NoContent, StatusCode};
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::remote::KoelGlobals;
use crate::http::guards;
use crate::models::passkey as passkeys;
use crate::models::user;

const NAME_MAX: usize = 255;

const INVALID_CREDENTIAL: &str = "Invalid passkey credential.";
const SETUP_TIMED_OUT: &str = "Passkey setup timed out. Please try again.";
const ADDRESS_REJECTED: &str = "Passkeys can't be added from this address.";
const NOT_AN_ATTESTATION: &str = "Unable to register passkey. Please try again.";
const REGISTRATION_REJECTED: &str = "Unable to register this passkey.";

/// The COSE identifiers of ES256 and RS256, `CheckAlgorithm`'s default.
const DEFAULT_ALGORITHMS: [i64; 2] = [-7, -257];

/// `CheckCredentialId`'s limit, in bytes.
const CREDENTIAL_ID_MAX: usize = 1023;

/// How deep CBOR data may nest. PHP's 1000 would risk the stack, and authenticators nest 4 levels.
const CBOR_MAX_DEPTH: usize = 128;

#[derive(db::FromRow)]
struct Passkey {
    id: i64,
    name: String,
    aaguid: Option<String>,
    last_used_at: Option<Timestamp>,
    created_at: Option<Timestamp>,
}

/// `PasskeyController::index`: `PasskeyResource::collection($user->passkeys)` behind `auth`. The
/// `hasMany` relation has no order, so rows come as the database returns them.
pub async fn index(request: Request) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated().into_response());
    };

    let passkeys = db::query!(
        "SELECT id, name, \
         CASE WHEN json_typeof(credential -> 'aaguid') = 'string' \
         THEN credential ->> 'aaguid' END AS aaguid, \
         last_used_at, created_at \
         FROM passkeys WHERE user_id = {user_id}"
    )
    .select_as::<Passkey>()
    .await?;

    let resources = passkeys.into_iter().map(into_json).collect();
    Ok(PhpJson(StatusCode::OK, Value::Array(resources)).into_response())
}

/// `PasskeyController::store` behind `auth`: `#[DisabledInDemo]` refuses everyone but admins, then
/// `StorePasskeyRequest` validates before `PasskeyService::registerPasskey()` runs the WebAuthn
/// registration ceremony.
pub async fn store(koel: Section<KoelGlobals>, request: Request) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated().into_response());
    };
    if koel.demo && user::role(user_id).await? != "admin" {
        return Ok(exception_response(
            StatusCode::FORBIDDEN,
            "This action is disabled in demo mode.",
        ));
    }

    let (name, credential) = match validated(&request) {
        Ok(input) => input,
        Err(errors) => return Ok(validation_errors(errors)),
    };
    let Some(response) = AuthenticatorResponse::from_credential(&credential) else {
        return Ok(invalid_credential(INVALID_CREDENTIAL));
    };

    match register(&request, user_id, &name, &response).await {
        Ok(Ok(passkey)) => Ok(PhpJson(StatusCode::CREATED, into_json(passkey)).into_response()),
        Ok(Err(message)) => Ok(invalid_credential(message)),
        Err(error) => {
            laravel::report(error);
            Ok(exception_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Server Error",
            ))
        }
    }
}

/// `PasskeyService::registerPasskey()` and `StorePasskey`, or the message of the
/// `InvalidPasskeyException` they throw. The options are spent whatever comes next.
async fn register(
    request: &Request,
    user_id: i64,
    name: &str,
    response: &AuthenticatorResponse,
) -> laravel::Result<Result<Passkey, &'static str>> {
    let Some(options) = pull_registration_options(user_id).await? else {
        return Ok(Err(SETUP_TIMED_OUT));
    };

    let app_origin = Origin::parse(&laravel::config().app.url);
    let relying_party_id = app_origin
        .as_ref()
        .map(|origin| origin.host.clone())
        .unwrap_or_default();
    let origins = allowed_origins(request, app_origin, &relying_party_id);

    let client_data = &response.client_data;
    let origin = Origin::parse(&client_data.origin);
    let is_allowed = origin.as_ref().is_some_and(|origin| {
        origins
            .iter()
            .any(|allowed| allowed.normalized() == origin.normalized())
    });
    if !is_allowed {
        return Ok(Err(ADDRESS_REJECTED));
    }

    let options = RegistrationOptions::from_json(&options, relying_party_id)
        .ok_or_else(|| laravel::Error::msg("the passkey registration options are unreadable"))?;
    if !response.is_attestation {
        return Ok(Err(NOT_AN_ATTESTATION));
    }
    // `CheckAllowedOrigins` compares again, this time minding the case.
    if !origin.is_some_and(|origin| origins.contains(&origin)) {
        return Ok(Err(REGISTRATION_REJECTED));
    }
    let Some(attested) = verify_attestation(response, &options)? else {
        return Ok(Err(REGISTRATION_REJECTED));
    };

    let credential_id = base64_url_encode(&attested.credential_id);
    let is_registered =
        db::query!("SELECT EXISTS (SELECT 1 FROM passkeys WHERE credential_id = {credential_id})")
            .select_one_as::<bool>()
            .await?;
    if is_registered == Some(true) {
        return Ok(Err(REGISTRATION_REJECTED));
    }

    let mut credential = String::new();
    write_json(
        &mut credential,
        &credential_record(response, attested, &options),
    );
    let seconds = laravel::now().timestamp().as_second();
    db::query!(
        "INSERT INTO passkeys (name, credential_id, credential, user_id, updated_at, created_at) \
         VALUES ({name}, {credential_id}, CAST({credential} AS json), {user_id}, \
         to_timestamp({seconds}) AT TIME ZONE 'UTC', to_timestamp({seconds}) AT TIME ZONE 'UTC') \
         RETURNING id, name, credential ->> 'aaguid' AS aaguid, last_used_at, created_at"
    )
    .insert_returning_as::<Passkey>()
    .await?
    .map(Ok)
    .ok_or_else(|| laravel::Error::msg("the passkeys insert returned no row"))
}

/// `PasskeyController::destroy` behind `auth`: `SubstituteBindings` answers a missing passkey
/// before `PasskeyPolicy::delete` refuses another user's.
pub async fn destroy(request: Request) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated().into_response());
    };

    let passkey_id = request.route("passkey").unwrap_or_default();
    let passkey = match passkeys::find(passkey_id).await {
        Ok(Some(passkey)) => passkey,
        Ok(None) => {
            return Ok(exception_response(
                StatusCode::NOT_FOUND,
                &format!("No query results for model [App\\Models\\Passkey] {passkey_id}"),
            ));
        }
        Err(error) => {
            laravel::report(error);
            return Ok(exception_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Server Error",
            ));
        }
    };
    if passkey.user_id != user_id {
        return Ok(exception_response(
            StatusCode::FORBIDDEN,
            "This action is unauthorized.",
        ));
    }

    passkeys::delete(passkey.id).await?;

    Ok(NoContent.into_response())
}

/// Validation messages by field, in the order of the rules.
type FieldErrors = Vec<(&'static str, Vec<String>)>;

/// `StorePasskeyRequest`'s name and credential, or its messages by field. A failed `required` stops
/// the field's other rules, and only them.
fn validated(request: &Request) -> Result<(String, Value), FieldErrors> {
    let name = input(request, "name");
    let credential = input(request, "credential");
    let member = |key: &str| credential.get(key).unwrap_or(&Value::Null);

    let mut errors = Vec::new();
    let mut check = |field: &'static str, value: &Value, failures: &[(bool, String)]| {
        // `Str::snake()` splits the attribute's name in the messages.
        let label = field.replace("rawId", "raw id");
        let messages: Vec<String> = if is_blank(value) {
            vec![format!("The {label} field is required.")]
        } else {
            failures
                .iter()
                .filter(|(failed, _)| *failed)
                .map(|(_, message)| message.replace(":attribute", &label))
                .collect()
        };
        if !messages.is_empty() {
            errors.push((field, messages));
        }
    };
    let not_a_string = |value: &Value| {
        let message = "The :attribute must be a string.".to_owned();
        (!value.is_string(), message)
    };
    let not_an_array = |value: &Value| {
        let message = "The :attribute must be an array.".to_owned();
        (!value.is_array() && !value.is_object(), message)
    };

    check(
        "name",
        &name,
        &[
            not_a_string(&name),
            (
                php_size(&name) > NAME_MAX,
                format!("The :attribute may not be greater than {NAME_MAX} characters."),
            ),
        ],
    );
    check("credential", &credential, &[not_an_array(&credential)]);
    for (field, key) in [("credential.id", "id"), ("credential.rawId", "rawId")] {
        check(field, member(key), &[not_a_string(member(key))]);
    }
    check(
        "credential.type",
        member("type"),
        &[
            not_a_string(member("type")),
            (
                member("type").as_str() != Some("public-key"),
                "The selected :attribute is invalid.".to_owned(),
            ),
        ],
    );
    check(
        "credential.response",
        member("response"),
        &[not_an_array(member("response"))],
    );

    match name {
        Value::String(name) if errors.is_empty() => Ok((name, credential)),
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
        return php_array(Value::Object(input));
    }
    php_array(input.remove("0").unwrap_or_default())
}

/// The value as PHP encodes it once decoded: an array whose keys are `0..n` in order, even an empty
/// object, is a list.
fn php_array(value: Value) -> Value {
    match value {
        Value::Array(items) => items.into_iter().map(php_array).collect(),
        Value::Object(fields) => {
            let is_list = fields
                .keys()
                .enumerate()
                .all(|(index, key)| *key == index.to_string());
            let fields = fields
                .into_iter()
                .map(|(key, value)| (key, php_array(value)));
            if is_list {
                Value::Array(fields.map(|(_, value)| value).collect())
            } else {
                Value::Object(fields.collect())
            }
        }
        scalar => scalar,
    }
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
    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from(message));
    body.insert("errors".to_owned(), Value::Object(errors));

    PhpJson(StatusCode::UNPROCESSABLE_ENTITY, Value::Object(body)).into_response()
}

/// `Cache::pull(cache_key('passkey registration options', $user->id))`: from this app's cache, or
/// from the PHP app's file cache as long as that app still serves
/// `POST /api/me/passkeys/registration-options`.
async fn pull_registration_options(user_id: i64) -> laravel::Result<Option<Value>> {
    let key = format!("passkey registration options.{user_id}");
    if let Some(options) = laravel::cache::pull::<Value>(&key).await? {
        return Ok(Some(options));
    }
    let Some(config) = legacy_session::config() else {
        return Ok(None);
    };

    let plain_key = format!("koel-hash:{key}");
    let legacy_key = db::query!("SELECT md5({plain_key})")
        .select_one_as::<String>()
        .await?
        .ok_or_else(|| laravel::Error::msg("PostgreSQL computed no MD5"))?;
    let options = legacy_cached_string(config, &legacy_key)?;
    if options.is_some() {
        RateLimiter::new(config).clear(&legacy_key)?;
    }

    Ok(options
        .map(|options| serde_json::from_str(&options))
        .transpose()?)
}

/// `Cache::get($key)` on the PHP app's `file` store, for a string: 10 digits of expiry, then the
/// serialized value.
fn legacy_cached_string(config: &LegacyConfig, key: &str) -> laravel::Result<Option<String>> {
    let hash = sha1_hex(key);
    let path = config
        .cache()
        .join(&hash[..2])
        .join(&hash[2..4])
        .join(&hash);
    let contents = match fs::read(path) {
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

/// What the ceremony checks of the `PublicKeyCredentialCreationOptions`.
struct RegistrationOptions {
    challenge: Vec<u8>,
    relying_party_id: String,
    user_handle: Vec<u8>,
    algorithms: Vec<i64>,
    requires_user_verification: bool,
}

impl RegistrationOptions {
    fn from_json(options: &Value, default_relying_party_id: String) -> Option<Self> {
        let mut algorithms = Vec::new();
        for parameters in options["pubKeyCredParams"].as_array().into_iter().flatten() {
            algorithms.push(parameters["alg"].as_i64()?);
        }
        if algorithms.is_empty() {
            algorithms.extend(DEFAULT_ALGORITHMS);
        }

        Some(Self {
            challenge: base64_url_decode(options["challenge"].as_str()?)?,
            relying_party_id: options["rp"]["id"]
                .as_str()
                .map_or(default_relying_party_id, str::to_owned),
            user_handle: base64_decode(options["user"]["id"].as_str()?)?,
            algorithms,
            requires_user_verification: options["authenticatorSelection"]["userVerification"]
                == "required",
        })
    }
}

/// `CollectedClientData`.
struct ClientData {
    kind: String,
    challenge: Vec<u8>,
    origin: String,
    has_top_origin: bool,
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
        })
    }
}

/// The `AuthenticatorResponse` of a `PublicKeyCredential`.
struct AuthenticatorResponse {
    client_data: ClientData,
    authenticator_data: AuthenticatorData,
    transports: Value,
    /// Whether it registers a credential, rather than signs in with one.
    is_attestation: bool,
}

impl AuthenticatorResponse {
    /// `CarriesPasskeyCredential::credential()`, `None` for what it can't deserialize.
    fn from_credential(credential: &Value) -> Option<Self> {
        let id = base64_url_decode(credential["id"].as_str()?)?;
        if id != base64_decode(credential["rawId"].as_str()?)? {
            return None;
        }

        let response = &credential["response"];
        let client_data = base64_url_decode(response["clientDataJSON"].as_str()?)?;
        let client_data = ClientData::from_json(&client_data)?;
        if let Some(attestation_object) = response.get("attestationObject") {
            let transports = match &response["transports"] {
                Value::Null => Value::Array(Vec::new()),
                transports if transports.is_array() || transports.is_object() => transports.clone(),
                _ => return None,
            };
            let attestation_object = base64_decode(attestation_object.as_str()?)?;
            return Some(Self {
                client_data,
                authenticator_data: attested_authenticator_data(&attestation_object)?,
                transports,
                is_attestation: true,
            });
        }

        base64_decode(response["signature"].as_str()?)?;
        match &response["userHandle"] {
            Value::Null => {}
            user_handle => {
                base64_decode(user_handle.as_str()?)?;
            }
        }
        let authenticator_data = base64_decode(response["authenticatorData"].as_str()?)?;
        Some(Self {
            client_data,
            authenticator_data: AuthenticatorData::parse(authenticator_data)?,
            transports: Value::Null,
            is_attestation: false,
        })
    }
}

/// The authenticator data of an attestation object. Laravel's passkeys support only the `none`
/// format, whose statement is empty.
fn attested_authenticator_data(attestation_object: &[u8]) -> Option<AuthenticatorData> {
    let mut reader = CborReader::new(attestation_object);
    let object = reader.value(0)?;
    if !reader.is_at_end() {
        return None;
    }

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

    AuthenticatorData::parse(member("authData")?.as_bytes()?.to_vec())
}

/// `AuthenticatorData`.
struct AuthenticatorData {
    relying_party_id_hash: Vec<u8>,
    flags: u8,
    sign_count: u32,
    attested_credential: Option<AttestedCredential>,
}

/// `AttestedCredentialData`.
struct AttestedCredential {
    aaguid: Vec<u8>,
    credential_id: Vec<u8>,
    /// The COSE key as the authenticator encoded it.
    public_key: Vec<u8>,
    cose_key: Cbor,
}

impl AuthenticatorData {
    const USER_PRESENT: u8 = 0b0000_0001;
    const USER_VERIFIED: u8 = 0b0000_0100;
    const BACKUP_ELIGIBLE: u8 = 0b0000_1000;
    const BACKED_UP: u8 = 0b0001_0000;
    const ATTESTED_CREDENTIAL: u8 = 0b0100_0000;
    const EXTENSIONS: u8 = 0b1000_0000;

    fn parse(mut data: Vec<u8>) -> Option<Self> {
        fix_eddsa_key_length(&mut data);

        let mut reader = CborReader::new(&data);
        let relying_party_id_hash = reader.take(32)?.to_vec();
        let flags = reader.take(1)?[0];
        let sign_count = u32::from_be_bytes(reader.take(4)?.try_into().ok()?);

        let mut attested_credential = None;
        if flags & Self::ATTESTED_CREDENTIAL != 0 {
            let aaguid = reader.take(16)?.to_vec();
            let length = u16::from_be_bytes(reader.take(2)?.try_into().ok()?);
            let credential_id = reader.take(usize::from(length))?.to_vec();
            let key_start = reader.position;
            let cose_key = reader.value(0)?;
            if !matches!(cose_key, Cbor::Map(_)) {
                return None;
            }
            attested_credential = Some(AttestedCredential {
                aaguid,
                credential_id,
                public_key: data[key_start..reader.position].to_vec(),
                cose_key,
            });
        }
        if flags & Self::EXTENSIONS != 0 {
            let Cbor::Map(extensions) = reader.value(0)? else {
                return None;
            };
            if extensions
                .iter()
                .any(|(name, _)| !matches!(name, Cbor::Text(_)))
            {
                return None;
            }
        }

        reader.is_at_end().then_some(Self {
            relying_party_id_hash,
            flags,
            sign_count,
            attested_credential,
        })
    }

    fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }
}

/// `fixIncorrectEdDSAKey()`: some authenticators announce 3 entries for an Ed25519 key that has 4.
/// It only makes the key readable, for its algorithm to be refused.
fn fix_eddsa_key_length(data: &mut [u8]) {
    const INCORRECT_KEY: &[u8] = b"\xa3\x01\x63OKP\x03\x27\x20\x67Ed25519";

    let position = data
        .windows(INCORRECT_KEY.len())
        .position(|window| window == INCORRECT_KEY);
    if let Some(position) = position {
        data[position] = 0xa4;
    }
}

/// `AuthenticatorAttestationResponseValidator::check()` but for the origin: the credential, or
/// `None` when a ceremony step refuses it. The `none` attestation carries no signature to verify.
///
/// # Errors
///
/// Fails on a COSE key without a type or an integer algorithm, for which PHP answers a 500 too.
fn verify_attestation<'a>(
    response: &'a AuthenticatorResponse,
    options: &RegistrationOptions,
) -> laravel::Result<Option<&'a AttestedCredential>> {
    let client_data = &response.client_data;
    let data = &response.authenticator_data;
    let Some(attested) = &data.attested_credential else {
        return Ok(None);
    };

    let relying_party_id_hash = Sha256::digest(options.relying_party_id.as_bytes());
    let is_valid = ["webauthn.create", "webauthn.get"].contains(&client_data.kind.as_str())
        && !options.challenge.is_empty()
        && client_data.challenge == options.challenge
        && !client_data.has_top_origin
        && data.relying_party_id_hash == relying_party_id_hash[..]
        && data.has(AuthenticatorData::USER_PRESENT)
        && (!options.requires_user_verification || data.has(AuthenticatorData::USER_VERIFIED))
        && (data.has(AuthenticatorData::BACKUP_ELIGIBLE)
            || !data.has(AuthenticatorData::BACKED_UP));
    if !is_valid {
        return Ok(None);
    }

    let (Some(_), Some(Cbor::Int(algorithm))) = (
        attested.cose_key.get(&Cbor::Int(1)),
        attested.cose_key.get(&Cbor::Int(3)),
    ) else {
        return Err(laravel::Error::msg(
            "the passkey's COSE key has no type or no integer algorithm",
        ));
    };
    let is_supported = options
        .algorithms
        .iter()
        .any(|supported| i128::from(*supported) == *algorithm);

    Ok((is_supported && attested.credential_id.len() <= CREDENTIAL_ID_MAX).then_some(attested))
}

/// The `CredentialRecord` as `CredentialRecordDenormalizer` serializes it.
fn credential_record(
    response: &AuthenticatorResponse,
    attested: &AttestedCredential,
    options: &RegistrationOptions,
) -> Value {
    let data = &response.authenticator_data;
    let mut record = Map::new();
    for (key, value) in [
        (
            "publicKeyCredentialId",
            Value::from(base64_url_encode(&attested.credential_id)),
        ),
        ("type", Value::from("public-key")),
        ("transports", response.transports.clone()),
        ("attestationType", Value::from("none")),
        ("trustPath", Value::Array(Vec::new())),
        ("aaguid", Value::from(uuid(&attested.aaguid))),
        (
            "credentialPublicKey",
            Value::from(base64_url_encode(&attested.public_key)),
        ),
        (
            "userHandle",
            Value::from(base64_url_encode(&options.user_handle)),
        ),
        ("counter", Value::from(data.sign_count)),
        (
            "backupEligible",
            Value::from(data.has(AuthenticatorData::BACKUP_ELIGIBLE)),
        ),
        (
            "backupStatus",
            Value::from(data.has(AuthenticatorData::BACKED_UP)),
        ),
        (
            "uvInitialized",
            Value::from(data.has(AuthenticatorData::USER_VERIFIED)),
        ),
    ] {
        record.insert(key.to_owned(), value);
    }
    Value::Object(record)
}

/// The 16 bytes as a lowercase, hyphenated UUID.
fn uuid(bytes: &[u8]) -> String {
    let digits = hex::encode(bytes);
    [
        &digits[..8],
        &digits[8..12],
        &digits[12..16],
        &digits[16..20],
        &digits[20..],
    ]
    .join("-")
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

/// `Base64UrlSafe::encodeUnpadded()`.
fn base64_url_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let triple = chunk.iter().enumerate().fold(0u32, |acc, (index, byte)| {
            acc | (u32::from(*byte) << (16 - 8 * index))
        });
        for index in 0..=chunk.len() {
            let sextet = (triple >> (18 - 6 * index)) & 0x3f;
            encoded.push(char::from(ALPHABET[sextet as usize]));
        }
    }
    encoded
}

/// `Base64UrlSafe::decodeNoPadding()`: refuses padding, a length no encoding has and unused bits
/// that are set.
fn base64_url_decode(encoded: &str) -> Option<Vec<u8>> {
    let (bytes, unused_bits) = decode_sextets(encoded, *b"-_")?;
    (encoded.len() % 4 != 1 && unused_bits == 0).then_some(bytes)
}

/// `Webauthn\Util\Base64::decode()`: either alphabet, padded or not.
fn base64_decode(encoded: &str) -> Option<Vec<u8>> {
    let encoded = encoded.trim_end_matches('=');
    let (bytes, _) = decode_sextets(encoded, *b"-_").or_else(|| decode_sextets(encoded, *b"+/"))?;
    Some(bytes)
}

/// The decoded bytes and the bits left over, with the alphabet's last two symbols.
fn decode_sextets(encoded: &str, last_symbols: [u8; 2]) -> Option<(Vec<u8>, u32)> {
    let mut bytes = Vec::with_capacity(encoded.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0;
    for symbol in encoded.bytes() {
        let sextet = match symbol {
            b'A'..=b'Z' => symbol - b'A',
            b'a'..=b'z' => symbol - b'a' + 26,
            b'0'..=b'9' => symbol - b'0' + 52,
            _ if symbol == last_symbols[0] => 62,
            _ if symbol == last_symbols[1] => 63,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(sextet);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some((bytes, buffer))
}

/// Laravel's non-debug exception JSON: `JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES |
/// JSON_UNESCAPED_UNICODE`, which `futago_laravel::json_api::model_not_found`'s compact body
/// does not match byte for byte.
fn exception_response(status: StatusCode, message: &str) -> Response {
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    (status, body).with_header("content-type", "application/json")
}

/// Koel's `Handler` answer to a guest on an `auth` route.
fn unauthenticated() -> PhpJson {
    let mut body = Map::new();
    body.insert("error".to_owned(), Value::from("Unauthenticated."));
    PhpJson(StatusCode::UNAUTHORIZED, Value::Object(body))
}

/// `PasskeyResource::toArray()`.
fn into_json(passkey: Passkey) -> Value {
    let mut fields = Map::new();
    for (key, value) in [
        ("type", Value::from("passkeys")),
        ("id", Value::from(passkey.id)),
        ("name", Value::from(passkey.name)),
        (
            "authenticator",
            Value::from(passkey.aaguid.as_deref().and_then(authenticator)),
        ),
        ("last_used_at", json_date(passkey.last_used_at)),
        ("created_at", json_date(passkey.created_at)),
    ] {
        fields.insert(key.to_owned(), value);
    }
    Value::Object(fields)
}

/// `Laravel\Passkeys\Passkey::authenticator()`: the label `resources/aaguids.php` gives the
/// credential's AAGUID. The all-zero AAGUID is in no entry, so it is `null` as PHP makes it.
fn authenticator(aaguid: &str) -> Option<&'static str> {
    let label = match aaguid {
        "a11a5faa-9f32-4b8c-8c5d-2f7d13e8c942" => "AliasVault",
        "ea9b8d66-4d01-1d21-3ce4-b6b48cb575d4" => "Google Password Manager",
        "adce0002-35bc-c60a-648b-0b25f1f05503" => "Chrome on Mac",
        "08987058-cadc-4b81-b6e1-30de50dcbe96"
        | "9ddd1817-af5a-4672-a2b9-3e3dd95000a9"
        | "6028b017-b1d4-4c02-b4b3-afcdafc96bb2" => "Windows Hello",
        "dd4ec289-e01d-41c9-bb89-70fa845d4bf2" => "iCloud Keychain (Managed)",
        "531126d6-e717-415c-9320-3d9aa6981239" => "Dashlane",
        "bada5566-a7aa-401f-bd96-45619a55120d" => "1Password",
        "b84e4048-15dc-4dd0-8640-f4f60813c8af" => "NordPass",
        "0ea242b4-43c4-4a1b-8b17-dd6d0b6baec6" => "Keeper",
        "891494da-2c90-4d31-a9cd-4eab0aed1309" => "Sésame",
        "f3809540-7f14-49c1-a8b3-8f813b225541" => "Enpass",
        "b5397666-4885-aa6b-cebf-e52262a439a2" => "Chromium Browser",
        "771b48fd-d3d4-4f74-9232-fc157ab0507a" => "Edge on Mac",
        "39a5647e-1853-446c-a1f6-a79bae9f5bc7" => "IDmelon",
        "d548826e-79b4-db40-a3d8-11116f7e8349" => "Bitwarden",
        "fbfc3007-154e-4ecc-8c0b-6e020557d7bd" => "Apple Passwords",
        "53414d53-554e-4700-0000-000000000000" => "Samsung Pass",
        "66a0ccb3-bd6a-191f-ee06-e375c50b9846" => "Thales Bio iOS SDK",
        "8836336a-f590-0921-301d-46427531eee6" => "Thales Bio Android SDK",
        "cd69adb5-3c7a-deb9-3177-6800ea6cb72a" => "Thales PIN Android SDK",
        "17290f1e-c212-34d0-1423-365d729f09d9" => "Thales PIN iOS SDK",
        "50726f74-6f6e-5061-7373-50726f746f6e" => "Proton Pass",
        "fdb141b2-5d84-443e-8a35-4698c205a502" => "KeePassXC",
        "eaecdef2-1c31-5634-8639-f1cbd9c00a08" => "KeePassDX",
        "cc45f64e-52a2-451b-831a-4edd8022a202" => "ToothPic Passkey Provider",
        "bfc748bb-3429-4faa-b9f9-7cfa9f3b76d0" => "iPasswords",
        "b35a26b2-8f6e-4697-ab1d-d44db4da28c6" => "Zoho Vault",
        "b78a0a55-6ef8-d246-a042-ba0f6d55050c" => "LastPass",
        "de503f9c-21a4-4f76-b4b7-558eb55c6f89" => "Devolutions",
        "22248c4c-7a12-46e2-9a41-44291b373a4d" => "LogMeOnce",
        "a10c6dd9-465e-4226-8198-c7c44b91c555" => "Kaspersky Password Manager",
        "d350af52-0351-4ba2-acd3-dfeeadc3f764" => "pwSafe",
        "d3452668-01fd-4c12-926c-83a4204853aa" => "Microsoft Password Manager",
        "6d212b28-a2c1-4638-b375-5932070f62e9" => "initial",
        "d49b2120-b865-4191-8cea-be84a52b0485" => "Heimlane Vault",
        "e8b7f4a2-c3d5-e6f7-890a-b1c2d3e4f567" => "Sherlocked",
        "d9be9d39-e6a6-4c28-a581-32b044d986e4" => "Sticky Password Manager",
        "70617373-7761-6c6c-6669-646f32303236" => "Passwall",
        "c9cadfc9-89a9-489e-a25a-c7e86a4d5f15" => "Burp Suite Navigation Recorder",
        _ => return None,
    };
    Some(label)
}

/// A Laravel `JsonResponse`: `Json` would leave `/` and other than ASCII unescaped, which
/// `json_encode` with Laravel's default options escapes.
struct PhpJson(StatusCode, Value);

impl IntoResponse for PhpJson {
    fn into_response(self) -> Response {
        let mut body = String::new();
        write_json(&mut body, &self.1);
        (self.0, body).with_header("content-type", "application/json")
    }
}

fn write_json(out: &mut String, value: &Value) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => {
            let _ = write!(out, "{number}");
        }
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
