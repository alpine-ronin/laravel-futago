use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::time::Duration;

use futago_laravel::ammonia;
use futago_laravel::cast::php_number_string;
use futago_laravel::form_request::wrapped_input;
use futago_laravel::image::codecs::avif::AvifEncoder;
use futago_laravel::image::{self, imageops::FilterType};
use futago_laravel::legacy_rate_limiter::sha1_hex;
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php;
use laravel::config::Section;
use laravel::db;
use laravel::http::{StatusCode, client};
use laravel::prelude::*;
use serde_json::{Map, Value};
use subtle::ConstantTimeEq;

use super::oidc::OidcSso;
use super::playlist::ImagesDisk;
use super::profile::{ProfileConfig, php_truthy_str, unauthenticated};
use crate::http::guards;
use crate::models::license::{self, STATUS_CACHE_TTL, UNKNOWN_STATUS_CACHE_TTL};
use crate::models::organization;
use crate::models::user::{self as users, AuditContext, SsoUser, php_json_encode};

/// `ValidateLicenseRequest`'s endpoint on `LemonSqueezyConnector`.
const VALIDATE_LICENSE_URL: &str = "https://licenses.koel.dev/v1/licenses/validate";

/// The provider's name in `users.sso_provider`.
const PROVIDER: &str = "OpenID Connect";

/// `Cache::forever()`, which laravel-rust's cache lacks: ten years.
const FOREVER: Duration = Duration::from_secs(10 * 365 * 24 * 60 * 60);

/// The expiry PHP's `file` store writes for `Cache::forever()`.
const FOREVER_EXPIRY: i64 = 9_999_999_999;

/// How long a two-factor login token lives, in seconds.
const LOGIN_TOKEN_SECONDS: u32 = 5 * 60;

/// `ImageWritingConfig::make(maxWidth: 480)`.
const AVATAR_MAX_WIDTH: u32 = 480;
const AVATAR_QUALITY: u8 = 80;
/// The encoder's effort, from 1 (slowest) to 10.
const AVATAR_ENCODING_SPEED: u8 = 8;

/// `config('koel.sso')`.
#[derive(Clone, Section)]
pub struct SsoConfig {
    #[env("SSO_DEFAULT_ROLE", default = "")]
    default_role: String,
}

impl SsoConfig {
    /// `Role::tryFrom(strtolower($role)) ?? Role::default()`.
    fn default_role(&self) -> &'static str {
        match self.default_role.to_ascii_lowercase().as_str() {
            "admin" => "admin",
            "manager" => "manager",
            "guest" => "guest",
            _ => "user",
        }
    }
}

/// `OpenIDConnectCallbackController`, `#[RequiresPlus]`: on the community license
/// `RestrictPlusFeatures` calls `abort(404)` before anything reads the callback. With Koel Plus, the
/// provider's user is created or updated, then the page hands its tokens, or the token of the
/// two-factor challenge, to the window that opened it.
pub async fn show(
    session: Session,
    oidc: Section<OidcSso>,
    sso: Section<SsoConfig>,
    images: Section<ImagesDisk>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    if !is_plus().await? {
        return Ok((StatusCode::NOT_FOUND, "{\n    \"message\": \"\"\n}")
            .with_header("content-type", "application/json"));
    }

    let sso_user = provider_user(&session, &oidc, &request).await?;

    let signed_in_id = guards::user_id(&request).await?;
    let audit = AuditContext {
        user_id: signed_in_id,
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    let user_id = match users::find_by_sso(&sso_user).await? {
        Some(user) => {
            users::update_from_sso(&user, &sso_user, &audit).await?;
            user.id
        }
        None => {
            let organization = organization::current(signed_in_id).await?;
            let avatar = match sso_user.avatar.as_deref().filter(|url| php_truthy_str(url)) {
                Some(avatar) => Some(stored_avatar(avatar, &images, &profile)?),
                None => None,
            };
            let user_id =
                users::create_from_sso(&sso_user, avatar.as_deref(), &organization.id, &audit)
                    .await?;
            organization::claim_ownership(&organization, user_id).await?;
            users::sync_role(user_id, sso.default_role()).await?;
            user_id
        }
    };

    if users::has_two_factor(user_id).await?.unwrap_or(false) {
        let login_token = generate_two_factor_login_token(user_id).await?;
        return Ok(callback_page([
            ("two_factor", Value::Bool(true)),
            ("login_token", Value::from(login_token)),
        ]));
    }
    if users::is_pending_deletion(user_id).await?.unwrap_or(false) {
        if request.expects_json() {
            return Ok(unauthenticated());
        }
        // `redirect()->guest('/')`.
        session.put("url.intended", request.full_url());
        return Ok(Redirect::to("/").into_response());
    }

    let api_token = users::create_token(user_id, r#"["*"]"#).await?;
    let audio_token = users::create_token(user_id, r#"["audio"]"#).await?;
    remember_audio_token(&api_token, &audio_token).await?;

    Ok(callback_page([
        ("token", Value::from(api_token)),
        ("audio-token", Value::from(audio_token)),
    ]))
}

/// `view('sso-callback')`. The tokens hold none of the characters Blade's `@json` escapes besides
/// those of `json_encode()`.
fn callback_page<const N: usize>(login_response: [(&str, Value); N]) -> Response {
    let login_response = Map::from_iter(login_response.map(|(key, value)| (key.to_owned(), value)));
    let login_response = php_json_encode(&Value::Object(login_response));
    let page = format!(
        r#"<!doctype html>
<html lang="en">
<head>
    <meta charset="UTF-8">
    <title>SSO Callback | Koel</title>
    <script>
        window.opener.postMessage({login_response}, window.location.origin)
        window.close()
    </script>
</head>
</html>
"#
    );
    (StatusCode::OK, page).with_header("content-type", "text/html; charset=utf-8")
}

/// `SsoUser::fromSocialite(Socialite::driver('oidc')->user(), 'OpenID Connect')`: checks the
/// session's `state`, then exchanges the code for a token and the token for the user's claims. Each
/// failure is a server error, as Socialite's exceptions are.
async fn provider_user(
    session: &Session,
    oidc: &OidcSso,
    request: &Request,
) -> laravel::Result<SsoUser> {
    let (Some(issuer), Some(client_id), Some(client_secret)) =
        (&oidc.issuer, &oidc.client_id, &oidc.client_secret)
    else {
        return Err(laravel::Error::msg("services.oidc is not configured"));
    };

    let state: String = session.pull("state").unwrap_or_default();
    let sent_state = input_string(request, "state").unwrap_or_default();
    let is_valid = bool::from(state.as_bytes().ct_eq(sent_state.as_bytes()));
    if !php_truthy_str(&state) || !is_valid {
        return Err(laravel::Error::msg("The SSO callback's state is invalid."));
    }

    let separator = if issuer.ends_with('/') { "" } else { "/" };
    let discovery: Value = client::get(format!(
        "{issuer}{separator}.well-known/openid-configuration"
    ))
    .timeout(10.seconds())
    .ensure_successful()
    .await?
    .json()?;

    let redirect_uri = format!("{}/auth/oidc/callback", request.origin());
    let code = input_string(request, "code");
    let mut fields = vec![
        ("grant_type", "authorization_code"),
        ("client_id", client_id.as_str()),
        ("client_secret", client_secret.as_str()),
    ];
    if let Some(code) = &code {
        fields.push(("code", code));
    }
    fields.push(("redirect_uri", &redirect_uri));
    let tokens: Value = client::post(required_str(&discovery, "token_endpoint")?)
        .header("accept", "application/json")
        .form(fields)
        .ensure_successful()
        .await?
        .json()?;

    let claims: Value = client::get(required_str(&discovery, "userinfo_endpoint")?)
        .token(required_str(&tokens, "access_token")?)
        .timeout(10.seconds())
        .ensure_successful()
        .await?
        .json()?;

    sso_user(&claims)
}

/// `$request->input($field)` of a string, trimmed, `None` when it is blank.
fn input_string(request: &Request, field: &str) -> Option<String> {
    wrapped_input(request, field)
        .get("0")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn required_str<'a>(document: &'a Value, key: &str) -> laravel::Result<&'a str> {
    document[key]
        .as_str()
        .ok_or_else(|| laravel::Error::msg(format!("The OpenID Connect provider sent no {key}.")))
}

/// `Provider::mapUserToObject()`, then `SsoUser`'s constructor, which refuses a user without an
/// id, a name or a verified email.
fn sso_user(claims: &Value) -> laravel::Result<SsoUser> {
    let name = ["name", "preferred_username", "email", "sub"]
        .into_iter()
        .map(|claim| &claims[claim])
        .find(|value| is_filled(value))
        .unwrap_or(&Value::Null);
    let email = if claims["email_verified"] == Value::Bool(true) {
        &claims["email"]
    } else {
        &Value::Null
    };
    let avatar = match &claims["picture"] {
        Value::Null => None,
        picture => Some(string_argument(picture, "picture")?),
    };

    Ok(SsoUser {
        provider: PROVIDER,
        id: string_argument(&claims["sub"], "sub")?,
        email: string_argument(email, "verified email")?,
        name: string_argument(name, "name")?,
        avatar,
    })
}

/// Laravel's `filled()`.
fn is_filled(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(string) => !string.trim().is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
        Value::Bool(_) | Value::Number(_) => true,
    }
}

/// A claim passed to a `string` parameter without strict types; the others are a `TypeError`.
fn string_argument(value: &Value, claim: &str) -> laravel::Result<String> {
    match value {
        Value::String(string) => Ok(string.clone()),
        Value::Number(number) => Ok(php_number_string(number)),
        Value::Bool(true) => Ok("1".to_owned()),
        Value::Bool(false) => Ok(String::new()),
        Value::Null | Value::Array(_) | Value::Object(_) => Err(laravel::Error::msg(format!(
            "The OpenID Connect provider sent no {claim}."
        ))),
    }
}

/// `UserService::maybeStoreAvatar()`: a URL is kept, an inline image goes to the `images` disk. PHP
/// also reads the claim as the path of a server file, which a provider has no business naming: that
/// fails here.
fn stored_avatar(
    avatar: &str,
    images: &ImagesDisk,
    profile: &ProfileConfig,
) -> laravel::Result<String> {
    if avatar.starts_with("http://") || avatar.starts_with("https://") {
        return Ok(avatar.to_owned());
    }
    if images.driver != "local" {
        return Err(laravel::Error::msg(
            "Only the local driver of the images disk is supported.",
        ));
    }
    let bytes = avatar
        .strip_prefix("data:")
        .and_then(|data| data.split_once("base64,"))
        .and_then(|(_, encoded)| base64_decode(encoded))
        .ok_or_else(|| laravel::Error::msg("The SSO avatar is neither a URL nor an image."))?;

    let (contents, extension) = if avatar.starts_with("data:image/svg+xml;base64,") {
        (sanitize_svg(&bytes)?.into_bytes(), "svg")
    } else {
        (encode_avatar(&bytes)?, "avif")
    };
    let file_name = format!("{}.{extension}", laravel::str::ulid()).to_lowercase();
    let directory = laravel::config()
        .app
        .public_path(profile.image_storage_dir.trim_start_matches('/'));
    fs::create_dir_all(&directory)?;
    fs::write(directory.join(&file_name), contents)?;

    Ok(file_name)
}

/// `ImageWriter::encode()`: scaled down to the avatar's width, in PHP's preferred format.
fn encode_avatar(bytes: &[u8]) -> laravel::Result<Vec<u8>> {
    let mut avatar = image::load_from_memory(bytes)?;
    if avatar.width() > AVATAR_MAX_WIDTH {
        avatar = avatar.resize(AVATAR_MAX_WIDTH, u32::MAX, FilterType::Lanczos3);
    }

    let mut encoded = Vec::new();
    avatar
        .to_rgba8()
        .write_with_encoder(AvifEncoder::new_with_speed_quality(
            &mut encoded,
            AVATAR_ENCODING_SPEED,
            AVATAR_QUALITY,
        ))?;
    Ok(encoded)
}

/// `SvgSanitizer::sanitize()`, with a shorter allowlist than `enshrined/svg-sanitize`'s: shapes,
/// text and gradients, without styles nor links.
fn sanitize_svg(bytes: &[u8]) -> laravel::Result<String> {
    let clean = ammonia::Builder::new()
        .tags(HashSet::from([
            "svg",
            "g",
            "defs",
            "title",
            "desc",
            "path",
            "rect",
            "circle",
            "ellipse",
            "line",
            "polyline",
            "polygon",
            "text",
            "tspan",
            "linearGradient",
            "radialGradient",
            "stop",
            "clipPath",
        ]))
        .tag_attributes(std::collections::HashMap::new())
        .generic_attributes(HashSet::from([
            "xmlns",
            "viewBox",
            "width",
            "height",
            "id",
            "x",
            "y",
            "x1",
            "y1",
            "x2",
            "y2",
            "cx",
            "cy",
            "r",
            "rx",
            "ry",
            "dx",
            "dy",
            "d",
            "points",
            "transform",
            "offset",
            "fill",
            "fill-opacity",
            "fill-rule",
            "stroke",
            "stroke-width",
            "stroke-linecap",
            "stroke-linejoin",
            "stroke-opacity",
            "opacity",
            "stop-color",
            "stop-opacity",
            "clip-path",
            "clip-rule",
            "gradientUnits",
            "gradientTransform",
            "font-family",
            "font-size",
            "font-weight",
            "text-anchor",
            "dominant-baseline",
            "alignment-baseline",
        ]))
        .clean(std::str::from_utf8(bytes)?)
        .to_string();

    let svg = clean
        .find("<svg")
        .map(|start| clean[start..].to_owned())
        .ok_or_else(|| laravel::Error::msg("Invalid SVG file."))?;
    Ok(svg)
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

/// `AuthenticationService::generateTwoFactorLoginToken()`. As long as the PHP app is there, the
/// token goes to its file cache, where its two-factor challenge reads it; without it, to this
/// app's cache.
async fn generate_two_factor_login_token(user_id: i64) -> laravel::Result<String> {
    let token = laravel::str::random(32);
    let plain_key = format!("koel-hash:two-factor login token.{token}");
    let key = db::query!("SELECT md5({plain_key})")
        .select_one_as::<String>()
        .await?
        .ok_or_else(|| laravel::Error::msg("PostgreSQL computed no MD5"))?;

    match legacy_session::config() {
        Some(config) => {
            let encrypted = config.encrypt(&php::serialize(&php::Value::Int(user_id)));
            let expiry = laravel::now().timestamp().as_second() + i64::from(LOGIN_TOKEN_SECONDS);
            legacy_cache_put(config, &key, &encrypted, expiry)?;
        }
        None => {
            let encrypted = laravel::crypt::encrypt(user_id)?;
            let lifetime = Duration::from_secs(u64::from(LOGIN_TOKEN_SECONDS));
            laravel::cache::put(&key, &encrypted, lifetime).await?;
        }
    }

    Ok(token)
}

/// `Cache::forever("app.composite-tokens.$apiToken", $audioToken)`, in this app's cache for its
/// logout routes, and in the PHP app's for the password change it still serves.
async fn remember_audio_token(api_token: &str, audio_token: &str) -> laravel::Result<()> {
    let key = format!("app.composite-tokens.{api_token}");
    laravel::cache::put(&key, audio_token, FOREVER).await?;

    if let Some(config) = legacy_session::config()
        && let Err(error) = legacy_cache_put(config, &key, audio_token, FOREVER_EXPIRY)
    {
        laravel::report(error);
    }

    Ok(())
}

/// `Cache::put()` of a string on the PHP app's `file` store: the 10-digit expiry, then the
/// serialized value.
fn legacy_cache_put(config: &LegacyConfig, key: &str, value: &str, expiry: i64) -> io::Result<()> {
    let hash = sha1_hex(key);
    let directory = config.cache().join(&hash[..2]).join(&hash[2..4]);
    fs::create_dir_all(&directory)?;

    let mut contents = format!("{expiry:010}").into_bytes();
    contents.extend(php::serialize(&php::Value::from(value)));

    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(&hash))?;
    file.lock()?;
    file.set_len(0)?;
    file.write_all(&contents)
}

/// `LicenseService::isPlus()`, as `activate_license` checks it: whether the latest license is
/// valid, asking the license API when its status is not cached.
async fn is_plus() -> laravel::Result<bool> {
    let Some(license) = license::latest().await? else {
        return Ok(false);
    };
    if let Some(is_valid) = license::cached_status(license.id).await? {
        return Ok(is_valid);
    }

    let Ok(serialized_key) = license.decrypt_key() else {
        license::cache_status(license.id, false, STATUS_CACHE_TTL).await?;
        return Ok(false);
    };
    let (key, instance_id) = match license.credentials(&serialized_key) {
        Ok(credentials) => credentials,
        Err(error) => {
            laravel::report(error);
            return Ok(false);
        }
    };

    let validation = client::post(VALIDATE_LICENSE_URL)
        .header("accept", "application/json")
        .form([
            ("license_key", key.as_str()),
            ("instance_id", instance_id.as_str()),
        ])
        .ensure_successful()
        .await;
    let response = match validation {
        Ok(response) => response,
        Err(client::Error::Status(response)) if matches!(response.status().as_u16(), 400 | 404) => {
            license::cache_status(license.id, false, STATUS_CACHE_TTL).await?;
            return Ok(false);
        }
        Err(error) => {
            laravel::report(error);
            license::cache_status(license.id, false, UNKNOWN_STATUS_CACHE_TTL).await?;
            return Ok(false);
        }
    };

    match store_validated(&response).await {
        Ok(license_id) => {
            license::cache_status(license_id, true, STATUS_CACHE_TTL).await?;
            Ok(true)
        }
        Err(error) => {
            laravel::report(error);
            Ok(false)
        }
    }
}

async fn store_validated(response: &client::Response) -> laravel::Result<i64> {
    license::update_or_create(&response.json()?).await
}
