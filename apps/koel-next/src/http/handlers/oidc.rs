use laravel::config::Section;
use laravel::prelude::*;

use super::auth::socialite_redirect;

/// `config('services.oidc')`: koel's OpenID Connect provider settings, unset by default.
#[derive(Clone, Section)]
pub struct OidcSso {
    #[env("SSO_OIDC_ISSUER")]
    pub issuer: Option<String>,
    #[env("SSO_OIDC_CLIENT_ID")]
    pub client_id: Option<String>,
    #[env("SSO_OIDC_CLIENT_SECRET")]
    pub client_secret: Option<String>,
}

/// `Socialite::driver('oidc')->redirect()`: koel's provider takes non-nullable strings, so an unset
/// issuer, client id or secret is a `TypeError` (500). Otherwise it reads the issuer's discovery
/// document and redirects to its `authorization_endpoint`.
pub async fn create(
    session: Session,
    oidc: Section<OidcSso>,
    request: Request,
) -> laravel::Result<Redirect> {
    let (Some(issuer), Some(client_id), Some(_)) =
        (&oidc.issuer, &oidc.client_id, &oidc.client_secret)
    else {
        return Err(laravel::Error::msg("services.oidc is not configured"));
    };

    let separator = if issuer.ends_with('/') { "" } else { "/" };
    let discovery: serde_json::Value = laravel::http::client::get(format!(
        "{issuer}{separator}.well-known/openid-configuration"
    ))
    .timeout(10.seconds())
    .ensure_successful()
    .await?
    .json()?;
    let authorization_endpoint = discovery["authorization_endpoint"]
        .as_str()
        .unwrap_or_default();

    let redirect_uri = format!("{}/auth/oidc/callback", request.origin());

    Ok(socialite_redirect(
        &session,
        authorization_endpoint,
        client_id,
        &redirect_uri,
        "openid email profile",
    ))
}
