use laravel::db;
use serde_json::Value;

/// `Organization::DEFAULT_SLUG`.
const DEFAULT_SLUG: &str = "koel";

/// The organization a new user joins and whether it already has an owner.
#[derive(db::FromRow)]
pub struct Organization {
    pub id: String,
    pub owner_id: Option<i64>,
}

/// `OrganizationService::getCurrentOrganization()`: the signed-in user's organization, else
/// `Organization::default()`.
pub async fn current(signed_in_user_id: Option<i64>) -> laravel::Result<Organization> {
    if let Some(user_id) = signed_in_user_id {
        let organization = db::query!(
            "SELECT organizations.id, organizations.owner_id::bigint AS owner_id \
             FROM organizations JOIN users ON users.organization_id = organizations.id \
             WHERE users.id = {user_id}"
        )
        .select_one_as::<Organization>()
        .await?;
        if let Some(organization) = organization {
            return Ok(organization);
        }
    }

    default().await
}

/// `Organization::default()`: `firstOrCreate(['slug' => 'koel'], ['name' => 'Koel'])`, with the
/// lowercase ULID `HasUlids` gives a new row.
async fn default() -> laravel::Result<Organization> {
    let existing = db::query!(
        "SELECT id, owner_id::bigint AS owner_id FROM organizations \
         WHERE slug = {DEFAULT_SLUG} LIMIT 1"
    )
    .select_one_as::<Organization>()
    .await?;
    if let Some(organization) = existing {
        return Ok(organization);
    }

    let id = laravel::str::ulid().to_string().to_lowercase();
    let seconds = laravel::now().timestamp().as_second();
    db::query!(
        "INSERT INTO organizations (id, slug, name, updated_at, created_at) \
         VALUES ({id}, {DEFAULT_SLUG}, 'Koel', \
         to_timestamp({seconds}) AT TIME ZONE 'UTC', to_timestamp({seconds}) AT TIME ZONE 'UTC')"
    )
    .update()
    .await?;

    Ok(Organization { id, owner_id: None })
}

/// The name in the organization's `branding` setting, which only Koel Plus reads.
pub async fn branding_name(id: &str) -> laravel::Result<Option<String>> {
    let branding = db::query!(
        "SELECT value FROM settings WHERE key = 'branding' AND organization_id = {id} LIMIT 1"
    )
    .select_one_as::<String>()
    .await?
    .and_then(|value| serde_json::from_str::<Value>(&value).ok());

    Ok(branding
        .as_ref()
        .and_then(|branding| branding.get("name"))
        .and_then(Value::as_str)
        .map(str::to_owned))
}

/// `Organization::claimOwnership()`: the first user created in an organization without an owner
/// becomes its owner.
pub async fn claim_ownership(organization: &Organization, user_id: i64) -> laravel::Result<()> {
    if organization.owner_id.is_some() {
        return Ok(());
    }

    let (id, seconds) = (&organization.id, laravel::now().timestamp().as_second());
    db::query!(
        "UPDATE organizations SET owner_id = {user_id}, \
         updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' WHERE id = {id}"
    )
    .update()
    .await?;

    Ok(())
}
