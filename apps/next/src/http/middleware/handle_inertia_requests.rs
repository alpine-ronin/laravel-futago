use futago_laravel::identity;
use laravel::inertia::{self, Props, props};
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::models::{Account, PingCrmUser};

pub struct HandleInertiaRequests;

impl inertia::Middleware for HandleInertiaRequests {
    async fn share(&self, request: &Request) -> laravel::Result<Props> {
        let auth_user = if let Ok(user_id) = identity::user_id(request) {
            let user = PingCrmUser::find_or_fail(user_id).await?;
            let account = Account::find_or_fail(user.account_id).await?;

            json!({
                "id": user.id,
                "first_name": user.first_name,
                "last_name": user.last_name,
                "email": user.email,
                "owner": user.owner,
                "account": {
                    "id": account.id,
                    "name": account.name,
                },
            })
        } else {
            serde_json::Value::Null
        };
        let session = request.session()?;
        let flash = json!({
            "success": session.get::<String>("success"),
            "error": session.get::<String>("error"),
        });
        let errors = futago_laravel::inertia::validation_errors(session.get::<Value>("errors"));

        Ok(props! {
            errors => errors,
            auth => json!({"user": auth_user}),
            flash => flash,
        })
    }

    fn version(&self) -> Option<String> {
        futago_laravel::inertia::version()
    }

    fn configure(&self, config: inertia::Config) -> inertia::Config {
        futago_laravel::inertia::configure(config)
    }
}
