use laravel::http::Request;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::time::Timestamp;

use crate::{
    http::identity,
    models::{Organization, PingCrmUser},
};

#[laravel::query]
#[derive(serde::Serialize)]
pub struct OrganizationFilters {
    search: Option<String>,
    trashed: Option<String>,
}

impl OrganizationFilters {
    /// Laravel's global TrimStrings and ConvertEmptyStringsToNull middleware run before the PHP controller.
    fn normalized(self) -> Self {
        Self {
            search: trimmed_or_null(self.search),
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

pub async fn index(Query(filters): Query<OrganizationFilters>, request: Request) -> laravel::Result<Page> {
    let user_id = identity::user_id(&request)?;
    let user = PingCrmUser::find_or_fail(user_id).await?;
    let filters = filters.normalized();

    let mut organizations = Organization::query().filter(Organization::account_id.eq(user.account_id));
    if let Some(search) = filters.search_term() {
        // PHP's `like` on PostgreSQL is case-sensitive and keeps `%`/`_` as wildcards.
        organizations = organizations.filter(Organization::name.like_case_sensitive(format!("%{search}%")));
    }
    organizations = match filters.trashed.as_deref() {
        Some("with") => organizations,
        Some("only") => organizations.filter(Organization::deleted_at.is_not_null()),
        _ => organizations.filter(Organization::deleted_at.is_null()),
    };

    let organizations = organizations
        .order_by(Organization::name)
        .paginate(10)
        .await?
        .with_query_string()
        .map(|organization| OrganizationRow {
            id: organization.id,
            name: organization.name,
            phone: organization.phone,
            city: organization.city,
            deleted_at: organization.deleted_at,
        });

    Ok(inertia::render(
        "Organizations/Index",
        props! { filters, organizations },
    ))
}

pub async fn create(request: Request) -> laravel::Result<Page> {
    identity::user_id(&request)?;

    Ok(inertia::render("Organizations/Create", ()))
}

#[derive(serde::Serialize)]
struct OrganizationRow {
    id: i64,
    name: String,
    phone: Option<String>,
    city: Option<String>,
    #[serde(serialize_with = "laravel_timestamp")]
    deleted_at: Option<Timestamp>,
}

/// Laravel's JSON form of a date: microseconds, UTC, `Z` suffix.
fn laravel_timestamp<S: serde::Serializer>(timestamp: &Option<Timestamp>, serializer: S) -> Result<S::Ok, S::Error> {
    match timestamp {
        Some(timestamp) => serializer.collect_str(&timestamp.strftime("%Y-%m-%dT%H:%M:%S%.6fZ")),
        None => serializer.serialize_none(),
    }
}
