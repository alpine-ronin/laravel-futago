use laravel::foundation::ApplicationBuilder;
use laravel::{Application, inertia};

use crate::http::middleware::HandleInertiaRequests;
use crate::routes;

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_providers(|providers| {
            providers.add(futago_laravel::FutagoServiceProvider);
        })
        .with_routing(|routing, _| {
            routing
                .web(routes::web::routes)
                .api(routes::api::routes)
                .health("/up");
        })
        .with_middleware(|middleware, _| {
            middleware.web(|web| {
                web.prepend(futago_laravel::legacy_session::legacy_cookies)
                    .append(inertia::middleware(HandleInertiaRequests))
                    .append(futago_laravel::laravel_redirects);
            });
        })
}

pub fn create() -> Application {
    configure().create()
}
