use laravel::http::{Redirect, Request};
use laravel::model::create;
use laravel::validation::{Field, RuleError, Validate, ValidatesRequest, ValidationRule};

use crate::{
    http::identity,
    models::{Contact, Organization, PingCrmUser},
};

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

        let request = field.request("InvalidOrganization")?;
        let user_id = identity::user_id(request)?;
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

#[cfg(test)]
mod tests {
    use super::StoreContactInput;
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
}
