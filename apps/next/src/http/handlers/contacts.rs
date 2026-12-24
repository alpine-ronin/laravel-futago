use std::collections::HashMap;

use futago_laravel::identity;
use laravel::context;
use laravel::db::col;
use laravel::http::{Redirect, Request};
use laravel::inertia::{self, Page, props};
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::time::Timestamp;
use laravel::validation::{Field, RuleError, Sometimes, Validate, ValidatesRequest, ValidationRule};

use crate::models::{Contact, Organization, PingCrmUser};

#[laravel::query]
#[derive(serde::Serialize)]
pub struct ContactFilters {
    search: Option<String>,
    trashed: Option<String>,
}

impl ContactFilters {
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

pub async fn index(Query(filters): Query<ContactFilters>, request: Request) -> laravel::Result<Page> {
    let user_id = identity::user_id(&request)?;
    let user = PingCrmUser::find_or_fail(user_id).await?;
    let filters = filters.normalized();

    let mut contacts = Contact::query().filter(Contact::account_id.eq(user.account_id));
    if let Some(search) = filters.search_term() {
        // PHP's `like` on PostgreSQL is case-sensitive and keeps `%`/`_` as wildcards.
        let pattern = format!("%{search}%");
        let organization_ids: Vec<i64> = Organization::query()
            .filter(Organization::name.like_case_sensitive(&pattern) & col("deleted_at").is_null())
            .pluck(Organization::id)
            .await?;
        contacts = contacts.filter(
            Contact::first_name.like_case_sensitive(&pattern)
                | Contact::last_name.like_case_sensitive(&pattern)
                | Contact::email.like_case_sensitive(&pattern)
                | Contact::organization_id.is_in(organization_ids),
        );
    }
    contacts = match filters.trashed.as_deref() {
        Some("with") => contacts,
        Some("only") => contacts.filter(Contact::deleted_at.is_not_null()),
        _ => contacts.filter(Contact::deleted_at.is_null()),
    };

    let page = contacts
        .order_by(Contact::last_name)
        .order_by(Contact::first_name)
        .paginate(10)
        .await?
        .with_query_string();

    let organization_ids: Vec<i64> = page
        .items()
        .iter()
        .filter_map(|contact| contact.organization_id)
        .collect();
    let organizations: HashMap<i64, String> = Organization::query()
        .filter(Organization::id.is_in(organization_ids) & col("deleted_at").is_null())
        .get()
        .await?
        .into_iter()
        .map(|organization| (organization.id, organization.name))
        .collect();

    let contacts = page.map(|contact| ContactRow {
        id: contact.id,
        name: format!("{} {}", contact.first_name, contact.last_name),
        phone: contact.phone,
        city: contact.city,
        deleted_at: contact.deleted_at,
        organization: contact
            .organization_id
            .and_then(|id| organizations.get(&id))
            .map(|name| OrganizationName { name: name.clone() }),
    });

    Ok(inertia::render("Contacts/Index", props! { filters, contacts }))
}

#[derive(serde::Serialize)]
struct ContactRow {
    id: i64,
    name: String,
    phone: Option<String>,
    city: Option<String>,
    #[serde(serialize_with = "laravel_timestamp")]
    deleted_at: Option<Timestamp>,
    organization: Option<OrganizationName>,
}

#[derive(serde::Serialize)]
struct OrganizationName {
    name: String,
}

/// Laravel's JSON form of a date: microseconds, UTC, `Z` suffix.
fn laravel_timestamp<S: serde::Serializer>(timestamp: &Option<Timestamp>, serializer: S) -> Result<S::Ok, S::Error> {
    match timestamp {
        Some(timestamp) => serializer.collect_str(&timestamp.strftime("%Y-%m-%dT%H:%M:%S%.6fZ")),
        None => serializer.serialize_none(),
    }
}

pub async fn create(request: Request) -> laravel::Result<Page> {
    let user_id = identity::user_id(&request)?;
    let user = PingCrmUser::find_or_fail(user_id).await?;
    let organizations = organization_options(user.account_id).await?;

    Ok(inertia::render("Contacts/Create", props! { organizations }))
}

/// The contact is bound before the account is checked and with trashed rows, like the PHP route binding.
pub async fn edit(Params(contact): Params<String>, request: Request) -> laravel::Result<Page> {
    let user_id = identity::user_id(&request)?;
    let Ok(contact_id) = contact.parse::<i64>() else {
        laravel::abort!(404);
    };
    let contact = Contact::find_or_fail(contact_id).await?;
    let user = PingCrmUser::find_or_fail(user_id).await?;
    let organizations = organization_options(user.account_id).await?;

    let contact = EditableContact {
        id: contact.id,
        first_name: contact.first_name,
        last_name: contact.last_name,
        organization_id: contact.organization_id,
        email: contact.email,
        phone: contact.phone,
        address: contact.address,
        city: contact.city,
        region: contact.region,
        country: contact.country,
        postal_code: contact.postal_code,
        deleted_at: contact.deleted_at,
    };

    Ok(inertia::render("Contacts/Edit", props! { contact, organizations }))
}

#[derive(serde::Serialize)]
struct EditableContact {
    id: i64,
    first_name: String,
    last_name: String,
    organization_id: Option<i64>,
    email: Option<String>,
    phone: Option<String>,
    address: Option<String>,
    city: Option<String>,
    region: Option<String>,
    country: Option<String>,
    postal_code: Option<String>,
    #[serde(serialize_with = "laravel_timestamp")]
    deleted_at: Option<Timestamp>,
}

async fn organization_options(account_id: i64) -> laravel::Result<Vec<OrganizationOption>> {
    Ok(Organization::query()
        .filter(Organization::account_id.eq(account_id) & Organization::deleted_at.is_null())
        .order_by(Organization::name)
        .get()
        .await?
        .into_iter()
        .map(|organization| OrganizationOption {
            id: organization.id,
            name: organization.name,
        })
        .collect())
}

#[derive(serde::Serialize)]
struct OrganizationOption {
    id: i64,
    name: String,
}

#[derive(serde::Deserialize, Validate)]
struct StoreContactInput {
    #[validate(required, max_length(50))]
    first_name: String,
    #[validate(required, max_length(50))]
    last_name: String,
    #[validate(InvalidOrganization)]
    organization_id: Option<i64>,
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

/// PHP's `validate()` returns only the keys the request sent, so `update()` leaves the others untouched.
#[laravel::input(fills = Contact)]
#[validate(anyone)]
struct UpdateContactInput {
    #[validate(required, max_length(50))]
    first_name: String,
    #[validate(required, max_length(50))]
    last_name: String,
    #[validate(InvalidOrganization)]
    organization_id: Sometimes<Option<i64>>,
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

/// Context key of the user whose account `InvalidOrganization` checks: laravel-rust 0.5 hides the
/// request from custom rules, and a `rules` hook would skip the rule when another field fails to decode.
const ORGANIZATION_USER: &str = "futago.contacts.organization_user";

#[derive(Debug)]
struct InvalidOrganization;

impl ValidationRule for InvalidOrganization {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        let Some(organization_id) = field
            .value
            .and_then(|value| value.as_str())
            .and_then(|value| value.parse::<i64>().ok())
        else {
            return Ok(());
        };

        let user_id: i64 = context::get_hidden(ORGANIZATION_USER)
            .ok_or_else(|| laravel::abort_with(500, "InvalidOrganization needs the user in the context."))?;
        let user = PingCrmUser::find_or_fail(user_id).await?;
        let organizations = Organization::query()
            .filter(Organization::id.eq(organization_id) & Organization::account_id.eq(user.account_id))
            .get()
            .await?;

        if organizations.is_empty() {
            Err(field.reject("The selected organization id is invalid."))
        } else {
            Ok(())
        }
    }
}

impl ValidatesRequest for StoreContactInput {
    async fn authorize(_request: &Request) -> laravel::Result<bool> {
        Ok(true)
    }
}

pub async fn store(request: Request) -> laravel::Result<Redirect> {
    let user_id = identity::user_id(&request)?;
    context::add_hidden(ORGANIZATION_USER, user_id);
    let input = request.validate::<StoreContactInput>().await?;
    let user = PingCrmUser::find_or_fail(user_id).await?;

    create!(Contact {
        account_id: user.account_id,
        organization_id: input.organization_id,
        first_name: input.first_name,
        last_name: input.last_name,
        email: input.email,
        phone: input.phone,
        address: input.address,
        city: input.city,
        region: input.region,
        country: input.country,
        postal_code: input.postal_code,
    })
    .await?;

    Ok(Redirect::to("/contacts").with("success", "Contact created."))
}

/// Bound like `edit`, so a trashed or another account's contact is updated as the PHP route does.
pub async fn update(Params(contact): Params<String>, request: Request) -> laravel::Result<Redirect> {
    let user_id = identity::user_id(&request)?;
    let Ok(contact_id) = contact.parse::<i64>() else {
        laravel::abort!(404);
    };
    let mut contact = Contact::find_or_fail(contact_id).await?;
    context::add_hidden(ORGANIZATION_USER, user_id);
    let input = request.validate::<UpdateContactInput>().await?;

    update!(contact { ..input }).await?;

    Ok(Redirect::back().with("success", "Contact updated."))
}

/// Bound like `edit`. PHP's soft delete stamps `deleted_at` again even on a trashed contact.
pub async fn destroy(Params(contact): Params<String>, request: Request) -> laravel::Result<Redirect> {
    identity::user_id(&request)?;
    let Ok(contact_id) = contact.parse::<i64>() else {
        laravel::abort!(404);
    };
    let mut contact = Contact::find_or_fail(contact_id).await?;

    update!(contact {
        deleted_at: Some(laravel::now().timestamp()),
    })
    .await?;

    Ok(Redirect::back().with("success", "Contact deleted."))
}

/// Bound like `edit`. Restoring a live contact writes nothing, like PHP's `save()` on a clean model.
pub async fn restore(Params(contact): Params<String>, request: Request) -> laravel::Result<Redirect> {
    identity::user_id(&request)?;
    let Ok(contact_id) = contact.parse::<i64>() else {
        laravel::abort!(404);
    };
    let mut contact = Contact::find_or_fail(contact_id).await?;

    update!(contact { deleted_at: None }).await?;

    Ok(Redirect::back().with("success", "Contact restored."))
}

#[cfg(test)]
mod tests {
    use super::{ContactFilters, ContactRow, StoreContactInput};
    use laravel::validation::Validate;

    #[tokio::test]
    async fn contact_input_accepts_nullable_fields_and_rejects_invalid_fields() {
        let valid = StoreContactInput {
            first_name: "Jane".to_owned(),
            last_name: "Doe".to_owned(),
            organization_id: None,
            email: None,
            phone: None,
            address: None,
            city: None,
            region: None,
            country: None,
            postal_code: None,
        };
        assert!(valid.validate().await.is_ok());

        let invalid = StoreContactInput {
            first_name: String::new(),
            email: Some("not-an-email".to_owned()),
            country: Some("USA".to_owned()),
            ..valid
        };
        assert!(invalid.validate().await.is_err());
    }

    fn filters(search: Option<&str>, trashed: Option<&str>) -> ContactFilters {
        ContactFilters {
            search: search.map(str::to_owned),
            trashed: trashed.map(str::to_owned),
        }
        .normalized()
    }

    #[test]
    fn contact_filters_are_trimmed_and_empty_values_become_null() {
        let normalized = filters(Some("  Martin \u{200B}"), Some(" with "));
        assert_eq!(normalized.search.as_deref(), Some("Martin"));
        assert_eq!(normalized.trashed.as_deref(), Some("with"));
        assert_eq!(normalized.search_term(), Some("Martin"));

        let empty = filters(Some("   "), Some(""));
        assert_eq!(empty.search, None);
        assert_eq!(empty.trashed, None);
    }

    #[test]
    fn a_falsy_search_is_kept_in_the_filters_but_not_applied() {
        let zero = filters(Some("0"), None);
        assert_eq!(zero.search.as_deref(), Some("0"));
        assert_eq!(zero.search_term(), None);
    }

    #[test]
    fn deleted_at_serializes_like_laravel_dates() {
        let row = ContactRow {
            id: 1,
            name: "Martin Abbott".to_owned(),
            phone: None,
            city: None,
            deleted_at: Some("2024-01-02T03:04:05.123456Z".parse().unwrap()),
            organization: None,
        };
        assert_eq!(
            serde_json::to_value(row).unwrap()["deleted_at"],
            "2024-01-02T03:04:05.123456Z"
        );
    }
}
