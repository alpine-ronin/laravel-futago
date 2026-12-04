use laravel::inertia::{self, Props, props};
use laravel::prelude::*;
use serde_json::json;

use crate::{
    http::handlers::dashboard::local_user_id,
    models::{Account, PingCrmUser},
};

pub struct HandleInertiaRequests;

impl inertia::Middleware for HandleInertiaRequests {
    async fn share(&self, request: &Request) -> laravel::Result<Props> {
        let auth_user = if let Ok(user_id) = local_user_id(request) {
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

        Ok(props! {
            errors => json!({}),
            auth => json!({"user": auth_user}),
            flash => flash,
        })
    }

    fn version(&self) -> Option<String> {
        std::env::var("FUTAGO_INERTIA_VERSION")
            .ok()
            .filter(|version| !version.is_empty())
    }

    fn error_page(&self) -> Option<&str> {
        Some("Error")
    }
}
