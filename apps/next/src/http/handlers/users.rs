use laravel::http::Request;
use laravel::inertia::{self, Page, props};
use laravel::model::model;
use laravel::prelude::*;
use laravel::time::Timestamp;
use laravel::url;

use crate::{http::identity, models::PingCrmUser};

/// The index reads `photo_path` and `deleted_at`, which `PingCrmUser` leaves out so that it still
/// loads from schemas that lack them.
#[model(table = "users")]
struct AccountUser {
    id: i64,
    account_id: i64,
    first_name: String,
    last_name: String,
    email: String,
    owner: bool,
    photo_path: Option<String>,
    deleted_at: Option<Timestamp>,
}

#[laravel::query]
#[derive(serde::Serialize)]
pub struct UserFilters {
    search: Option<String>,
    role: Option<String>,
    trashed: Option<String>,
}

impl UserFilters {
    /// Laravel's global TrimStrings and ConvertEmptyStringsToNull middleware run before the PHP controller.
    fn normalized(self) -> Self {
        Self {
            search: trimmed_or_null(self.search),
            role: trimmed_or_null(self.role),
            trashed: trimmed_or_null(self.trashed),
        }
    }

    /// PHP's `when()` skips falsy values, and `"0"` is falsy.
    fn search_term(&self) -> Option<&str> {
        self.search.as_deref().filter(|search| *search != "0")
    }
}

fn trimmed_or_null(value: Option<String>) -> Option<String> {
    value
        .map(|value| {
            value
                .trim_matches(|c: char| c.is_whitespace() || matches!(c, '\u{FEFF}' | '\u{200B}' | '\u{200E}'))
                .to_owned()
        })
        .filter(|value| !value.is_empty())
}

pub async fn index(Query(filters): Query<UserFilters>, request: Request) -> laravel::Result<Page> {
    let user_id = identity::user_id(&request)?;
    let user = PingCrmUser::find_or_fail(user_id).await?;
    let filters = filters.normalized();

    let mut users = AccountUser::query().filter(AccountUser::account_id.eq(user.account_id));
    if let Some(search) = filters.search_term() {
        // PHP's `like` on PostgreSQL is case-sensitive and keeps `%`/`_` as wildcards.
        let pattern = format!("%{search}%");
        users = users.filter(
            AccountUser::first_name.like_case_sensitive(&pattern)
                | AccountUser::last_name.like_case_sensitive(&pattern)
                | AccountUser::email.like_case_sensitive(&pattern),
        );
    }
    users = match filters.role.as_deref() {
        Some("user") => users.filter(AccountUser::owner.eq(false)),
        Some("owner") => users.filter(AccountUser::owner.eq(true)),
        _ => users,
    };
    users = match filters.trashed.as_deref() {
        Some("with") => users,
        Some("only") => users.filter(AccountUser::deleted_at.is_not_null()),
        _ => users.filter(AccountUser::deleted_at.is_null()),
    };

    let users: Vec<UserRow> = users
        .order_by(AccountUser::last_name)
        .order_by(AccountUser::first_name)
        .get()
        .await?
        .into_iter()
        .map(|user| UserRow {
            id: user.id,
            name: format!("{} {}", user.first_name, user.last_name),
            email: user.email,
            owner: user.owner,
            photo: photo_url(user.photo_path, 40),
            deleted_at: user.deleted_at,
        })
        .collect();

    Ok(inertia::render("Users/Index", props! { filters, users }))
}

pub async fn create(request: Request) -> laravel::Result<Page> {
    identity::user_id(&request)?;

    Ok(inertia::render("Users/Create", ()))
}

/// PHP binds the user `withTrashed()` and from any account.
pub async fn edit(Params(user): Params<String>, request: Request) -> laravel::Result<Page> {
    identity::user_id(&request)?;
    let Ok(user_id) = user.parse::<i64>() else {
        laravel::abort!(404);
    };
    let user = AccountUser::find_or_fail(user_id).await?;

    let user = EditableUser {
        id: user.id,
        first_name: user.first_name,
        last_name: user.last_name,
        email: user.email,
        owner: user.owner,
        photo: photo_url(user.photo_path, 60),
        deleted_at: user.deleted_at,
    };

    Ok(inertia::render("Users/Edit", props! { user }))
}

#[derive(serde::Serialize)]
struct EditableUser {
    id: i64,
    first_name: String,
    last_name: String,
    email: String,
    owner: bool,
    photo: Option<String>,
    #[serde(serialize_with = "laravel_timestamp")]
    deleted_at: Option<Timestamp>,
}

#[derive(serde::Serialize)]
struct UserRow {
    id: i64,
    name: String,
    email: String,
    owner: bool,
    photo: Option<String>,
    #[serde(serialize_with = "laravel_timestamp")]
    deleted_at: Option<Timestamp>,
}

/// PHP's `URL::route('image', [..., 'w' => $size, 'h' => $size, 'fit' => 'crop'])`, skipped for a
/// falsy path. Laravel encodes the route path with `rawurlencode()`, then restores its `dontEncode`
/// characters.
fn photo_url(photo_path: Option<String>, size: u32) -> Option<String> {
    let path = photo_path.filter(|path| !path.is_empty() && path != "0")?;
    let encoded: String = path
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || b"-_.~/@:;,=+!*|?&#%".contains(&byte) {
                (byte as char).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect();
    Some(url::to(&format!("/img/{encoded}?w={size}&h={size}&fit=crop")))
}

/// Laravel's JSON form of a date: microseconds, UTC, `Z` suffix.
fn laravel_timestamp<S: serde::Serializer>(timestamp: &Option<Timestamp>, serializer: S) -> Result<S::Ok, S::Error> {
    match timestamp {
        Some(timestamp) => serializer.collect_str(&timestamp.strftime("%Y-%m-%dT%H:%M:%S%.6fZ")),
        None => serializer.serialize_none(),
    }
}
