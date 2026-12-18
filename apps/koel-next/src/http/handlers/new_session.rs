use std::collections::BTreeMap;

use futago_laravel::legacy_session::{self, LegacySession};
use futago_laravel::php::{Key, Value};
use futago_laravel::{legacy_form, legacy_rate_limiter};
use laravel::prelude::*;

use crate::http::guards;
use crate::models::{organization, user};

/// `User::DEMO_PASSWORD`.
const DEMO_PASSWORD: &str = "demo";
/// `User::DEMO_USER_DOMAIN`.
const DEMO_USER_DOMAIN: &str = "demo.koel.dev";
/// The account every crawler shares.
const CRAWLER_EMAIL: &str = "demo@koel.dev";

/// User-agent fragments of the most common crawlers and HTTP clients `CrawlerDetect` lists.
const CRAWLER_FRAGMENTS: &[&str] = &[
    "bot",
    "crawl",
    "spider",
    "slurp",
    "archiver",
    "facebookexternalhit",
    "headlesschrome",
    "lighthouse",
    "curl",
    "wget",
    "python-requests",
    "python-urllib",
    "go-http-client",
    "okhttp",
    "httpclient",
    "libwww",
    "scrapy",
    "phantomjs",
    "feedfetcher",
    "preview",
];

/// `Demo\NewSessionController`. Its `#[RequiresDemo]` never applies: `HandleDemoMode` reads
/// attributes from a `Class@method` action, and an invokable controller's action has no `@`,
/// so PHP serves the route whether `KOEL_DEMO` is on or not. Finds or creates the demo account
/// of the client's IP (or the shared crawler account), then redirects to `/` with
/// `demo_account` flashed into the PHP session that `/` reads.
pub async fn create(request: Request) -> laravel::Result<Response> {
    let email = demo_email(&request)?;
    if user::find_id_by_email(&email).await?.is_none() {
        let signed_in_user_id = guards::user_id(&request).await?;
        let organization = organization::current(signed_in_user_id).await?;
        let user_id = user::create(
            &user::NewUser {
                name: "Koel",
                email: &email,
                plain_text_password: DEMO_PASSWORD,
                organization_id: &organization.id,
            },
            &user::AuditContext {
                user_id: signed_in_user_id,
                url: request.full_url(),
                ip_address: request.ip().to_string(),
                user_agent: request.header("user-agent").map(str::to_owned),
            },
        )
        .await?;
        organization::claim_ownership(&organization, user_id).await?;
        user::sync_role(user_id, "user").await?;
    }

    let account = DemoAccount { email };
    let Some(config) = legacy_session::config() else {
        return Ok(Redirect::to("/")
            .with("demo_account", account.fields())
            .into_response());
    };

    let mut session = LegacySession::start(config, &request).await;
    session.flash("demo_account", account.into_php());
    legacy_form::respond(config, session, Redirect::to("/").into_response(), []).await
}

/// The `demo_account` flash: `['email' => ..., 'password' => User::DEMO_PASSWORD]`.
struct DemoAccount {
    email: String,
}

impl DemoAccount {
    /// Keyed by field name; `email` sorts before `password`, as PHP orders them.
    fn fields(&self) -> BTreeMap<&'static str, &str> {
        BTreeMap::from([("email", self.email.as_str()), ("password", DEMO_PASSWORD)])
    }

    fn into_php(self) -> Value {
        Value::Array(vec![
            (Key::from("email"), Value::from(self.email)),
            (Key::from("password"), Value::from(DEMO_PASSWORD)),
        ])
    }
}

/// `Str::take(sha1(config('app.key') . $request->ip()), 8) . '@demo.koel.dev'`, or the crawler
/// account.
fn demo_email(request: &Request) -> laravel::Result<String> {
    if is_crawler(request.header("user-agent").unwrap_or_default()) {
        return Ok(CRAWLER_EMAIL.to_owned());
    }

    let Some(app_key) = laravel::config().app.key.clone() else {
        return Err(laravel::Error::msg(
            "No application encryption key has been specified.",
        ));
    };
    let digest = legacy_rate_limiter::sha1_hex(&format!("{app_key}{}", request.ip()));

    Ok(format!("{}@{DEMO_USER_DOMAIN}", &digest[..8]))
}

/// `CrawlerDetect::isCrawler()` on the user agent, reduced to its most common fragments: an empty
/// user agent is not a crawler.
fn is_crawler(user_agent: &str) -> bool {
    let user_agent = user_agent.to_ascii_lowercase();
    CRAWLER_FRAGMENTS
        .iter()
        .any(|fragment| user_agent.contains(fragment))
}
