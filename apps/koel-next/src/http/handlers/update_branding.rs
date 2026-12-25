use std::collections::{HashMap, HashSet};
use std::io::Cursor;

use futago_laravel::ammonia;
use futago_laravel::cast::php_number_string;
use futago_laravel::form_request::wrapped_input;
use futago_laravel::image::codecs::avif::AvifEncoder;
use futago_laravel::image::{
    DynamicImage, ImageDecoder, ImageReader, Limits, imageops::FilterType,
};
use laravel::config::Section;
use laravel::http::{NoContent, StatusCode, client};
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::playlist::ImagesDisk;
use super::profile::{ProfileConfig, php_json_response, php_truthy_str, unauthenticated};
use super::remote::KoelGlobals;
use crate::http::guards;
use crate::models::license::{self, STATUS_CACHE_TTL, UNKNOWN_STATUS_CACHE_TTL};
use crate::models::setting::{self, Branding};
use crate::models::user::{self, AuditContext};

/// `ValidateLicenseRequest`'s endpoint on `LemonSqueezyConnector`.
const VALIDATE_LICENSE_URL: &str = "https://licenses.koel.dev/v1/licenses/validate";

/// `Permission::MANAGE_SETTINGS`.
const MANAGE_SETTINGS: &str = "manage settings";

/// `ImageWritingConfig::default()`.
const IMAGE_MAX_WIDTH: u32 = 640;
const IMAGE_QUALITY: u8 = 80;
/// The encoder's effort, from 1 (slowest) to 10.
const IMAGE_ENCODING_SPEED: u8 = 8;

const SVG_DATA_PREFIX: &str = "data:image/svg+xml;base64,";

/// `UpdateBrandingController` behind `auth`: `RestrictPlusFeatures` calls `abort(404)` on the
/// community license, then `UpdateBrandingRequest` validates the input before `abort_unless`
/// refuses, without a message, a user who can't manage settings.
pub async fn update(
    koel: Section<KoelGlobals>,
    images: Section<ImagesDisk>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };
    if !is_plus().await? {
        return Ok(exception_response(StatusCode::NOT_FOUND, ""));
    }
    let Some(organization_id) = user::organization_id(user_id).await? else {
        return Ok(unauthenticated());
    };

    let store = BrandingImages {
        koel: &koel,
        images: &images,
        profile: &profile,
    };
    let stored = setting::branding(&organization_id).await?;
    let current_logo = stored.logo.map(|logo| store.url(logo));
    let current_cover = stored.cover.map(|cover| store.url(cover));

    let input = match validated(&request, current_logo.as_deref(), current_cover.as_deref()) {
        Ok(input) => input,
        Err(errors) => return Ok(validation_failed(&errors)),
    };

    if !user::has_permission_to(user_id, MANAGE_SETTINGS).await? {
        return Ok(exception_response(StatusCode::FORBIDDEN, ""));
    }

    let images = store
        .updated(input.logo, current_logo)
        .and_then(|logo| Ok((logo, store.updated(input.cover, current_cover)?)));
    let (logo, cover) = match images {
        Ok(images) => images,
        Err(error) => {
            laravel::report(error);
            return Ok(exception_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Server Error",
            ));
        }
    };

    let audit = AuditContext {
        user_id: Some(user_id),
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    setting::update_branding(
        &organization_id,
        &input.name,
        &Branding { logo, cover },
        &audit,
    )
    .await?;

    Ok(NoContent.into_response())
}

struct Input {
    name: String,
    logo: Option<String>,
    cover: Option<String>,
}

/// The messages of each field that failed, in the order of the rules.
type FieldErrors = Vec<(&'static str, Vec<String>)>;

/// `UpdateBrandingRequest`, or its messages by field.
fn validated(
    request: &Request,
    current_logo: Option<&str>,
    current_cover: Option<&str>,
) -> Result<Input, FieldErrors> {
    let name = input(request, "name");
    let logo = input(request, "logo");
    let cover = input(request, "cover");

    let mut errors = vec![
        ("name", name_errors(&name)),
        ("logo", image_errors("logo", &logo, current_logo)),
        ("cover", image_errors("cover", &cover, current_cover)),
    ];
    errors.retain(|(_, messages)| !messages.is_empty());
    if !errors.is_empty() {
        return Err(errors);
    }

    let string = |value: Value| value.as_str().map(str::to_owned);
    Ok(Input {
        name: string(name).unwrap_or_default(),
        logo: string(logo),
        cover: string(cover),
    })
}

/// `required`, which stops the other rules when it fails, then `string`.
fn name_errors(name: &Value) -> Vec<String> {
    let is_blank = name.is_null() || name.as_object().is_some_and(Map::is_empty);
    if is_blank {
        vec!["The name field is required.".to_owned()]
    } else if !name.is_string() {
        vec!["The name must be a string.".to_owned()]
    } else {
        Vec::new()
    }
}

/// `nullable` and `string`, then `ValidImageData` unless the input is the current image's URL. That
/// rule only decodes the base64: an image without transformations is never read.
fn image_errors(field: &str, value: &Value, current: Option<&str>) -> Vec<String> {
    if value.is_null() || (value.is_string() && value.as_str() == current) {
        return Vec::new();
    }

    let mut errors = Vec::new();
    if !value.is_string() {
        errors.push(format!("The {field} must be a string."));
    }
    let decodes = string_argument(value)
        .and_then(|value| base64_decode(image_base64(&value)))
        .is_some_and(|bytes| !bytes.is_empty() && bytes != b"0");
    if !decodes {
        errors.push(format!("Invalid image for {field}"));
    }
    errors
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

/// Where the branding's images are stored and served from.
struct BrandingImages<'a> {
    koel: &'a KoelGlobals,
    images: &'a ImagesDisk,
    profile: &'a ProfileConfig,
}

impl BrandingImages<'_> {
    /// `SettingService::updateBranding()` for one image: none without input, the current one when
    /// the input is its URL, otherwise the URL of the newly stored one.
    fn updated(
        &self,
        input: Option<String>,
        current: Option<String>,
    ) -> laravel::Result<Option<String>> {
        match input {
            None => Ok(None),
            Some(_) if input == current => Ok(current),
            Some(source) => Ok(Some(self.url(self.store(&source)?))),
        }
    }

    /// `Branding`'s constructor: a stored file name becomes its URL.
    fn url(&self, image: String) -> String {
        if !php_truthy_str(&image) || is_valid_url(&image) {
            return image;
        }
        match self
            .profile
            .image_storage_url
            .as_deref()
            .filter(|url| php_truthy_str(url))
        {
            Some(url) => format!(
                "{}/{}",
                url.trim_end_matches('/'),
                image.trim_start_matches('/')
            ),
            None => static_url(
                &self.koel.cdn_url,
                &format!("{}/{image}", self.profile.image_storage_dir),
            ),
        }
    }

    /// `ImageStorage::storeImage()`: the new image's file name. PHP also reads a URL, or a path on
    /// the server, that happens to pass `ValidImageData`: that fails here, as any other source PHP
    /// can't decode.
    fn store(&self, source: &str) -> laravel::Result<String> {
        if self.images.driver != "local" {
            return Err(laravel::Error::msg(
                "Only the local driver of the images disk is supported.",
            ));
        }
        let bytes = source
            .strip_prefix("data:")
            .and_then(|data| base64_decode(image_base64(data)))
            .ok_or_else(|| laravel::Error::msg("The branding image is not a data URI."))?;

        let (contents, extension) = if source.starts_with(SVG_DATA_PREFIX) {
            (sanitize_svg(&bytes)?.into_bytes(), "svg")
        } else {
            (encode_image(&bytes)?, "avif")
        };
        let file_name = format!("{}.{extension}", laravel::str::ulid()).to_lowercase();
        let directory = laravel::config()
            .app
            .public_path(self.profile.image_storage_dir.trim_start_matches('/'));
        std::fs::create_dir_all(&directory)?;
        std::fs::write(directory.join(&file_name), contents)?;

        Ok(file_name)
    }
}

/// `URL::isValidUrl()`, with any `scheme://` for `FILTER_VALIDATE_URL`.
fn is_valid_url(value: &str) -> bool {
    ["#", "//", "mailto:", "tel:", "sms:"]
        .iter()
        .any(|prefix| value.starts_with(prefix))
        || value.contains("://")
}

/// Koel's `static_url()`: the CDN when one is set, otherwise `asset()`.
fn static_url(cdn_url: &str, name: &str) -> String {
    let cdn_url = cdn_url.trim_matches(['/', ' ']);
    if cdn_url.is_empty() {
        laravel::url::to(name)
    } else {
        format!("{cdn_url}/{}", name.trim_start_matches('/').trim())
    }
}

/// `ImageWriter::encode()`: turned upright, scaled down, in PHP's preferred format.
fn encode_image(bytes: &[u8]) -> laravel::Result<Vec<u8>> {
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()?;
    let mut limits = Limits::default();
    limits.reserve(decoder.total_bytes())?;
    decoder.set_limits(limits)?;

    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    if image.width() > IMAGE_MAX_WIDTH {
        image = image.resize(IMAGE_MAX_WIDTH, u32::MAX, FilterType::Lanczos3);
    }

    let mut encoded = Vec::new();
    image
        .to_rgba8()
        .write_with_encoder(AvifEncoder::new_with_speed_quality(
            &mut encoded,
            IMAGE_ENCODING_SPEED,
            IMAGE_QUALITY,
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

/// `$request->input($key)`, with any array as an object: `wrapped_input()` alone answers alike for
/// a scalar and a list of one, and for null and an empty array.
fn input(request: &Request, key: &str) -> Value {
    let mut input = wrapped_input(request, key);
    if input_is_array(request, key) {
        return Value::Object(input);
    }
    input.remove("0").unwrap_or_default()
}

/// Whether the input is an array. The body's value wins over the query string's.
fn input_is_array(request: &Request, key: &str) -> bool {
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
                    .get(key)
                    .map(|value| value.is_array() || value.is_object())
            })
    } else if content_type
        .to_ascii_lowercase()
        .starts_with("application/x-www-form-urlencoded")
    {
        last_value_is_array(&String::from_utf8_lossy(body), key)
    } else {
        None
    };

    from_body
        .or_else(|| last_value_is_array(request.uri().query().unwrap_or_default(), key))
        .unwrap_or(false)
}

/// Whether the last `key` of URL-encoded input is a `key[…]`, `None` when it has none.
fn last_value_is_array(input: &str, key: &str) -> Option<bool> {
    input.rsplit('&').find_map(|pair| {
        let name = pair.split('=').next().unwrap_or_default();
        let name = name
            .replace("%5B", "[")
            .replace("%5b", "[")
            .replace("%5D", "]")
            .replace("%5d", "]");
        match name.strip_prefix(key)? {
            "" => Some(false),
            rest => (rest.starts_with('[') && rest.contains(']')).then_some(true),
        }
    })
}

/// Laravel's `ValidationException` rendered as JSON.
fn validation_failed(errors: &FieldErrors) -> Response {
    let mut messages = errors.iter().flat_map(|(_, messages)| messages);
    let first = messages.next().cloned().unwrap_or_default();
    let message = match messages.count() {
        0 => first,
        1 => format!("{first} (and 1 more error)"),
        others => format!("{first} (and {others} more errors)"),
    };

    let errors: Map<String, Value> = errors
        .iter()
        .map(|(field, messages)| ((*field).to_owned(), Value::from(messages.clone())))
        .collect();
    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from(message));
    body.insert("errors".to_owned(), Value::Object(errors));

    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &Value::Object(body))
}

/// Laravel's non-debug exception JSON, pretty-printed.
fn exception_response(status: StatusCode, message: &str) -> Response {
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    (status, body).with_header("content-type", "application/json")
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
