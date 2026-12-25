use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{self, Cursor, Write as _};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use futago_laravel::ammonia;
use futago_laravel::cast::{php_float_string, php_int, php_number_string, php_string_to_int};
use futago_laravel::image::codecs::avif::AvifEncoder;
use futago_laravel::image::{
    DynamicImage, ImageDecoder, ImageReader, Limits, imageops::FilterType,
};
use futago_laravel::legacy_rate_limiter::sha1_hex;
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php;
use laravel::config::Section;
use laravel::http::{NoContent, StatusCode};
use laravel::mail::{self, Mailable, Message};
use laravel::prelude::*;
use laravel::validation::{Rule, Rules, ValidationError};
use serde_json::{Map, Value};

use super::playlist::ImagesDisk;
use super::remote::{APP_NAME, KoelGlobals};
use crate::http::guards;
use crate::models::{
    self,
    user::{AuditContext, ProfileOwner, SignedInUser},
};

/// `EmailChangeService::LINK_LIFETIME_HOURS`, in seconds.
const EMAIL_CHANGE_LINK_SECONDS: u32 = 24 * 60 * 60;

/// The `maxWidth` `UserService::maybeStoreAvatar()` asks for.
const AVATAR_MAX_WIDTH: u32 = 480;
/// `ImageWritingConfig::DEFAULT_QUALITY`.
const AVATAR_QUALITY: u8 = 80;
/// The encoder's effort, from 1 (slowest) to 10.
const AVATAR_ENCODING_SPEED: u8 = 8;

const SVG_DATA_PREFIX: &str = "data:image/svg+xml;base64,";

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
    let Some(user) = models::user::signed_in(user_id).await? else {
        return Ok(unauthenticated());
    };
    let resource = current_user_resource(user, &koel, &profile)?;
    Ok(php_json_response(StatusCode::OK, &resource))
}

/// `ProfileController::update` behind `auth`. `#[DisabledInDemo(204)]` runs before
/// `ProfileUpdateRequest` validates, and lets an admin through.
pub async fn update(
    koel: Section<KoelGlobals>,
    images: Section<ImagesDisk>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };
    if koel.demo && models::user::role(user_id).await? != "admin" {
        return Ok(NoContent.into_response());
    }
    let Some(user) = models::user::find_profile_owner(user_id).await? else {
        return Ok(unauthenticated());
    };

    let input = ProfileInput::read(&request).await?;
    let errors = input.errors(user_id).await?;
    let (Some(email), true) = (input.email.as_str(), errors.is_empty()) else {
        return Ok(validation_failed(errors));
    };
    // An array is a `TypeError`, and nothing catches `UserProspectUpdateDeniedException` here.
    let (Some(name), false) = (string_argument(&input.name), user.is_prospect) else {
        return Ok(server_error());
    };

    let changes = ProfileChanges {
        name: &name,
        email,
        avatar: input.avatar.as_ref().map(Value::as_str),
    };
    let audit = AuditContext {
        user_id: Some(user_id),
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    let avatars = AvatarDisk {
        images: &images,
        profile: &profile,
    };
    if let Err(error) = update_own_profile(&user, changes, &avatars, koel.clean_urls, &audit).await
    {
        laravel::report(error);
        return Ok(server_error());
    }

    let Some(updated) = models::user::signed_in(user_id).await? else {
        return Err(laravel::Error::msg("The updated user vanished."));
    };
    let resource = current_user_resource(updated, &koel, &profile)?;
    Ok(php_json_response(StatusCode::OK, &resource))
}

/// The fields of the query string, which `$request->input()` falls back to.
#[laravel::query]
struct ProfileQuery {
    name: Option<Value>,
    email: Option<Value>,
    avatar: Option<Value>,
}

/// `ProfileUpdateRequest`'s input. `avatar` is `None` when it was not sent, null when it was blank.
struct ProfileInput {
    name: Value,
    email: Value,
    avatar: Option<Value>,
}

/// The messages of each field that failed, in the order of the rules.
type FieldErrors = Vec<(&'static str, Vec<String>)>;

impl ProfileInput {
    async fn read(request: &Request) -> laravel::Result<Self> {
        let mut body: Map<String, Value> = request.parse()?;
        let query: ProfileQuery = request.query().await?;
        // A blank `avatar=` reads as a missing one in `ProfileQuery`, yet it removes the avatar.
        let has_blank_avatar = request
            .uri()
            .query()
            .unwrap_or_default()
            .split('&')
            .any(|pair| pair.split('=').next() == Some("avatar"));
        let query_avatar = query.avatar.or(has_blank_avatar.then_some(Value::Null));

        Ok(Self {
            name: body.remove("name").or(query.name).unwrap_or_default(),
            email: body.remove("email").or(query.email).unwrap_or_default(),
            avatar: body.remove("avatar").or(query_avatar),
        })
    }

    /// `ProfileUpdateRequest::rules()`.
    async fn errors(&self, user_id: i64) -> laravel::Result<FieldErrors> {
        let mut name_errors = Vec::new();
        if is_blank(&self.name) {
            name_errors.push("The name field is required.".to_owned());
        }

        let mut errors = vec![
            ("name", name_errors),
            ("email", email_errors(&self.email, user_id).await?),
            ("avatar", self.avatar_errors()),
        ];
        errors.retain(|(_, messages)| !messages.is_empty());
        Ok(errors)
    }

    /// `sometimes`, `nullable`, then `string` and `starts_with:data:image/`, which add up.
    fn avatar_errors(&self) -> Vec<String> {
        let Some(avatar) = self.avatar.as_ref().filter(|avatar| !avatar.is_null()) else {
            return Vec::new();
        };

        let mut errors = Vec::new();
        if !avatar.is_string() {
            errors.push("The avatar must be a string.".to_owned());
        }
        if !avatar
            .as_str()
            .is_some_and(|avatar| avatar.starts_with("data:image/"))
        {
            errors.push(
                "The avatar field must start with one of the following: data:image/.".to_owned(),
            );
        }
        errors
    }
}

/// `required`, `email`, then `unique`, each failure stopping the next rule.
async fn email_errors(email: &Value, user_id: i64) -> laravel::Result<Vec<String>> {
    if is_blank(email) {
        return Ok(vec!["The email field is required.".to_owned()]);
    }

    let email = match email.as_str() {
        Some(email) if valid_email(email).await? => email,
        _ => return Ok(vec!["The email must be a valid email address.".to_owned()]),
    };
    if models::user::email_taken_by_another(email, user_id).await? {
        Ok(vec!["The email has already been taken.".to_owned()])
    } else {
        Ok(Vec::new())
    }
}

async fn valid_email(email: &str) -> laravel::Result<bool> {
    let input = Map::from_iter([("email".to_owned(), Value::from(email))]);

    match Rules::new()
        .field("email", [Rule::email()])
        .validate(&input)
        .await
    {
        Ok(()) => Ok(true),
        Err(ValidationError::Invalid(_)) => Ok(false),
        Err(ValidationError::Failed(error)) => Err(error),
    }
}

/// What `required` refuses.
fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(string) => string
            .chars()
            .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\0' | '\x0B')),
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        Value::Bool(_) | Value::Number(_) => false,
    }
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

/// Laravel's non-debug JSON for an unexpected exception, pretty-printed.
fn server_error() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "{\n    \"message\": \"Server Error\"\n}",
    )
        .with_header("content-type", "application/json")
}

/// `UserUpdateData`. `avatar` is `None` when it doesn't change, `Some(None)` when it is removed.
struct ProfileChanges<'a> {
    name: &'a str,
    email: &'a str,
    avatar: Option<Option<&'a str>>,
}

/// `UserService::updateOwnProfile()`, without a transaction, as in PHP. The identity provider owns
/// the email of a single sign-on user; another user's new one waits for its confirmation as long as
/// mails can be sent.
async fn update_own_profile(
    user: &ProfileOwner,
    changes: ProfileChanges<'_>,
    avatars: &AvatarDisk<'_>,
    clean_urls: bool,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let is_sso_user = user.sso_provider.as_deref().is_some_and(php_truthy_str);
    let requires_confirmation =
        changes.email != user.email && !is_sso_user && is_mailer_configured();
    let email = if is_sso_user || requires_confirmation {
        &user.email
    } else {
        changes.email
    };
    let new_avatar = match changes.avatar {
        Some(Some(source)) => Some(avatars.store(source)?),
        Some(None) => None,
        None => user.avatar.clone(),
    };

    models::user::update_profile(user, changes.name, email, new_avatar.as_deref(), audit).await?;
    if let Some(old_avatar) = &user.avatar
        && user.avatar != new_avatar
    {
        avatars.delete(old_avatar);
    }

    if requires_confirmation {
        request_email_change(user, changes.name, changes.email, clean_urls).await?;
    }
    Ok(())
}

/// `mailer_configured()`.
fn is_mailer_configured() -> bool {
    !["", "log", "array"].contains(&laravel::config().mail.default.as_str())
}

/// `EmailChangeService::requestChange()`: mails the link `confirm_email_change::store` accepts to
/// the new address and tells the current one, a failure failing the request, as on Koel's `sync`
/// queue.
async fn request_email_change(
    user: &ProfileOwner,
    name: &str,
    new_email: &str,
    clean_urls: bool,
) -> laravel::Result<()> {
    let expires = laravel::now().timestamp().as_second() + i64::from(EMAIL_CHANGE_LINK_SECONDS);
    let token = laravel::str::random(32);
    remember_latest_request(&user.latest_email_change_cache_key, &token, expires).await?;

    let confirmation = ConfirmEmailChange {
        name: name.to_owned(),
        new_email: new_email.to_owned(),
        url: email_change_url(user, new_email, &token, expires, clean_urls)?,
    };
    mail::to(new_email).send(confirmation).await?;

    let notice = EmailChangeRequested {
        name: name.to_owned(),
        new_email: new_email.to_owned(),
    };
    mail::to(&user.email).send(notice).await?;
    Ok(())
}

/// `Cache::put()` of the last link's token, where `confirm_email_change` reads it: the PHP app's
/// file cache as long as that app is there, this app's cache without it.
async fn remember_latest_request(key: &str, token: &str, expires: i64) -> laravel::Result<()> {
    match legacy_session::config() {
        Some(config) => legacy_cache_put(config, key, token, expires)?,
        None => {
            let lifetime = Duration::from_secs(u64::from(EMAIL_CHANGE_LINK_SECONDS));
            laravel::cache::put(key, token, lifetime).await?;
        }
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

/// `client_url()` of the page that posts the link: the relative
/// `URL::temporarySignedRoute('email-change.confirm')` after `/api/`, base64-encoded.
fn email_change_url(
    user: &ProfileOwner,
    new_email: &str,
    token: &str,
    expires: i64,
    clean_urls: bool,
) -> laravel::Result<String> {
    let config = laravel::config();
    let (Some(app_key), Some(public_id)) = (&config.app.key, &user.public_id) else {
        return Err(laravel::Error::msg(
            "The email change link needs an application key and the user's public id.",
        ));
    };

    let signed_path = format!(
        "email-change/confirm/{public_id}?current={}&email={}&expires={expires}&token={token}",
        sha256_hex(user.email.to_ascii_lowercase().as_bytes()),
        raw_url_encode(new_email),
    );
    let signature = hex::encode(models::user::hmac_sha256(
        app_key.as_bytes(),
        format!("/api/{signed_path}").as_bytes(),
    ));
    let payload = base64_encode(format!("{signed_path}&signature={signature}").as_bytes());

    let fragment = if clean_urls { "" } else { "#/" };
    let app_url = config.app.url.trim_end_matches('/');
    Ok(format!("{app_url}/{fragment}email-change/{payload}"))
}

/// The `ConfirmEmailChange` mail, with the community edition's branding.
#[derive(Debug, Clone)]
pub struct ConfirmEmailChange {
    pub name: String,
    pub new_email: String,
    pub url: String,
}

impl Mailable for ConfirmEmailChange {
    fn build(&self) -> laravel::Result<Message> {
        let asked = email_change_asked(&self.new_email);
        let review = "If that was you, use the button below to review and confirm it. The link \
                      expires in 24 hours.";
        let ignore = "If you didn't ask for this, simply ignore this email.";

        Ok(Message::new()
            .subject("Confirm your new email address")
            .html(format!(
                "<!DOCTYPE html>\n<html lang=\"en\">\n<head><meta charset=\"utf-8\"></head>\n<body>\n\
                 <p>Hey {},</p>\n<p>{}</p>\n<p>{review}</p>\n\
                 <p><a href=\"{}\">Review Change</a></p>\n<p>{ignore}</p>\n</body>\n</html>\n",
                escape(&self.name),
                escape(&asked),
                escape(&self.url),
            ))
            .text(format!(
                "Hey {},\n\n{asked}\n\n{review}\n\nReview Change: {}\n\n{ignore}\n",
                self.name, self.url
            )))
    }
}

/// The `EmailChangeRequested` mail, with the community edition's branding.
#[derive(Debug, Clone)]
pub struct EmailChangeRequested {
    pub name: String,
    pub new_email: String,
}

impl Mailable for EmailChangeRequested {
    fn build(&self) -> laravel::Result<Message> {
        let asked = email_change_asked(&self.new_email);
        let pending = "Nothing changes until the new address is confirmed.";
        let unexpected = "If this wasn't you, change your password right away.";

        Ok(Message::new()
            .subject("Your email address is being changed")
            .html(format!(
                "<!DOCTYPE html>\n<html lang=\"en\">\n<head><meta charset=\"utf-8\"></head>\n<body>\n\
                 <p>Hey {},</p>\n<p>{}</p>\n<p>{pending}</p>\n<p>{unexpected}</p>\n</body>\n</html>\n",
                escape(&self.name),
                escape(&asked),
            ))
            .text(format!(
                "Hey {},\n\n{asked}\n\n{pending}\n\n{unexpected}\n",
                self.name
            )))
    }
}

fn email_change_asked(new_email: &str) -> String {
    format!("Someone asked to change the email address of your {APP_NAME} account to {new_email}.")
}

/// Blade's `{{ }}`: `htmlspecialchars()` with `ENT_QUOTES`.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#039;")
}

/// The `images` disk, of which only the `local` driver is supported.
struct AvatarDisk<'a> {
    images: &'a ImagesDisk,
    profile: &'a ProfileConfig,
}

impl AvatarDisk<'_> {
    fn directory(&self) -> PathBuf {
        laravel::config()
            .app
            .public_path(self.profile.image_storage_dir.trim_start_matches('/'))
    }

    /// `ImageStorage::storeImage()`: the new avatar's file name. The validation only lets a
    /// `data:image/` source through, so PHP's URL and local file sources can't occur.
    fn store(&self, source: &str) -> laravel::Result<String> {
        if self.images.driver != "local" {
            return Err(laravel::Error::msg(
                "Only the local driver of the images disk is supported.",
            ));
        }
        let encoded = source
            .split_once("base64,")
            .map_or(source, |(_, encoded)| encoded);
        let bytes = base64_decode(encoded)
            .ok_or_else(|| laravel::Error::msg("The avatar is not valid base64."))?;

        let (contents, extension) = if source.starts_with(SVG_DATA_PREFIX) {
            (sanitize_svg(&bytes)?.into_bytes(), "svg")
        } else {
            (encode_avatar(&bytes)?, "avif")
        };
        let file_name = format!("{}.{extension}", laravel::str::ulid()).to_lowercase();
        let directory = self.directory();
        fs::create_dir_all(&directory)?;
        fs::write(directory.join(&file_name), contents)?;

        Ok(file_name)
    }

    /// `ModelImageObserver::onModelUpdating()`: removes the replaced avatar.
    fn delete(&self, file_name: &str) {
        let relative_path = Path::new(file_name.trim_start_matches('/'));
        let stays_on_disk = relative_path
            .components()
            .all(|component| matches!(component, Component::Normal(_)));
        if self.images.driver != "local" || !php_truthy_str(file_name) || !stays_on_disk {
            return;
        }

        // PHP wraps this in `rescue(..., report: false)`: an avatar that cannot be removed, such as
        // a URL, never fails the request.
        let _ = fs::remove_file(self.directory().join(relative_path));
    }
}

/// `ImageWriter::encode()`: turned upright, scaled down, in PHP's preferred format.
fn encode_avatar(bytes: &[u8]) -> laravel::Result<Vec<u8>> {
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()?;
    let mut limits = Limits::default();
    limits.reserve(decoder.total_bytes())?;
    decoder.set_limits(limits)?;

    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    if image.width() > AVATAR_MAX_WIDTH {
        image = image.resize(AVATAR_MAX_WIDTH, u32::MAX, FilterType::Lanczos3);
    }

    let mut encoded = Vec::new();
    image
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
        .tag_attributes(HashMap::new())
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

    clean
        .find("<svg")
        .map(|start| clean[start..].to_owned())
        .ok_or_else(|| laravel::Error::msg("Invalid SVG file."))
}

/// `base64_encode()`.
fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let byte = |index: usize| u32::from(chunk.get(index).copied().unwrap_or_default());
        let triple = (byte(0) << 16) | (byte(1) << 8) | byte(2);
        for position in 0..4 {
            if position > chunk.len() {
                encoded.push('=');
            } else {
                let digit = (triple >> (18 - 6 * position)) & 0x3f;
                encoded.push(char::from(ALPHABET[digit as usize]));
            }
        }
    }
    encoded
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

/// `rawurlencode()`.
fn raw_url_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// `UserResource::make($user)` for the signed-in user.
pub(super) fn current_user_resource(
    user: SignedInUser,
    koel: &KoelGlobals,
    profile: &ProfileConfig,
) -> laravel::Result<Value> {
    let preferences = preferences(user.preferences.as_deref(), profile.streaming_bitrate())?;
    let subsonic_api_key = match &user.subsonic_api_key {
        Some(encrypted) => Some(laravel::crypt::decrypt_string(encrypted)?),
        None => None,
    };

    let resource = UserResource {
        avatar: avatar(user.avatar.as_deref(), &user.email, koel, profile),
        is_prospect: user.invitation_token.as_deref().is_some_and(php_truthy_str),
        has_password: user.password.as_deref().is_some_and(php_truthy_str),
        id: user.public_id,
        name: user.name,
        email: user.email,
        preferences,
        sso_provider: user.sso_provider,
        sso_id: user.sso_id,
        role: user.role,
        abilities: user.abilities,
        subsonic_api_key,
        two_factor: user.two_factor,
    };

    Ok(resource.into_json())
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
pub(super) fn unauthenticated() -> Response {
    (StatusCode::UNAUTHORIZED, r#"{"error":"Unauthenticated."}"#)
        .with_header("content-type", "application/json")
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
