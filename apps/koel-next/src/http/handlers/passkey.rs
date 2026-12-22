use std::fmt::Write as _;

use futago_laravel::json_api::json_date;
use laravel::db;
use laravel::http::{NoContent, StatusCode};
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Map, Value};

use crate::http::guards;
use crate::models::passkey as passkeys;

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
