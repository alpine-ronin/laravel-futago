use std::cmp::Ordering;
use std::collections::HashSet;
use std::time::Duration;

use futago_laravel::form_request::wrapped_input;
use laravel::config::Section;
use laravel::db;
use laravel::http::StatusCode;
use laravel::prelude::*;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq as _;

use super::profile::{php_json_response, php_truthy_str, unauthenticated};
use super::remote::KoelGlobals;
use crate::http::guards;
use crate::models::user::{self, AuditContext, PasskeyOwner, TwoFactor};

/// `PasskeyService::CEREMONY_TTL_SECONDS`.
const CEREMONY_TTL: Duration = Duration::from_secs(300);
/// The `passkeys.timeout` default of `laravel/passkeys`.
const TIMEOUT_MILLISECONDS: i64 = 60_000;
/// The COSE identifiers of the supported algorithms.
const ES256: i64 = -7;
const RS256: i64 = -257;

const INVALID_CREDENTIAL: &str = "Invalid passkey credential.";
const CHECK_TIMED_OUT: &str = "Passkey check timed out. Please try again.";
const ADDRESS_REJECTED: &str = "Passkeys can't be used from this address.";
const NOT_AN_ASSERTION: &str = "Unable to verify passkey. Please try again.";
const NOT_RECOGNIZED: &str = "Passkey not recognized. It may have been removed from your account.";
const VERIFICATION_REJECTED: &str = "Unable to verify this passkey.";

const BASE64_URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// The seconds a one-time password lasts.
const TOTP_PERIOD: i64 = 30;

/// How deep CBOR data may nest. PHP's 1000 would risk the stack, and authenticators nest 4 levels.
const CBOR_MAX_DEPTH: usize = 128;

/// The settings of `config/passkeys.php`.
#[derive(Clone, Section)]
pub struct PasskeysConfig {
    /// `passkeys.user_handle_secret`, `APP_KEY` by default.
    #[env("PASSKEYS_USER_HANDLE_SECRET")]
    user_handle_secret: Option<String>,
}

/// The query string's password, which `$request->input()` falls back to.
#[laravel::query]
struct PasswordQuery {
    password: Option<Value>,
}

/// Validation messages by field, in the order of the rules.
type FieldErrors = Vec<(&'static str, Vec<String>)>;

/// A field and the message of the `ValidationException` that refuses it.
type Refusal = (&'static str, &'static str);

/// The validated input: how the user confirms its identity.
enum Confirmation {
    Passkey(Value),
    Password {
        password: Option<String>,
        code: Option<String>,
    },
}

/// `RegistrationOptionsController` behind `auth`: `#[DisabledInDemo]` refuses everyone but admins,
/// then the user confirms its identity with a passkey, or with its password and two-factor code.
pub async fn store(
    koel: Section<KoelGlobals>,
    passkeys: Section<PasskeysConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };
    if koel.demo && user::role(user_id).await? != "admin" {
        return Ok(exception_response(
            StatusCode::FORBIDDEN,
            "This action is disabled in demo mode.",
        ));
    }

    let confirmation = match validated(&request).await? {
        Ok(confirmation) => confirmation,
        Err(errors) => return Ok(validation_errors(errors)),
    };
    let Some(owner) = user::find_passkey_owner(user_id).await? else {
        return Ok(unauthenticated());
    };

    match confirm_and_generate(&request, user_id, &owner, &confirmation, &passkeys).await {
        Ok(Ok(options)) => Ok(php_json_response(StatusCode::OK, &options)),
        Ok(Err((field, message))) => Ok(validation_errors(vec![(field, vec![message.to_owned()])])),
        Err(error) => {
            laravel::report(error);
            Ok(exception_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Server Error",
            ))
        }
    }
}

async fn confirm_and_generate(
    request: &Request,
    user_id: i64,
    owner: &PasskeyOwner,
    confirmation: &Confirmation,
    config: &PasskeysConfig,
) -> laravel::Result<Result<Value, Refusal>> {
    let confirmed = match confirmation {
        Confirmation::Passkey(credential) => confirm_with_passkey(request, user_id, credential)
            .await?
            .map_err(|message| ("credential", message)),
        Confirmation::Password { password, code } => {
            confirm_with_password(
                request,
                user_id,
                owner,
                password.as_deref(),
                code.as_deref(),
            )
            .await?
        }
    };

    match confirmed {
        Ok(()) => generate_options(user_id, owner, config).await.map(Ok),
        Err(refusal) => Ok(Err(refusal)),
    }
}

/// `PasskeyService::generateRegistrationOptions()`: the `PublicKeyCredentialCreationOptions` as
/// `WebAuthn::toBrowserArray()` gives them, also kept in the cache for the registration.
async fn generate_options(
    user_id: i64,
    owner: &PasskeyOwner,
    config: &PasskeysConfig,
) -> laravel::Result<Value> {
    let handle = user_handle(user_id, config)?;
    let relying_party_id = Origin::parse(&laravel::config().app.url)
        .map(|origin| origin.host)
        .ok_or_else(|| laravel::Error::msg("APP_URL has no host"))?;
    let exclude_credentials =
        db::query!("SELECT credential_id FROM passkeys WHERE user_id = {user_id}")
            .select_as::<String>()
            .await?
            .iter()
            .map(|credential_id| credential_descriptor(credential_id))
            .collect::<laravel::Result<Vec<_>>>()?;
    let algorithms = [ES256, RS256].map(|algorithm| {
        object([
            ("type", Value::from("public-key")),
            ("alg", Value::from(algorithm)),
        ])
    });

    let options = object([
        ("challenge", Value::from(base64_url_encode(&challenge()))),
        ("timeout", Value::from(TIMEOUT_MILLISECONDS)),
        (
            "rp",
            object([
                ("id", Value::from(relying_party_id.as_str())),
                ("name", Value::from(relying_party_id.as_str())),
            ]),
        ),
        (
            "user",
            object([
                ("id", Value::from(base64_url_encode(&handle))),
                ("name", Value::from(owner.email.as_str())),
                ("displayName", Value::from(owner.name.as_str())),
            ]),
        ),
        ("pubKeyCredParams", Value::from(algorithms.to_vec())),
        (
            "authenticatorSelection",
            object([
                ("requireResidentKey", Value::Bool(true)),
                ("userVerification", Value::from("required")),
                ("residentKey", Value::from("required")),
            ]),
        ),
        ("attestation", Value::from("none")),
        ("excludeCredentials", Value::Array(exclude_credentials)),
    ]);

    laravel::cache::put(
        &format!("passkey registration options.{user_id}"),
        &options,
        CEREMONY_TTL,
    )
    .await?;

    Ok(options)
}

/// `PasskeyAuthenticatable::getPasskeyUserHandle()`.
fn user_handle(user_id: i64, config: &PasskeysConfig) -> laravel::Result<[u8; 32]> {
    let secret = config
        .user_handle_secret
        .clone()
        .or_else(|| laravel::config().app.key.clone())
        .ok_or_else(|| laravel::Error::msg("No passkey user handle secret has been specified."))?;
    Ok(user::hmac_sha256(
        secret.as_bytes(),
        format!("users|{user_id}").as_bytes(),
    ))
}

/// `random_bytes(32)`: the SHA-256 of 64 random alphanumeric characters (about 380 bits).
fn challenge() -> [u8; 32] {
    Sha256::digest(laravel::str::random(64).as_bytes()).into()
}

/// A `PublicKeyCredentialDescriptor` without transports.
fn credential_descriptor(credential_id: &str) -> laravel::Result<Value> {
    let id = base64_url_decode(credential_id)
        .ok_or_else(|| laravel::Error::msg("a passkey credential_id is not unpadded base64url"))?;
    Ok(object([
        ("type", Value::from("public-key")),
        ("id", Value::from(base64_url_encode(&id))),
    ]))
}

/// `PasskeyService::confirmIdentityWithPassword()`.
async fn confirm_with_password(
    request: &Request,
    user_id: i64,
    owner: &PasskeyOwner,
    password: Option<&str>,
    code: Option<&str>,
) -> laravel::Result<Result<(), Refusal>> {
    let hash = owner
        .password
        .as_deref()
        .filter(|hash| php_truthy_str(hash));
    let is_passwordless = owner.sso_provider.as_deref() == Some("Reverse Proxy") || hash.is_none();
    if is_passwordless && !owner.has_passkeys {
        return Ok(Ok(()));
    }

    let is_correct = match (password.filter(|password| php_truthy_str(password)), hash) {
        (Some(password), Some(hash)) => laravel::hash::check(password, hash).await,
        _ => false,
    };
    if !is_correct {
        return Ok(Err(("password", "Wrong password.")));
    }

    let Some(mut two_factor) = user::two_factor(user_id)
        .await?
        .filter(|two_factor| two_factor.confirmed)
    else {
        return Ok(Ok(()));
    };
    let audit = AuditContext {
        user_id: Some(user_id),
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    let is_verified = match code.filter(|code| php_truthy_str(code)) {
        Some(code) => verify_two_factor(user_id, &mut two_factor, code, &audit).await?,
        None => false,
    };

    Ok(if is_verified {
        Ok(())
    } else {
        Err(("code", "Wrong two-factor code."))
    })
}

/// `PasskeyService::confirmIdentityWithPasskey()`, or the message of the exception it throws. The
/// options are spent whatever comes next, but for an unreadable credential.
async fn confirm_with_passkey(
    request: &Request,
    user_id: i64,
    credential: &Value,
) -> laravel::Result<Result<(), &'static str>> {
    let Some(credential) = Credential::from_json(credential) else {
        return Ok(Err(INVALID_CREDENTIAL));
    };
    let key = format!("passkey confirmation options.{user_id}");
    let Some(options) = laravel::cache::pull::<Value>(&key).await? else {
        return Ok(Err(CHECK_TIMED_OUT));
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
        return Ok(Err(ADDRESS_REJECTED));
    }

    let options = VerificationOptions::from_json(&options, relying_party_id)
        .ok_or_else(|| laravel::Error::msg("the passkey confirmation options are unreadable"))?;
    let Some(assertion) = &credential.assertion else {
        return Ok(Err(NOT_AN_ASSERTION));
    };
    // `CheckAllowedOrigins` compares again, this time minding the case.
    let is_exact_origin = origin.is_some_and(|origin| origins.contains(&origin));

    let credential_id = base64_url_encode(&credential.id);
    db::transaction(async |_| {
        let passkey = db::query!(
            "SELECT id, user_id::bigint AS user_id, credential::text AS credential \
             FROM passkeys WHERE credential_id = {credential_id} LIMIT 1 FOR UPDATE"
        )
        .select_one_as::<StoredPasskey>()
        .await?;
        let Some(passkey) = passkey.filter(|passkey| passkey.user_id == user_id) else {
            return Ok(Err(NOT_RECOGNIZED));
        };

        let mut record: Map<String, Value> = serde_json::from_str(&passkey.credential)?;
        if !is_exact_origin
            || !verify_assertion(&credential.client_data, assertion, &options, &record)?
        {
            return Ok(Err(VERIFICATION_REJECTED));
        }

        let data = &assertion.authenticator_data;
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

        let (id, record) = (passkey.id, user::php_json_encode(&Value::Object(record)));
        let seconds = laravel::now().timestamp().as_second();
        db::query!(
            "UPDATE passkeys SET credential = CAST({record} AS json), \
             last_used_at = to_timestamp({seconds}) AT TIME ZONE 'UTC', \
             updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' WHERE id = {id}"
        )
        .update()
        .await?;

        Ok(Ok(()))
    })
    .await
}

#[derive(db::FromRow)]
struct StoredPasskey {
    id: i64,
    user_id: i64,
    credential: String,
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

/// `PasskeyRegistrationOptionsRequest`'s input, or its messages by field.
async fn validated(request: &Request) -> laravel::Result<Result<Confirmation, FieldErrors>> {
    if input_shape(request, "credential").is_some() {
        return Ok(validated_credential(request).map(Confirmation::Passkey));
    }

    let password = nullable_string(password_input(request).await?);
    let code = nullable_string(input(request, "code"));
    Ok(match (password, code) {
        (Some(password), Some(code)) => Ok(Confirmation::Password { password, code }),
        (password, code) => Err([("password", password.is_none()), ("code", code.is_none())]
            .into_iter()
            .filter(|(_, failed)| *failed)
            .map(|(field, _)| (field, vec![format!("The {field} must be a string.")]))
            .collect()),
    })
}

/// A `nullable`, `string` field: `None` when it is neither.
fn nullable_string(value: Value) -> Option<Option<String>> {
    match value {
        Value::Null => Some(None),
        Value::String(string) => Some(Some(string)),
        _ => None,
    }
}

/// `$request->password`, which `wrapped_input()` would trim where `TrimStrings` leaves it alone.
async fn password_input(request: &Request) -> laravel::Result<Value> {
    if input_shape(request, "password") == Some(true) {
        return Ok(Value::Array(Vec::new()));
    }

    // PHP reads a body it can't decode as no input.
    let mut body: Map<String, Value> = request.parse().unwrap_or_default();
    if let Some(password) = body.remove("password") {
        return Ok(password);
    }
    let query: PasswordQuery = request.query().await?;
    Ok(query.password.unwrap_or_default())
}

/// `CarriesPasskeyCredential::credentialRules()`: the credential, or its messages by field. A
/// failed `required` stops the field's other rules, and only them.
fn validated_credential(request: &Request) -> Result<Value, FieldErrors> {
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

    if errors.is_empty() {
        Ok(credential)
    } else {
        Err(errors)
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
    if input_shape(request, field) == Some(true) {
        return Value::Object(input);
    }
    input.remove("0").unwrap_or_default()
}

/// Whether the input is an array, `None` when `$request->has($field)` is false. The body's value
/// wins over the query string's.
fn input_shape(request: &Request, field: &str) -> Option<bool> {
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

    from_body.or_else(|| last_value_is_array(request.uri().query().unwrap_or_default(), field))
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

        let is_es256 = parameter(3) == Some(&Cbor::Int(i128::from(ES256)));
        let is_rs256 = parameter(3) == Some(&Cbor::Int(i128::from(RS256)));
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

/// `TwoFactorAuthenticator::verify()`: a one-time password, or a recovery code, which is consumed
/// in a save of its own, with its own audit.
async fn verify_two_factor(
    user_id: i64,
    two_factor: &mut TwoFactor,
    code: &str,
    audit: &AuditContext,
) -> laravel::Result<bool> {
    if let Some(secret) = two_factor.secret()?.filter(|secret| php_truthy_str(secret))
        && verify_totp(&secret, code, laravel::now().timestamp().as_second())?
    {
        return Ok(true);
    }

    let mut recovery_codes = two_factor.recovery_codes()?;
    let code = normalize_recovery_code(code);
    let Some(index) = recovery_codes
        .iter()
        .position(|stored| stored.as_str() == Some(code.as_str()))
    else {
        return Ok(false);
    };
    recovery_codes.remove(index);
    user::save_recovery_codes(user_id, two_factor, Value::Array(recovery_codes), audit).await?;
    Ok(true)
}

/// `TwoFactorAuthenticator::normalizeRecoveryCode()`, whose `\s` is ASCII only and includes the
/// vertical tab.
fn normalize_recovery_code(code: &str) -> String {
    let characters: Vec<char> = code
        .chars()
        .filter(|character| !matches!(character, ' ' | '\t'..='\r'))
        .collect();
    characters
        .chunks(4)
        .map(String::from_iter)
        .collect::<Vec<_>>()
        .join(" ")
}

/// `TwoFactorAuth::verifyCode()`: the current password, the previous or the next one. All three
/// are compared whichever matches, against timing attacks.
fn verify_totp(secret: &str, code: &str, timestamp: i64) -> laravel::Result<bool> {
    let key = base32_decode(secret)?;
    let slice = timestamp.div_euclid(TOTP_PERIOD);
    let is_valid = [slice - 1, slice, slice + 1]
        .into_iter()
        .map(|slice| totp(&key, slice).as_bytes().ct_eq(code.as_bytes()))
        .fold(subtle::Choice::from(0), |valid, matches| valid | matches);
    Ok(is_valid.into())
}

/// RFC 6238 with SHA-1 and 6 digits.
fn totp(key: &[u8], slice: i64) -> String {
    let hash = hmac_sha1(key, &slice.to_be_bytes());
    let offset = usize::from(hash[19] & 0x0f);
    let value = u32::from_be_bytes([
        hash[offset],
        hash[offset + 1],
        hash[offset + 2],
        hash[offset + 3],
    ]);
    format!("{:06}", (value & 0x7fff_ffff) % 1_000_000)
}

/// `TwoFactorAuth::base32Decode()`: `=` is skipped anywhere, and so are the last bits when they
/// don't make a byte.
fn base32_decode(secret: &str) -> laravel::Result<Vec<u8>> {
    let mut decoded = Vec::with_capacity(secret.len() * 5 / 8);
    let (mut buffer, mut bits) = (0_u32, 0);
    for character in secret.bytes().filter(|character| *character != b'=') {
        let Some(value) = (0_u32..)
            .zip(BASE32)
            .find_map(|(value, letter)| (*letter == character).then_some(value))
        else {
            return Err(laravel::Error::msg("Invalid base32 string"));
        };
        buffer = (buffer << 5) | value;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            decoded.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Ok(decoded)
}

/// RFC 2104 HMAC over SHA-1.
fn hmac_sha1(key: &[u8], message: &[u8]) -> [u8; 20] {
    let mut block = [0_u8; 64];
    if key.len() > block.len() {
        block[..20].copy_from_slice(&sha1(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }

    let mut inner = block.map(|byte| byte ^ 0x36).to_vec();
    inner.extend_from_slice(message);
    let mut outer = block.map(|byte| byte ^ 0x5c).to_vec();
    outer.extend_from_slice(&sha1(&inner));
    sha1(&outer)
}

/// FIPS 180-4 SHA-1. The `sha1` crate is not a dependency of this app, and
/// `futago_laravel::legacy_rate_limiter::sha1_hex` only takes UTF-8, which an HMAC block is not.
fn sha1(message: &[u8]) -> [u8; 20] {
    let mut padded = message.to_vec();
    padded.push(0x80);
    padded.resize(padded.len().next_multiple_of(64), 0);
    if padded.len() < message.len() + 9 {
        padded.resize(padded.len() + 64, 0);
    }
    let length_at = padded.len() - 8;
    padded[length_at..].copy_from_slice(&(message.len() as u64 * 8).to_be_bytes());

    let mut state: [u32; 5] = [
        0x6745_2301,
        0xefcd_ab89,
        0x98ba_dcfe,
        0x1032_5476,
        0xc3d2_e1f0,
    ];
    for block in padded.as_chunks::<64>().0 {
        let mut words = [0_u32; 80];
        for (word, bytes) in words.iter_mut().zip(block.as_chunks::<4>().0) {
            *word = u32::from_be_bytes(*bytes);
        }
        for i in 16..80 {
            words[i] = (words[i - 3] ^ words[i - 8] ^ words[i - 14] ^ words[i - 16]).rotate_left(1);
        }

        let [mut a, mut b, mut c, mut d, mut e] = state;
        for (round, word) in words.into_iter().enumerate() {
            let (mixed, constant) = match round {
                0..20 => ((b & c) | (!b & d), 0x5a82_7999),
                20..40 => (b ^ c ^ d, 0x6ed9_eba1),
                40..60 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6_u32),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(mixed)
                .wrapping_add(e)
                .wrapping_add(constant)
                .wrapping_add(word);
            (a, b, c, d, e) = (next, a, b.rotate_left(30), c, d);
        }
        for (total, value) in state.iter_mut().zip([a, b, c, d, e]) {
            *total = total.wrapping_add(value);
        }
    }

    let mut hash = [0_u8; 20];
    for (bytes, value) in hash.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        *bytes = value.to_be_bytes();
    }
    hash
}

#[cfg(test)]
mod tests {
    use futago_laravel::legacy_rate_limiter::sha1_hex;

    use super::*;

    /// RFC 6979, appendix A.2.5: the P-256 key and its signatures of two messages with SHA-256.
    const X: &str = "60fed4ba255a9d31c961eb74c6356d68c049b8923b61fa6ce669622e60f29fb6";
    const Y: &str = "7903fe1008b8bc99a41ae9e95628bc64f2f1b20c2d7e9f5177a3c294d4462299";
    const SAMPLE: &str = "efd48b2aacb6a8fd1140dd9cd45e81d69d2c877b56aaf991c34d0ea84eaf3716\
                          f7cb1c942d657c41d436c7a1b6e29f65f3e900dbb9aff4064dc4ab2f843acda8";
    const TEST: &str = "f1abb023518351cd71d881567b1ea663ed3efcf6c5132b354f28d3b0b7d38367\
                        019f4113742a2b14bd25926b49c649155f267e60d3814b4c0cc84250e46f0083";

    fn es256_key() -> PublicKey {
        PublicKey::Es256 {
            x: hex::decode(X).unwrap(),
            y: hex::decode(Y).unwrap(),
        }
    }

    #[test]
    fn es256_verifies_rfc_6979_signatures_and_nothing_else() {
        let key = es256_key();
        let sample = hex::decode(SAMPLE).unwrap();
        assert!(key.verify(b"sample", &sample).unwrap());
        assert!(
            key.verify(b"test", &hex::decode(TEST).unwrap()).unwrap(),
            "an integer with a leading zero"
        );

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
        let der = [
            b"\x30\x46\x02\x21\0",
            &sample[..32],
            b"\x02\x21\0",
            &sample[32..],
        ]
        .concat();
        assert!(es256_key().verify(b"sample", &der).unwrap());

        let negative = [
            b"\x30\x44\x02\x20",
            &sample[..32],
            b"\x02\x20",
            &sample[32..],
        ]
        .concat();
        let trailing = [&der[..], &[0]].concat();
        for malformed in [&b""[..], b"signature", &der[..60], &negative, &trailing] {
            assert!(es256_key().verify(b"sample", malformed).is_err());
        }
    }

    /// A key made for one signature: 2⁶⁸³ is the cube root of the encoded message modulo
    /// `2²⁰⁴⁹ - encoded message`.
    fn rs256_key_and_signature(message: &[u8]) -> (PublicKey, Vec<u8>) {
        const SIZE: usize = 257;
        let digest_info = hex::decode("3031300d060960864801650304020105000420").unwrap();
        let mut encoded = vec![0, 1];
        encoded.resize(SIZE - 32 - digest_info.len() - 1, 0xff);
        encoded.push(0);
        encoded.extend(digest_info);
        encoded.extend(Sha256::digest(message));

        let mut borrow = 0;
        let mut modulus = vec![0; SIZE];
        for index in (0..SIZE).rev() {
            let minuend = if index == 0 { 2 } else { 0 };
            let difference = minuend - i16::from(encoded[index]) - borrow;
            borrow = i16::from(difference < 0);
            modulus[index] = difference.rem_euclid(256) as u8;
        }
        let mut signature = vec![0; SIZE];
        signature[SIZE - 1 - 683 / 8] = 1 << (683 % 8);

        let key = PublicKey::Rs256 {
            modulus,
            exponent: vec![3],
        };
        (key, signature)
    }

    #[test]
    fn rs256_verifies_the_encoded_message_and_nothing_else() {
        let message = (0_u8..)
            .map(|byte| [byte])
            .find(|message| Sha256::digest(message)[31] & 1 == 1)
            .unwrap();
        let (key, signature) = rs256_key_and_signature(&message);

        assert!(key.verify(&message, &signature).unwrap());
        assert!(!key.verify(b"another message", &signature).unwrap());
        assert!(!key.verify(&message, &signature[1..]).unwrap());
        let mut forged = signature.clone();
        forged[256] ^= 1;
        assert!(!key.verify(&message, &forged).unwrap());

        let PublicKey::Rs256 { modulus, .. } = key else {
            unreachable!("the key was made with RS256")
        };
        for exponent in [vec![1], vec![2], vec![0xff; 33]] {
            let key = PublicKey::Rs256 {
                modulus: modulus.clone(),
                exponent,
            };
            assert!(!key.verify(&message, &signature).unwrap());
        }
        let short = PublicKey::Rs256 {
            modulus: vec![0xff; 128],
            exponent: vec![1, 0, 1],
        };
        assert!(short.verify(&message, &signature).is_err());
    }

    #[test]
    fn hmac_sha1_and_one_time_passwords_match_their_rfcs() {
        for length in 0..130 {
            let message = "a".repeat(length);
            let hash = hex::encode(sha1(message.as_bytes()));
            assert_eq!(hash, sha1_hex(&message), "{length} bytes");
        }
        // RFC 2202, test case 6.
        let message = b"Test Using Larger Than Block-Size Key - Hash Key First";
        assert_eq!(
            hex::encode(hmac_sha1(&[0xaa; 80], message)),
            "aa4ae5e15272d00e95705637ce8a3b55ed402112"
        );
        // RFC 6238's `12345678901234567890`; the code is the one of the period from 30 to 59.
        let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        for (timestamp, is_valid) in [(0, true), (89, true), (90, false)] {
            assert_eq!(verify_totp(secret, "287082", timestamp).unwrap(), is_valid);
        }
    }
}
