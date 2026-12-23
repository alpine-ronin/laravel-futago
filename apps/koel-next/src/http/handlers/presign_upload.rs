use std::fmt::Write as _;
use std::net::IpAddr;

use futago_laravel::cast::{php_int, php_number_string, php_size, php_string_to_int};
use futago_laravel::form_request::wrapped_input;
use laravel::config::Section;
use laravel::http::{StatusCode, client};
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::profile::{php_json_response, php_truthy_str, unauthenticated};
use super::remote::KoelGlobals;
use super::user::SongFilesConfig;
use crate::http::guards;
use crate::models::license::{self, STATUS_CACHE_TTL, UNKNOWN_STATUS_CACHE_TTL};
use crate::models::user;

/// `Permission::MANAGE_SONGS`.
const MANAGE_SONGS: &str = "manage songs";
/// `ValidateLicenseRequest`'s endpoint on `LemonSqueezyConnector`.
const VALIDATE_LICENSE_URL: &str = "https://licenses.koel.dev/v1/licenses/validate";

const FILE_NAME_MAX: usize = 255;
const MIB: i64 = 1024 * 1024;
/// `S3CompatibleStorage::PENDING_UPLOAD_PREFIX`.
const PENDING_UPLOAD_PREFIX: &str = "pending/";
const EXPIRES_IN_SECONDS: i64 = 3600;
const SIGNED_HEADERS: &str = "content-length;host;if-none-match";

/// `collect_accepted_audio_extensions()`.
const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "mp4", "m4a", "aac", "ogg", "opus", "flac", "fla", "amr", "ac3", "dts", "ra", "rm",
    "wma", "au", "wav", "aif", "aiff", "aifc", "mka", "webm", "ape", "tta", "wv", "wvc", "ofr",
    "ofs", "shn", "lpac", "dsf", "dff", "spx", "dss", "aa", "vqf", "mpc", "mp+", "voc",
];

/// `config('filesystems.disks.s3')` and `config('koel.upload.presigned_max_size')`.
#[derive(Clone, Section)]
pub struct PresignedUploadConfig {
    #[env("AWS_ACCESS_KEY_ID")]
    key: Option<String>,
    #[env("AWS_SECRET_ACCESS_KEY")]
    secret: Option<String>,
    #[env("AWS_REGION", default = "us-east-1")]
    region: String,
    #[env("AWS_BUCKET")]
    bucket: Option<String>,
    #[env("AWS_ENDPOINT")]
    endpoint: Option<String>,
    #[env("AWS_USE_PATH_STYLE_ENDPOINT", default = false)]
    use_path_style_endpoint: bool,
    #[env("PRESIGNED_UPLOAD_MAX_SIZE")]
    max_size_in_mib: Option<String>,
}

impl PresignedUploadConfig {
    fn max_size(&self) -> i64 {
        self.max_size_in_mib
            .as_deref()
            .filter(|size| php_truthy_str(size))
            .map_or(2048, php_string_to_int)
            .saturating_mul(MIB)
    }
}

/// `PresignUploadController` behind `auth`: `#[DisabledInDemo]` refuses everyone but admins, then
/// `PresignUploadRequest` validates before `authorize('upload')`, `assertSupported()` and the
/// storage's own support are checked, in that order.
pub async fn store(
    koel: Section<KoelGlobals>,
    song_files: Section<SongFilesConfig>,
    config: Section<PresignedUploadConfig>,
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

    let file_name = present_input(&request, "file_name");
    if matches!(&file_name, Some(Value::Object(items)) if !items.is_empty()) {
        // `SupportedAudioFileName` casts the array to a string, which PHP refuses.
        return Ok(server_error());
    }
    let file_size = present_input(&request, "file_size");
    let max_size = config.max_size();
    let (file_name, file_size) = match (
        validated_file_name(file_name),
        validated_file_size(file_size, max_size),
    ) {
        (Ok(file_name), Ok(file_size)) => (file_name, file_size),
        (file_name, file_size) => {
            let mut errors = Vec::new();
            if let Err(messages) = file_name {
                errors.push(("file_name", messages));
            }
            if let Err(messages) = file_size {
                errors.push(("file_size", messages));
            }
            return Ok(validation_failed(errors));
        }
    };

    let is_plus = is_plus().await?;
    let can_upload = if is_plus {
        user::role(user_id).await? != "guest"
    } else {
        user::has_permission_to(user_id, MANAGE_SONGS).await?
    };
    if !can_upload {
        return Ok(exception_response(
            StatusCode::FORBIDDEN,
            "This action is unauthorized.",
        ));
    }

    let driver = song_files.storage_driver.as_str();
    if !is_plus && matches!(driver, "s3" | "dropbox" | "sftp" | "webdav") {
        laravel::report(laravel::Error::msg(
            "The storage driver is only supported in Koel Plus.",
        ));
        return Ok(server_error());
    }
    if driver != "s3" {
        return Ok(exception_response(
            StatusCode::NOT_IMPLEMENTED,
            "This storage does not support presigned uploads.",
        ));
    }

    let public_id = user::public_id(user_id).await?.unwrap_or_default();
    let key = format!(
        "{PENDING_UPLOAD_PREFIX}{public_id}__{}__{}",
        laravel::str::ulid().to_string().to_lowercase(),
        stored_name(&file_name),
    );
    let now = laravel::now().timestamp().as_second();
    let url = match presigned_url(&config, &key, file_size, Timestamp::from_second(now)?) {
        Ok(url) => url,
        Err(error) => {
            laravel::report(error);
            return Ok(server_error());
        }
    };
    let expires_at = Timestamp::from_second(now + EXPIRES_IN_SECONDS)?
        .strftime("%Y-%m-%dT%H:%M:%S+00:00")
        .to_string();

    let headers = Map::from_iter([("If-None-Match".to_owned(), Value::from("*"))]);
    let mut body = Map::new();
    body.insert("key".to_owned(), Value::from(key));
    body.insert("url".to_owned(), Value::from(url));
    body.insert("headers".to_owned(), Value::Object(headers));
    body.insert("expires_at".to_owned(), Value::from(expires_at));
    Ok(php_json_response(StatusCode::OK, &Value::Object(body)))
}

/// `file_name`: `required`, `string`, `max:255`, `SupportedAudioFileName`. A failed `required`
/// stops the other rules, whose errors add up. Never called with a non-empty array.
fn validated_file_name(value: Option<Value>) -> Result<String, Vec<String>> {
    let value = match value {
        None | Some(Value::Null | Value::Object(_)) => {
            return Err(vec!["The file name field is required.".to_owned()]);
        }
        Some(value) => value,
    };

    let mut messages = Vec::new();
    if !value.is_string() {
        messages.push("The file name must be a string.".to_owned());
    }
    if php_size(&value) > FILE_NAME_MAX {
        messages.push(format!(
            "The file name may not be greater than {FILE_NAME_MAX} characters."
        ));
    }
    let name = php_string(&value);
    if !AUDIO_EXTENSIONS.contains(&extension(&name).as_str()) {
        messages.push("Unsupported audio file".to_owned());
    }

    if messages.is_empty() {
        Ok(name)
    } else {
        Err(messages)
    }
}

/// `file_size`: `required`, `numeric`, `integer`, `min:1`, `max`. As the field has a numeric rule,
/// the size messages are the numeric ones whatever the value.
fn validated_file_size(value: Option<Value>, max: i64) -> Result<i64, Vec<String>> {
    let value = match value {
        None | Some(Value::Null) => {
            return Err(vec!["The file size field is required.".to_owned()]);
        }
        Some(Value::Object(items)) if items.is_empty() => {
            return Err(vec!["The file size field is required.".to_owned()]);
        }
        Some(value) => value,
    };

    let number = match &value {
        Value::Number(_) | Value::String(_) => numeric(&php_string(&value)),
        _ => None,
    };
    let is_integer = !value.is_object() && is_php_integer(&php_string(&value));
    // `getSize()`, `None` when its exponent is out of the range Laravel compares.
    let size = match number {
        Some(number) => number.within_range.then_some(number.value),
        None => Some(php_size(&value) as f64),
    };

    let mut messages = Vec::new();
    if number.is_none() {
        messages.push("The file size must be a number.".to_owned());
    }
    if !is_integer {
        messages.push("The file size must be an integer.".to_owned());
    }
    if size.is_none_or(|size| size < 1.0) {
        messages.push("The file size must be at least 1.".to_owned());
    }
    if size.is_none_or(|size| size > max as f64) {
        messages.push(format!("The file size may not be greater than {max}."));
    }

    if messages.is_empty() {
        Ok(php_int(&value))
    } else {
        Err(messages)
    }
}

#[derive(Clone, Copy)]
struct Numeric {
    value: f64,
    within_range: bool,
}

/// `is_numeric()` on a trimmed string.
fn numeric(string: &str) -> Option<Numeric> {
    // Rust also parses `inf` and `nan`.
    let has_number_characters = string
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'+' | b'-' | b'.' | b'e' | b'E'));
    let value = string.parse().ok().filter(|_| has_number_characters)?;
    let within_range = string
        .split_once(['e', 'E'])
        .is_none_or(|(_, exponent)| (-1000..=1000).contains(&php_string_to_int(exponent)));
    Some(Numeric {
        value,
        within_range,
    })
}

/// `filter_var($value, FILTER_VALIDATE_INT)` on a trimmed string: no leading zeros.
fn is_php_integer(string: &str) -> bool {
    let digits = string.strip_prefix(['+', '-']).unwrap_or(string);
    (digits == "0" || !digits.starts_with('0')) && string.parse::<i64>().is_ok()
}

/// `(string) $value` for a scalar.
fn php_string(value: &Value) -> String {
    match value {
        Value::String(string) => string.clone(),
        Value::Number(number) => php_number_string(number),
        Value::Bool(true) => "1".to_owned(),
        _ => String::new(),
    }
}

/// `Str::lower(pathinfo($name, PATHINFO_EXTENSION))`.
fn extension(name: &str) -> String {
    php_basename(name)
        .rsplit_once('.')
        .map_or_else(String::new, |(_, extension)| extension.to_lowercase())
}

/// The name `SongStorage::generateStorageKey()` keeps: without its directories, Windows ones too.
fn stored_name(file_name: &str) -> String {
    php_basename(&file_name.replace('\\', "/")).to_owned()
}

fn php_basename(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or("")
}

/// `$request->input($field)`, `None` when the field is absent. An array comes as an object.
/// `wrapped_input()` alone answers alike for a scalar and a list of one.
fn present_input(request: &Request, field: &str) -> Option<Value> {
    let mut input = wrapped_input(request, field);
    match input_is_array(request, field) {
        Some(true) => Some(Value::Object(input)),
        None if input.is_empty() => None,
        _ => Some(input.remove("0").unwrap_or_default()),
    }
}

/// Whether the field is an array, `None` when it is absent. The body's field wins over the query
/// string's.
fn input_is_array(request: &Request, field: &str) -> Option<bool> {
    let content_type = request.header("content-type").unwrap_or_default();
    let body = request
        .content()
        .map(|bytes| bytes.as_ref())
        .unwrap_or_default();

    let from_body = if content_type.contains("/json") || content_type.contains("+json") {
        serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|input| input.get(field).map(|v| v.is_array() || v.is_object()))
    } else if content_type
        .to_ascii_lowercase()
        .starts_with("application/x-www-form-urlencoded")
    {
        last_field_is_array(&String::from_utf8_lossy(body), field)
    } else {
        None
    };

    from_body.or_else(|| last_field_is_array(request.uri().query().unwrap_or_default(), field))
}

/// Whether the last `field` of URL-encoded input is a `field[…]`, `None` when it has no `field`.
fn last_field_is_array(input: &str, field: &str) -> Option<bool> {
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

/// Where the AWS SDK sends the requests for a bucket.
#[derive(Debug, PartialEq)]
struct BucketEndpoint {
    scheme: String,
    host: String,
    /// Without a trailing slash.
    path: String,
}

/// The S3 endpoint rule set of the AWS SDK, for the options Koel configures: the bucket goes in
/// the host when it can, unless path-style endpoints are forced or the endpoint is an IP address.
fn bucket_endpoint(
    config: &PresignedUploadConfig,
    bucket: &str,
) -> laravel::Result<BucketEndpoint> {
    let region = config.region.as_str();
    let (scheme, authority, base_path) = match config.endpoint.as_deref() {
        Some(endpoint) => parse_endpoint(endpoint)
            .ok_or_else(|| laravel::Error::msg("AWS_ENDPOINT is not a valid URI."))?,
        None if !is_host_label(region) => {
            return Err(laravel::Error::msg(
                "Region must be a valid RFC host label.",
            ));
        }
        // The SDK defaults to the legacy global endpoint in this region.
        None if region == "us-east-1" => ("https", "s3.amazonaws.com".to_owned(), ""),
        None => (
            "https",
            format!("s3.{region}.{}", partition_dns_suffix(region)),
            "",
        ),
    };

    let fits_in_host = is_bucket_label(bucket)
        || (scheme == "http" && is_host_length(bucket) && bucket.split('.').all(is_bucket_label));
    let path = base_path.trim_end_matches('/');
    let (host, path) =
        if fits_in_host && !config.use_path_style_endpoint && !is_ip_address(&authority) {
            (format!("{bucket}.{authority}"), path.to_owned())
        } else {
            (authority, format!("{path}/{}", raw_url_encode(bucket)))
        };
    Ok(BucketEndpoint {
        scheme: scheme.to_owned(),
        host,
        path,
    })
}

/// An endpoint's scheme, authority without the scheme's default port, and path.
fn parse_endpoint(endpoint: &str) -> Option<(&'static str, String, &str)> {
    let (scheme, rest, default_port) = if let Some(rest) = endpoint.strip_prefix("https://") {
        ("https", rest, ":443")
    } else {
        ("http", endpoint.strip_prefix("http://")?, ":80")
    };
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let authority = authority.strip_suffix(default_port).unwrap_or(authority);
    let is_valid = !authority.is_empty() && !rest.contains(['?', '#', '@']);
    is_valid.then(|| (scheme, authority.to_lowercase(), path))
}

fn is_ip_address(authority: &str) -> bool {
    let host = match authority.strip_prefix('[') {
        Some(ipv6) => ipv6.split(']').next(),
        None => authority.split(':').next(),
    };
    host.is_some_and(|host| host.parse::<IpAddr>().is_ok())
}

fn is_host_length(name: &str) -> bool {
    (3..=63).contains(&name.len())
}

/// `isVirtualHostableS3Bucket()` without subdomains.
fn is_bucket_label(label: &str) -> bool {
    is_host_length(label)
        && is_host_label(label)
        && !label.bytes().any(|byte| byte.is_ascii_uppercase())
}

fn is_host_label(label: &str) -> bool {
    (1..=63).contains(&label.len())
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// The `dnsSuffix` of the region's partition.
fn partition_dns_suffix(region: &str) -> &'static str {
    [
        ("cn-", "amazonaws.com.cn"),
        ("eusc-", "amazonaws.eu"),
        ("us-iso-", "c2s.ic.gov"),
        ("us-isob-", "sc2s.sgov.gov"),
        ("eu-isoe-", "cloud.adc-e.uk"),
        ("us-isof-", "csp.hci.ic.gov"),
    ]
    .into_iter()
    .find(|(prefix, _)| region.starts_with(prefix))
    .map_or("amazonaws.com", |(_, suffix)| suffix)
}

/// `S3UploadUrlSigner::sign()`: a `PutObject` URL whose signature also covers the declared size
/// and `If-None-Match: *`, which `laravel::storage::temporary_upload_url` cannot sign.
fn presigned_url(
    config: &PresignedUploadConfig,
    key: &str,
    size: i64,
    now: Timestamp,
) -> laravel::Result<String> {
    let (Some(access_key), Some(secret), Some(bucket)) = (
        config.key.as_deref(),
        config.secret.as_deref(),
        config.bucket.as_deref(),
    ) else {
        return Err(laravel::Error::msg(
            "The s3 disk needs AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY and AWS_BUCKET.",
        ));
    };
    let BucketEndpoint { scheme, host, path } = bucket_endpoint(config, bucket)?;
    let region = config.region.as_str();
    let path = format!("{path}/{}", raw_url_encode(key).replace("%2F", "/"));

    let date_time = now.strftime("%Y%m%dT%H%M%SZ").to_string();
    let credential = raw_url_encode(&format!(
        "{access_key}/{}",
        credential_scope(&date_time, region)
    ));
    let signed_headers = raw_url_encode(SIGNED_HEADERS);

    let canonical_request = format!(
        "PUT\n{path}\n\
         X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Content-Sha256=UNSIGNED-PAYLOAD\
         &X-Amz-Credential={credential}&X-Amz-Date={date_time}\
         &X-Amz-Expires={EXPIRES_IN_SECONDS}&X-Amz-SignedHeaders={signed_headers}\n\
         content-length:{size}\nhost:{host}\nif-none-match:*\n\n\
         {SIGNED_HEADERS}\nUNSIGNED-PAYLOAD"
    );
    let signature = signature(secret, region, &date_time, &canonical_request);

    // The SDK appends its parameters in this order, not in the canonical one.
    Ok(format!(
        "{scheme}://{host}{path}?X-Amz-Content-Sha256=UNSIGNED-PAYLOAD\
         &X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential={credential}\
         &X-Amz-Date={date_time}&X-Amz-SignedHeaders={signed_headers}\
         &X-Amz-Expires={EXPIRES_IN_SECONDS}&X-Amz-Signature={signature}"
    ))
}

/// The scope of a signature made at `date_time`, which starts with the date as `YYYYMMDD`.
fn credential_scope(date_time: &str, region: &str) -> String {
    format!("{}/{region}/s3/aws4_request", &date_time[..8])
}

/// AWS Signature Version 4 of a canonical request, in hexadecimal.
fn signature(secret: &str, region: &str, date_time: &str, canonical_request: &str) -> String {
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{date_time}\n{}\n{}",
        credential_scope(date_time, region),
        hex::encode(Sha256::digest(canonical_request.as_bytes())),
    );
    let signing_key = [&date_time[..8], region, "s3", "aws4_request"]
        .into_iter()
        .fold(format!("AWS4{secret}").into_bytes(), |key, part| {
            user::hmac_sha256(&key, part.as_bytes()).to_vec()
        });
    hex::encode(user::hmac_sha256(&signing_key, string_to_sign.as_bytes()))
}

/// PHP's `rawurlencode()`: `A-Z a-z 0-9 - _ . ~` stay, the rest is `%XX`.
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

/// Laravel's `ValidationException` rendered as JSON.
fn validation_failed(errors: Vec<(&str, Vec<String>)>) -> Response {
    let first = errors
        .first()
        .and_then(|(_, messages)| messages.first())
        .cloned()
        .unwrap_or_default();
    let count: usize = errors.iter().map(|(_, messages)| messages.len()).sum();
    let message = match count {
        0 | 1 => first,
        2 => format!("{first} (and 1 more error)"),
        _ => format!("{first} (and {} more errors)", count - 1),
    };

    let errors: Map<String, Value> = errors
        .into_iter()
        .map(|(field, messages)| (field.to_owned(), Value::from(messages)))
        .collect();
    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from(message));
    body.insert("errors".to_owned(), Value::Object(errors));
    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &Value::Object(body))
}

fn server_error() -> Response {
    exception_response(StatusCode::INTERNAL_SERVER_ERROR, "Server Error")
}

/// Laravel's non-debug exception JSON, pretty-printed.
fn exception_response(status: StatusCode, message: &str) -> Response {
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    (status, body).with_header("content-type", "application/json")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(region: &str, endpoint: Option<&str>, path_style: bool) -> PresignedUploadConfig {
        PresignedUploadConfig {
            key: Some("test-key".to_owned()),
            secret: Some("test-secret".to_owned()),
            region: region.to_owned(),
            bucket: Some("koel".to_owned()),
            endpoint: endpoint.map(str::to_owned),
            use_path_style_endpoint: path_style,
            max_size_in_mib: None,
        }
    }

    /// The presigned URL example of AWS's Signature Version 4 documentation.
    #[test]
    fn signature_matches_the_example_of_the_aws_documentation() {
        let canonical_request = "GET\n/test.txt\n\
            X-Amz-Algorithm=AWS4-HMAC-SHA256\
            &X-Amz-Credential=AKIAIOSFODNN7EXAMPLE%2F20130524%2Fus-east-1%2Fs3%2Faws4_request\
            &X-Amz-Date=20130524T000000Z&X-Amz-Expires=86400&X-Amz-SignedHeaders=host\n\
            host:examplebucket.s3.amazonaws.com\n\nhost\nUNSIGNED-PAYLOAD";

        assert_eq!(
            signature(
                "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
                "us-east-1",
                "20130524T000000Z",
                canonical_request,
            ),
            "aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404"
        );
    }

    #[test]
    fn the_bucket_goes_in_the_host_when_it_can() {
        for (region, endpoint, path_style, bucket, expected) in [
            (
                "us-east-1",
                None,
                false,
                "koel",
                "https://koel.s3.amazonaws.com",
            ),
            (
                "us-east-1",
                None,
                true,
                "koel",
                "https://s3.amazonaws.com/koel",
            ),
            (
                "eu-west-3",
                None,
                false,
                "koel",
                "https://koel.s3.eu-west-3.amazonaws.com",
            ),
            (
                "eu-west-3",
                None,
                false,
                "my.koel",
                "https://s3.eu-west-3.amazonaws.com/my.koel",
            ),
            (
                "cn-north-1",
                None,
                false,
                "koel",
                "https://koel.s3.cn-north-1.amazonaws.com.cn",
            ),
            (
                "auto",
                Some("https://R2.example.com:443/"),
                false,
                "koel",
                "https://koel.r2.example.com",
            ),
            (
                "auto",
                Some("http://minio:9000/base/"),
                true,
                "koel",
                "http://minio:9000/base/koel",
            ),
            (
                "auto",
                Some("http://127.0.0.1:9000"),
                false,
                "koel",
                "http://127.0.0.1:9000/koel",
            ),
            (
                "auto",
                Some("http://minio:9000"),
                false,
                "my.koel",
                "http://minio:9000/my.koel",
            ),
            (
                "auto",
                Some("http://minio:9000"),
                false,
                "our.koel",
                "http://our.koel.minio:9000",
            ),
        ] {
            let endpoint = bucket_endpoint(&config(region, endpoint, path_style), bucket).unwrap();
            let BucketEndpoint { scheme, host, path } = endpoint;
            assert_eq!(format!("{scheme}://{host}{path}"), expected);
        }

        for endpoint in ["storage.example.com", "ftp://example.com", "https://"] {
            assert!(bucket_endpoint(&config("auto", Some(endpoint), false), "koel").is_err());
        }
        assert!(bucket_endpoint(&config("bad region", None, false), "koel").is_err());
    }

    #[test]
    fn file_sizes_are_validated_like_laravel() {
        const NUMBER: &str = "The file size must be a number.";
        const INTEGER: &str = "The file size must be an integer.";
        const MIN: &str = "The file size must be at least 1.";
        const MAX: &str = "The file size may not be greater than 2000.";

        let list_of_one = Map::from_iter([("0".to_owned(), Value::from(5))]);
        for (value, expected) in [
            (Value::from(1), Ok(1)),
            (Value::from(2000), Ok(2000)),
            (Value::from("1234"), Ok(1234)),
            (Value::from("+5"), Ok(5)),
            (Value::from(5.0), Ok(5)),
            (Value::from(0), Err(vec![MIN])),
            (Value::from("-0"), Err(vec![MIN])),
            (Value::from(-3), Err(vec![MIN])),
            (Value::from(2001), Err(vec![MAX])),
            (Value::from("007"), Err(vec![INTEGER])),
            (Value::from("1e2"), Err(vec![INTEGER])),
            (Value::from(1.5), Err(vec![INTEGER])),
            (Value::from("1e2000"), Err(vec![INTEGER, MIN, MAX])),
            (Value::from("99999999999999999999"), Err(vec![INTEGER, MAX])),
            (Value::from("abc"), Err(vec![NUMBER, INTEGER])),
            (Value::from("inf"), Err(vec![NUMBER, INTEGER])),
            (Value::from(true), Err(vec![NUMBER])),
            (Value::from(false), Err(vec![NUMBER, INTEGER, MIN])),
            (Value::Object(list_of_one), Err(vec![NUMBER, INTEGER])),
            (
                Value::Object(Map::new()),
                Err(vec!["The file size field is required."]),
            ),
        ] {
            let expected =
                expected.map_err(|messages| messages.into_iter().map(str::to_owned).collect());
            assert_eq!(
                validated_file_size(Some(value.clone()), 2000),
                expected,
                "{value}"
            );
        }
    }

    #[test]
    fn stored_names_drop_directories() {
        for (name, expected) in [
            ("song.mp3", "song.mp3"),
            ("../../etc/passwd.mp3", "passwd.mp3"),
            ("..\\..\\windows\\song.mp3", "song.mp3"),
            ("song.mp3/", "song.mp3"),
        ] {
            assert_eq!(stored_name(name), expected);
        }
    }

    #[test]
    fn the_size_limit_defaults_to_two_gibibytes() {
        let mut config = config("auto", None, false);
        assert_eq!(config.max_size(), 2_147_483_648);
        for (size, expected) in [("0", 2_147_483_648), ("3", 3 * MIB)] {
            config.max_size_in_mib = Some(size.to_owned());
            assert_eq!(config.max_size(), expected);
        }
    }
}
