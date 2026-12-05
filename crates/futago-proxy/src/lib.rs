//! HTTP proxying and shadow comparison for Futago.

mod config;
mod identity;
mod proxy;
mod routing;
mod store;

pub use config::{ConfigError, ProxyConfig, RouteConfig, RouteMode, ShadowConfig, Upstreams};
pub use identity::{
    IDENTITY_HEADER, IdentityConfig, IdentityError, IdentityResolver, IdentitySigner,
    LaravelSession,
};
pub use proxy::{ProxyError, ProxyService};
pub use routing::{RoutePattern, RoutePatternError};
pub use store::{ComparisonStore, LatencyPercentiles, RouteStats, StoreError, StoredComparison};

#[cfg(test)]
mod tests {
    use super::{RoutePattern, RoutePatternError};

    #[test]
    fn route_pattern_matches_a_single_dynamic_path_segment() {
        let pattern = RoutePattern::parse("GET /contacts/{contact}/edit").expect("valid pattern");

        assert!(pattern.matches("GET", "/contacts/42/edit"));
        assert!(!pattern.matches("POST", "/contacts/42/edit"));
        assert!(!pattern.matches("GET", "/contacts/42/extra/edit"));
        assert!(!pattern.matches("GET", "/contacts//edit"));
    }

    #[test]
    fn route_pattern_rejects_embedded_or_empty_parameters() {
        assert!(matches!(
            RoutePattern::parse("GET /contacts/pre-{id}"),
            Err(RoutePatternError::InvalidParameter(_))
        ));
        assert!(matches!(
            RoutePattern::parse("GET /contacts/{}"),
            Err(RoutePatternError::InvalidParameter(_))
        ));
    }
}
