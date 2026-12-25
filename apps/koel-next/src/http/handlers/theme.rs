use std::collections::{HashMap, HashSet};
use std::io::Cursor;

use futago_laravel::ammonia;
use futago_laravel::cast::{php_float_string, php_number_string, php_size};
use futago_laravel::form_request::wrapped_input;
use futago_laravel::image::codecs::avif::AvifEncoder;
use futago_laravel::image::{
    DynamicImage, ImageDecoder, ImageReader, Limits, imageops::FilterType,
};
use laravel::config::Section;
use laravel::http::{StatusCode, client};
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::playlist::ImagesDisk;
use super::profile::{ProfileConfig, php_json_response, php_truthy_str, unauthenticated};
use super::remote::KoelGlobals;
use crate::http::guards;
use crate::models::license::{self, STATUS_CACHE_TTL, UNKNOWN_STATUS_CACHE_TTL};
use crate::models::theme;
use crate::models::user::php_json_encode;

/// `ValidateLicenseRequest`'s endpoint on `LemonSqueezyConnector`.
const VALIDATE_LICENSE_URL: &str = "https://licenses.koel.dev/v1/licenses/validate";

const NAME_MAX: usize = 191;

const BG_IMAGE_MAX_WIDTH: u32 = 2560;
const THUMBNAIL_MAX_WIDTH: u32 = 640;
/// `ImageWritingConfig::DEFAULT_QUALITY`.
const IMAGE_QUALITY: u8 = 80;
/// The encoder's effort, from 1 (slowest) to 10.
const IMAGE_ENCODING_SPEED: u8 = 8;

const SVG_DATA_PREFIX: &str = "data:image/svg+xml;base64,";

/// `ThemeController::index` behind `auth`. A guest gets Koel's `Handler` 401 first; for a
/// signed-in user, the controller is `#[RequiresPlus]`, so on the community license
/// `RestrictPlusFeatures` calls `abort(404)` before `ThemeRepository::getAllByUser` runs, and
/// Laravel renders the empty-message 404 as its non-debug JSON, pretty-printed.
pub async fn index(request: Request) -> laravel::Result<Response> {
    if guards::user_id(&request).await?.is_none() {
        return Ok(
            (StatusCode::UNAUTHORIZED, "{\"error\":\"Unauthenticated.\"}")
                .with_header("content-type", "application/json"),
        );
    }

    Ok((StatusCode::NOT_FOUND, "{\n    \"message\": \"\"\n}")
        .with_header("content-type", "application/json"))
}

/// `ThemeController::store` behind `auth`: `RestrictPlusFeatures` calls `abort(404)` on the community
/// license, then `ThemeStoreRequest` validates the input before `ThemeService::createTheme` runs.
pub async fn store(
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
    let input = match validated(&request) {
        Ok(input) => input,
        Err(errors) => return Ok(validation_failed(&errors)),
    };

    let stored = input
        .bg_image
        .as_deref()
        .map(|source| store_images(source, &images, &profile))
        .transpose();
    let (bg_image, thumbnail) = match stored {
        Ok(stored) => stored.unzip(),
        Err(error) => {
            laravel::report(error);
            return Ok(exception_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Server Error",
            ));
        }
    };

    let bg_image_value = bg_image
        .as_deref()
        .map(|image| format!("url(\"{}\")", image_storage_url(image, &koel, &profile)))
        .unwrap_or_default();
    let serialized = if input.font_size.is_finite() {
        php_json_encode(&input.properties(
            bg_image.as_deref().unwrap_or_default(),
            Value::from(input.font_size),
        ))
    } else {
        // `json_encode()` refuses `INF`, and its `false` is returned as a string.
        String::new()
    };
    let id = theme::create(user_id, &input.name, thumbnail.as_deref(), &serialized).await?;

    let thumbnail_url = thumbnail
        .map(|thumbnail| image_storage_url(&thumbnail, &koel, &profile))
        .unwrap_or_default();
    let properties = input.properties(&bg_image_value, Value::from(css_font_size(input.font_size)));
    let resource = Map::from_iter([
        ("type".to_owned(), Value::from("themes")),
        ("id".to_owned(), Value::from(id)),
        ("name".to_owned(), Value::from(input.name)),
        ("thumbnail_color".to_owned(), Value::from(input.bg_color)),
        ("thumbnail_image".to_owned(), Value::from(thumbnail_url)),
        ("properties".to_owned(), properties),
        ("is_custom".to_owned(), Value::from(true)),
    ]);

    Ok(php_json_response(
        StatusCode::CREATED,
        &Value::Object(resource),
    ))
}

/// `ThemeCreateData`.
struct Input {
    name: String,
    fg_color: String,
    bg_color: String,
    bg_image: Option<String>,
    highlight_color: String,
    font_family: String,
    font_size: f64,
}

impl Input {
    /// `ThemeProperties`' keys, whose image and font size differ between the row and the resource.
    fn properties(&self, bg_image: &str, font_size: Value) -> Value {
        Value::Object(Map::from_iter([
            ("--color-fg".to_owned(), Value::from(self.fg_color.as_str())),
            ("--color-bg".to_owned(), Value::from(self.bg_color.as_str())),
            ("--bg-image".to_owned(), Value::from(bg_image)),
            (
                "--color-highlight".to_owned(),
                Value::from(self.highlight_color.as_str()),
            ),
            (
                "--font-family".to_owned(),
                Value::from(self.font_family.as_str()),
            ),
            ("--font-size".to_owned(), font_size),
        ]))
    }
}

/// `"{$fontSize}px"`, or the default size for `0`.
fn css_font_size(size: f64) -> String {
    if size == 0.0 {
        "13.0px".to_owned()
    } else if size.is_infinite() {
        format!("{}INFpx", if size < 0.0 { "-" } else { "" })
    } else {
        format!("{}px", php_float_string(size))
    }
}

/// The messages of each field that failed, in the order of the rules.
type FieldErrors = Vec<(&'static str, Vec<String>)>;

/// `ThemeStoreRequest` and its `toDto()`, or its messages by field.
fn validated(request: &Request) -> Result<Input, FieldErrors> {
    let name = input(request, "name");
    let fg_color = input(request, "fg_color");
    let bg_color = input(request, "bg_color");
    let font_family = input(request, "font_family");
    let font_size = input(request, "font_size");
    let bg_image = input(request, "bg_image");
    let highlight_color = input(request, "highlight_color");

    let mut font_size_errors = Vec::new();
    if !font_size.is_null() && numeric(&font_size).is_none() {
        font_size_errors.push("The font size must be a number.".to_owned());
    }
    let mut errors = vec![
        ("name", name_errors(&name)),
        ("fg_color", string_errors("fg color", &fg_color)),
        ("bg_color", string_errors("bg color", &bg_color)),
        ("font_family", string_errors("font family", &font_family)),
        ("font_size", font_size_errors),
        ("bg_image", bg_image_errors(&bg_image)),
        (
            "highlight_color",
            string_errors("highlight color", &highlight_color),
        ),
    ];
    errors.retain(|(_, messages)| !messages.is_empty());
    if !errors.is_empty() {
        return Err(errors);
    }

    Ok(Input {
        name: name.as_str().unwrap_or_default().to_owned(),
        fg_color: purify(&fg_color),
        bg_color: purify(&bg_color),
        bg_image: bg_image.as_str().map(str::to_owned),
        highlight_color: purify(&highlight_color),
        font_family: purify(&font_family),
        font_size: numeric(&font_size).unwrap_or_default(),
    })
}

/// `required`, which stops the other rules when it fails, then `string` and `max:191`.
fn name_errors(name: &Value) -> Vec<String> {
    if name.is_null() || name.as_object().is_some_and(Map::is_empty) {
        return vec!["The name field is required.".to_owned()];
    }

    let mut errors = string_errors("name", name);
    if php_size(name) > NAME_MAX {
        errors.push(format!(
            "The name may not be greater than {NAME_MAX} characters."
        ));
    }
    errors
}

/// `nullable` and `string`.
fn string_errors(label: &str, value: &Value) -> Vec<String> {
    if value.is_null() || value.is_string() {
        Vec::new()
    } else {
        vec![format!("The {label} must be a string.")]
    }
}

/// `nullable`, `string`, then `ValidImageData`, which only decodes the base64: an image without
/// transformations is never read.
fn bg_image_errors(value: &Value) -> Vec<String> {
    if value.is_null() {
        return Vec::new();
    }

    let mut errors = string_errors("bg image", value);
    let decodes = string_argument(value)
        .and_then(|value| base64_decode(image_base64(&value)))
        .is_some_and(|bytes| !bytes.is_empty() && bytes != b"0");
    if !decodes {
        errors.push("Invalid image for bg_image".to_owned());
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

/// `floatval($value)` when `is_numeric($value)`, for an already trimmed input.
fn numeric(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        // Rust also parses `inf` and `nan`, which PHP refuses.
        Value::String(string)
            if string
                .bytes()
                .all(|byte| byte.is_ascii_digit() || b"+-.eE".contains(&byte)) =>
        {
            string.parse().ok()
        }
        _ => None,
    }
}

/// `HTMLPurifier::purify()` for a color or a font family: text is escaped except for its quotes,
/// scripts and styles are dropped with their contents. Of the markup HTMLPurifier allows, the
/// inline elements are kept, without their attributes.
fn purify(value: &Value) -> String {
    ammonia::Builder::new()
        .tags(HashSet::from([
            "abbr", "acronym", "b", "big", "cite", "code", "del", "dfn", "em", "i", "ins", "kbd",
            "q", "s", "samp", "small", "span", "strike", "strong", "sub", "sup", "tt", "u", "var",
        ]))
        .tag_attributes(HashMap::new())
        .generic_attributes(HashSet::new())
        .clean(value.as_str().unwrap_or_default())
        .to_string()
        .replace("&nbsp;", "\u{a0}")
}

/// `ImageStorage::storeImage()` for the background, then for its thumbnail: their file names. PHP
/// also reads a URL, or a path on the server, that happens to pass `ValidImageData`: that fails
/// here, as any other source PHP can't decode.
fn store_images(
    source: &str,
    images: &ImagesDisk,
    profile: &ProfileConfig,
) -> laravel::Result<(String, String)> {
    if images.driver != "local" {
        return Err(laravel::Error::msg(
            "Only the local driver of the images disk is supported.",
        ));
    }
    let bytes = source
        .strip_prefix("data:")
        .and_then(|data| base64_decode(image_base64(data)))
        .ok_or_else(|| laravel::Error::msg("The background image is not a data URI."))?;

    if source.starts_with(SVG_DATA_PREFIX) {
        let svg = sanitize_svg(&bytes)?;
        return Ok((
            put_image(svg.as_bytes(), "svg", profile)?,
            put_image(svg.as_bytes(), "svg", profile)?,
        ));
    }

    let image = decode_image(&bytes)?;
    let put = |max_width| put_image(&encode_image(&image, max_width)?, "avif", profile);
    Ok((put(BG_IMAGE_MAX_WIDTH)?, put(THUMBNAIL_MAX_WIDTH)?))
}

/// `ImageStorage::put()` under a random file name.
fn put_image(contents: &[u8], extension: &str, profile: &ProfileConfig) -> laravel::Result<String> {
    let file_name = format!("{}.{extension}", laravel::str::ulid()).to_lowercase();
    let directory = laravel::config()
        .app
        .public_path(profile.image_storage_dir.trim_start_matches('/'));
    std::fs::create_dir_all(&directory)?;
    std::fs::write(directory.join(&file_name), contents)?;

    Ok(file_name)
}

/// Koel's `image_storage_url()`.
fn image_storage_url(image: &str, koel: &KoelGlobals, profile: &ProfileConfig) -> String {
    if let Some(url) = profile
        .image_storage_url
        .as_deref()
        .filter(|url| php_truthy_str(url))
    {
        return format!("{}/{image}", url.trim_end_matches('/'));
    }

    // `static_url()`: the CDN when one is set, otherwise `asset()`.
    let path = format!("{}/{image}", profile.image_storage_dir);
    let cdn_url = koel.cdn_url.trim_matches(['/', ' ']);
    if cdn_url.is_empty() {
        laravel::url::to(&path)
    } else {
        format!("{cdn_url}/{}", path.trim_start_matches('/').trim())
    }
}

/// The image turned upright, as `ImageWriter` reads it.
fn decode_image(bytes: &[u8]) -> laravel::Result<DynamicImage> {
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()?;
    let mut limits = Limits::default();
    limits.reserve(decoder.total_bytes())?;
    decoder.set_limits(limits)?;

    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image)
}

/// `ImageWriter::encode()`: scaled down, in PHP's preferred format.
fn encode_image(image: &DynamicImage, max_width: u32) -> laravel::Result<Vec<u8>> {
    let pixels = if image.width() > max_width {
        image
            .resize(max_width, u32::MAX, FilterType::Lanczos3)
            .to_rgba8()
    } else {
        image.to_rgba8()
    };

    let mut encoded = Vec::new();
    pixels.write_with_encoder(AvifEncoder::new_with_speed_quality(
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
    let body = Map::from_iter([
        ("message".to_owned(), Value::from(message)),
        ("errors".to_owned(), Value::Object(errors)),
    ]);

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

/// `ThemeController::destroy` behind `auth`. A guest gets Koel's `Handler` 401 first; for a
/// signed-in user, `SubstituteBindings` answers a missing theme with the `ModelNotFoundException`
/// 404. The controller is `#[RequiresPlus]`, so on the community license `RestrictPlusFeatures`
/// then calls `abort(404)` before `authorize('own')` and `ThemeService::deleteTheme` run: no theme
/// is ever deleted.
pub async fn destroy(request: Request) -> laravel::Result<Response> {
    if guards::user_id(&request).await?.is_none() {
        return Ok(
            (StatusCode::UNAUTHORIZED, "{\"error\":\"Unauthenticated.\"}")
                .with_header("content-type", "application/json"),
        );
    }

    let theme_id = request.route("theme").unwrap_or_default();
    let message = if theme::exists(theme_id).await? {
        String::new()
    } else {
        format!("No query results for model [App\\Models\\Theme] {theme_id}")
    };

    // Laravel's non-debug exception JSON is pretty-printed: `json_api::model_not_found`'s compact
    // body does not match it byte for byte.
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    Ok((StatusCode::NOT_FOUND, body).with_header("content-type", "application/json"))
}
