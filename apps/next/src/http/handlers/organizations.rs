use futago_laravel::identity;
use laravel::http::{Redirect, Request};
use laravel::inertia::{self, Page, props};
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::time::Timestamp;
use laravel::validation::{Sometimes, Validate, ValidatesRequest};

use crate::models::{Contact, Organization, PingCrmUser};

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

#[derive(serde::Deserialize, Validate)]
struct StoreOrganizationInput {
    #[validate(required, max_length(100))]
    name: String,
    #[validate(max_length(50), email)]
    email: Option<String>,
    #[validate(max_length(50))]
    phone: Option<String>,
    #[validate(max_length(150))]
    address: Option<String>,
    #[validate(max_length(50))]
    city: Option<String>,
    #[validate(max_length(50))]
    region: Option<String>,
    #[validate(max_length(2))]
    country: Option<String>,
    #[validate(max_length(25))]
    postal_code: Option<String>,
}

impl ValidatesRequest for StoreOrganizationInput {
    async fn authorize(_request: &Request) -> laravel::Result<bool> {
        Ok(true)
    }
}

pub async fn store(request: Request) -> laravel::Result<Redirect> {
    let user_id = identity::user_id(&request)?;
    let input = request.validate::<StoreOrganizationInput>().await?;
    let user = PingCrmUser::find_or_fail(user_id).await?;

    create!(Organization {
        account_id: user.account_id,
        name: input.name,
        email: input.email,
        phone: input.phone,
        address: input.address,
        city: input.city,
        region: input.region,
        country: input.country,
        postal_code: input.postal_code,
    })
    .await?;

    Ok(Redirect::to("/organizations").with("success", "Organization created."))
}

pub async fn edit(Params(organization): Params<String>, request: Request) -> laravel::Result<Page> {
    identity::user_id(&request)?;
    let Ok(organization_id) = organization.parse::<i64>() else {
        laravel::abort!(404);
    };
    let organization = Organization::find_or_fail(organization_id).await?;

    let contacts = Contact::query()
        .filter(Contact::organization_id.eq(organization.id) & Contact::deleted_at.is_null())
        .order_by(Contact::last_name)
        .order_by(Contact::first_name)
        .get()
        .await?
        .into_iter()
        .map(|contact| OrganizationContact {
            id: contact.id,
            name: format!("{} {}", contact.first_name, contact.last_name),
            city: contact.city,
            phone: contact.phone,
        })
        .collect();

    let organization = EditableOrganization {
        id: organization.id,
        name: organization.name,
        email: organization.email,
        phone: organization.phone,
        address: organization.address,
        city: organization.city,
        region: organization.region,
        country: organization.country,
        postal_code: organization.postal_code,
        deleted_at: organization.deleted_at,
        contacts,
    };

    Ok(inertia::render("Organizations/Edit", props! { organization }))
}

/// PHP's `validate()` returns only the keys the request sent, so `update()` leaves the others untouched.
#[laravel::input(fills = Organization)]
#[validate(anyone)]
struct UpdateOrganizationInput {
    #[validate(required, max_length(100))]
    name: String,
    #[validate(max_length(50), email)]
    email: Sometimes<Option<String>>,
    #[validate(max_length(50))]
    phone: Sometimes<Option<String>>,
    #[validate(max_length(150))]
    address: Sometimes<Option<String>>,
    #[validate(max_length(50))]
    city: Sometimes<Option<String>>,
    #[validate(max_length(50))]
    region: Sometimes<Option<String>>,
    #[validate(max_length(2))]
    country: Sometimes<Option<String>>,
    #[validate(max_length(25))]
    postal_code: Sometimes<Option<String>>,
}

/// Bound like `edit`, so a trashed or another account's organization is updated as the PHP route does.
pub async fn update(Params(organization): Params<String>, request: Request) -> laravel::Result<Redirect> {
    identity::user_id(&request)?;
    let Ok(organization_id) = organization.parse::<i64>() else {
        laravel::abort!(404);
    };
    let mut organization = Organization::find_or_fail(organization_id).await?;
    let input = request.validate::<UpdateOrganizationInput>().await?;

    update!(organization { ..input }).await?;

    Ok(Redirect::back().with("success", "Organization updated."))
}

/// Bound like `edit`. PHP's soft delete stamps `deleted_at` again even on a trashed organization.
pub async fn destroy(Params(organization): Params<String>, request: Request) -> laravel::Result<Redirect> {
    identity::user_id(&request)?;
    let Ok(organization_id) = organization.parse::<i64>() else {
        laravel::abort!(404);
    };
    let mut organization = Organization::find_or_fail(organization_id).await?;

    update!(organization {
        deleted_at: Some(laravel::now().timestamp()),
    })
    .await?;

    Ok(Redirect::back().with("success", "Organization deleted."))
}

/// Bound like `edit`. Restoring a live organization writes nothing, like PHP's `save()` on a clean model.
pub async fn restore(Params(organization): Params<String>, request: Request) -> laravel::Result<Redirect> {
    identity::user_id(&request)?;
    let Ok(organization_id) = organization.parse::<i64>() else {
        laravel::abort!(404);
    };
    let mut organization = Organization::find_or_fail(organization_id).await?;

    update!(organization { deleted_at: None }).await?;

    Ok(Redirect::back().with("success", "Organization restored."))
}

#[derive(serde::Serialize)]
struct EditableOrganization {
    id: i64,
    name: String,
    email: Option<String>,
    phone: Option<String>,
    address: Option<String>,
    city: Option<String>,
    region: Option<String>,
    country: Option<String>,
    postal_code: Option<String>,
    #[serde(serialize_with = "laravel_timestamp")]
    deleted_at: Option<Timestamp>,
    contacts: Vec<OrganizationContact>,
}

#[derive(serde::Serialize)]
struct OrganizationContact {
    id: i64,
    name: String,
    city: Option<String>,
    phone: Option<String>,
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
