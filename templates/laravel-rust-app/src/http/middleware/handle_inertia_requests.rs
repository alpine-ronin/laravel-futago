use laravel::inertia::{self, Props, props};
use laravel::prelude::*;
use serde_json::Value;

pub struct HandleInertiaRequests;

impl inertia::Middleware for HandleInertiaRequests {
    async fn share(&self, request: &Request) -> laravel::Result<Props> {
        let session = request.session()?;
        let errors = futago_laravel::inertia::validation_errors(session.get::<Value>("errors"));

        Ok(props! {
            errors => errors,
        })
    }

    fn version(&self) -> Option<String> {
        futago_laravel::inertia::version()
    }

    fn configure(&self, config: inertia::Config) -> inertia::Config {
        futago_laravel::inertia::configure(config)
    }
}
