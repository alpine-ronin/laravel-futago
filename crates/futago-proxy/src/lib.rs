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
pub use store::{
    ComparisonStore, LatencyPercentiles, RequestCoverage, RouteStats, StoreError, StoredComparison,
};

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
    fn route_pattern_accepts_laravel_method_lists_and_optional_parameters() {
        let pattern = RoutePattern::parse("GET|HEAD /users/{user?}").expect("valid pattern");

        assert!(pattern.matches("GET", "/users"));
        assert!(pattern.matches("HEAD", "/users"));
        assert!(pattern.matches("GET", "/users/42"));
        assert!(!pattern.matches("POST", "/users/42"));
        assert!(!pattern.matches("GET", "/users/42/edit"));
        assert_eq!(pattern.methods(), ["GET", "HEAD"]);
        assert_eq!(pattern.path(), "/users/{user?}");
    }

    #[test]
    fn route_patterns_overlap_on_the_same_path_and_method() {
        let list = RoutePattern::parse("GET|HEAD /users").expect("valid list pattern");
        let get = RoutePattern::parse("GET /users").expect("valid get pattern");
        let other = RoutePattern::parse("GET /users/create").expect("valid other pattern");
        let write = RoutePattern::parse("POST /users").expect("valid write pattern");

        assert!(list.overlaps(&get));
        assert!(get.overlaps(&list));
        assert!(!list.overlaps(&other));
        assert!(!get.overlaps(&write));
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
        assert!(matches!(
            RoutePattern::parse("GET /contacts/{?}"),
            Err(RoutePatternError::InvalidParameter(_))
        ));
        assert!(matches!(
            RoutePattern::parse("GET| /contacts"),
            Err(RoutePatternError::InvalidMethod(_))
        ));
    }
}
