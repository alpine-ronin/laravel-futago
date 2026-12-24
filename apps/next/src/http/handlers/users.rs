use futago_laravel::identity;
use laravel::config::app::Environment;
use laravel::hash::{self, PasswordHash};
use laravel::http::{Redirect, Request, UploadedFile};
use laravel::inertia::{self, Page, props};
use laravel::model::{create, model, update};
use laravel::prelude::*;
use laravel::time::Timestamp;
use laravel::url;
use laravel::validation::{Field, Rule, RuleError, Rules, Validate, ValidatesRequest, ValidationRule};

use crate::models::PingCrmUser;

/// The index reads `photo_path` and `deleted_at`, which `PingCrmUser` leaves out so that it still
/// loads from schemas that lack them.
#[model(table = "users")]
struct AccountUser {
    id: i64,
    account_id: i64,
    first_name: String,
    last_name: String,
    email: String,
    #[serde(skip)]
    password: Option<PasswordHash>,
    owner: bool,
    photo_path: Option<String>,
    created_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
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

#[derive(serde::Deserialize, Validate)]
struct StoreUserInput {
    #[validate(required, max_length(50))]
    first_name: String,
    #[validate(required, max_length(50))]
    last_name: String,
    #[validate(required, max_length(50), email, unique("users", "email"))]
    email: String,
    password: Option<String>,
    #[validate(required, LaravelBoolean)]
    owner: bool,
    #[validate(image)]
    photo: Option<UploadedFile>,
}

impl ValidatesRequest for StoreUserInput {
    async fn authorize(_request: &Request) -> laravel::Result<bool> {
        Ok(true)
    }
}

/// Laravel's `boolean` rule accepts only `true`, `false`, `0`, `1`, `"0"` and `"1"`, not `"on"` or `"true"`.
#[derive(Debug)]
struct LaravelBoolean;

impl ValidationRule for LaravelBoolean {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        let accepted = field.value.is_none_or(|value| {
            value.is_null()
                || value.is_bool()
                || value.as_str().is_some_and(|text| matches!(text, "0" | "1"))
                || value
                    .as_number()
                    .is_some_and(|number| matches!(number.as_str(), "0" | "1" | "-0"))
        });

        if accepted {
            Ok(())
        } else {
            Err(field.reject("The :attribute field must be true or false."))
        }
    }
}

pub async fn store(request: Request) -> laravel::Result<Redirect> {
    let user_id = identity::user_id(&request)?;
    let input = request.validate::<StoreUserInput>().await?;
    let user = PingCrmUser::find_or_fail(user_id).await?;

    let password = php_password(input.password.unwrap_or_default()).await?;
    let photo_path = match &input.photo {
        Some(photo) => Some(photo.store("users").await?),
        None => None,
    };

    create!(AccountUser {
        account_id: user.account_id,
        first_name: input.first_name,
        last_name: input.last_name,
        email: input.email,
        password: password,
        owner: input.owner,
        photo_path: photo_path,
    })
    .await?;

    Ok(Redirect::to("/users").with("success", "User created."))
}

/// PHP's `setPasswordAttribute` keeps a current bcrypt hash as is and hashes anything else,
/// `null` included as the empty string.
async fn php_password(password: String) -> laravel::Result<PasswordHash> {
    if hash::needs_rehash(&password) {
        hash::make(&password).await
    } else {
        Ok(PasswordHash::from(password))
    }
}

impl AccountUser {
    fn is_demo_user(&self) -> bool {
        self.email == "johndoe@example.com"
    }
}

#[derive(serde::Deserialize, Validate)]
struct UpdateUserInput {
    #[validate(required, max_length(50))]
    first_name: String,
    #[validate(required, max_length(50))]
    last_name: String,
    #[validate(required, max_length(50), email)]
    email: String,
    password: Option<String>,
    #[validate(required, LaravelBoolean)]
    owner: bool,
    #[validate(image)]
    photo: Option<UploadedFile>,
}

impl ValidatesRequest for UpdateUserInput {
    async fn authorize(_request: &Request) -> laravel::Result<bool> {
        Ok(true)
    }

    /// `Rule::unique('users')->ignore($user->id)`, which still counts soft-deleted users.
    async fn rules(&self, request: &Request, rules: Rules) -> laravel::Result<Rules> {
        let user_id: i64 = request.route("user").and_then(|id| id.parse().ok()).or_abort(404)?;

        Ok(rules.field(
            "email",
            [Rule::from(Rule::unique_in::<String>("users", "email").ignore(user_id))],
        ))
    }
}

/// Bound like `edit`. PHP checks the demo user before validating, and only sets a truthy password.
pub async fn update(Params(user): Params<String>, request: Request) -> laravel::Result<Redirect> {
    identity::user_id(&request)?;
    let Ok(user_id) = user.parse::<i64>() else {
        laravel::abort!(404);
    };
    let mut user = AccountUser::find_or_fail(user_id).await?;

    if is_demo_environment() && user.is_demo_user() {
        return Ok(Redirect::back().with("error", "Updating the demo user is not allowed."));
    }

    let input = request.validate::<UpdateUserInput>().await?;

    update!(user {
        first_name: input.first_name,
        last_name: input.last_name,
        email: input.email,
        owner: input.owner,
    })
    .await?;

    if let Some(photo) = &input.photo {
        update!(user {
            photo_path: Some(photo.store("users").await?),
        })
        .await?;
    }

    if let Some(password) = input
        .password
        .filter(|password| !password.is_empty() && password != "0")
    {
        update!(user {
            password: Some(php_password(password).await?),
        })
        .await?;
    }

    Ok(Redirect::back().with("success", "User updated."))
}

/// Bound like `edit`. Deleting a trashed user stamps it again, like PHP's soft `delete()`.
pub async fn destroy(Params(user): Params<String>, request: Request) -> laravel::Result<Redirect> {
    identity::user_id(&request)?;
    let Ok(user_id) = user.parse::<i64>() else {
        laravel::abort!(404);
    };
    let mut user = AccountUser::find_or_fail(user_id).await?;

    if is_demo_environment() && user.is_demo_user() {
        return Ok(Redirect::back().with("error", "Deleting the demo user is not allowed."));
    }

    update!(user {
        deleted_at: Some(laravel::now().timestamp()),
    })
    .await?;

    Ok(Redirect::back().with("success", "User deleted."))
}

/// Bound like `edit`. Restoring a live user writes nothing, like PHP's `save()` on a clean model.
pub async fn restore(Params(user): Params<String>, request: Request) -> laravel::Result<Redirect> {
    identity::user_id(&request)?;
    let Ok(user_id) = user.parse::<i64>() else {
        laravel::abort!(404);
    };
    let mut user = AccountUser::find_or_fail(user_id).await?;

    update!(user { deleted_at: None }).await?;

    Ok(Redirect::back().with("success", "User restored."))
}

fn is_demo_environment() -> bool {
    matches!(&laravel::config().app.env, Environment::Other(env) if env == "demo")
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
