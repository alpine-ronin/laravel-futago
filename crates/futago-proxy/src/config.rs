use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
};

use futago_diff::{DiffConfig, DiffError, Differ};
use reqwest::Url;
use serde::Deserialize;
use thiserror::Error;

use crate::{
    identity::IdentityConfig,
    routing::{RoutePattern, RoutePatternError},
};

/// Validated proxy configuration.
#[derive(Debug, Clone)]
pub struct ProxyConfig {
    /// PHP and Laravel Rust upstream base URLs.
    pub upstreams: Upstreams,
    /// Shadow comparison settings.
    pub shadow: ShadowConfig,
    /// Configured routes and modes.
    pub routes: Vec<RouteConfig>,
    /// Response normalization and comparison settings.
    pub diff: DiffConfig,
    /// Laravel session resolution for the signed identity header; read once at startup.
    pub identity: Option<IdentityConfig>,
}

/// Upstream service base URLs.
#[derive(Debug, Clone, Deserialize)]
pub struct Upstreams {
    /// PHP application URL.
    pub legacy: String,
    /// Laravel Rust application URL.
    pub next: String,
}

/// Shadow worker configuration.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(default)]
pub struct ShadowConfig {
    /// Maximum shadow comparisons in flight before new mirrors are dropped; read at startup only.
    pub channel_capacity: usize,
    /// Largest request or legacy response body buffered for a comparison; bigger ones pass through.
    pub max_body_bytes: usize,
    /// Maximum duration allowed for a Rust upstream request.
    pub next_timeout_ms: u64,
    /// Consecutive matches required for a route to become ready.
    pub ready_threshold: u64,
    /// Distinct authenticated users required in the current matching streak.
    pub ready_min_users: u64,
    /// Distinct query parameter shapes required in the current matching streak.
    pub ready_min_query_shapes: u64,
    /// Minimum span, in seconds, covered by the current matching streak.
    pub ready_min_window_seconds: u64,
    /// Number of recent Rust requests used to evaluate automatic rollback.
    pub rollback_window_requests: u64,
    /// Minimum number of samples before automatic rollback can trigger.
    pub rollback_min_requests: u64,
    /// Rust failure percentage that triggers automatic rollback.
    pub rollback_error_rate_percent: u8,
}

impl Default for ShadowConfig {
    fn default() -> Self {
        Self {
            channel_capacity: 1_000,
            max_body_bytes: 1_048_576,
            next_timeout_ms: 2_000,
            ready_threshold: 200,
            ready_min_users: 2,
            ready_min_query_shapes: 2,
            ready_min_window_seconds: 60,
            rollback_window_requests: 20,
            rollback_min_requests: 5,
            rollback_error_rate_percent: 50,
        }
    }
}

/// A route-specific routing mode.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RouteMode {
    /// Send requests only to PHP.
    Legacy,
    /// Send the client response from PHP and compare Rust asynchronously.
    Shadow,
    /// Send the client response from Laravel Rust.
    Rust,
}

/// A validated route and its configured mode.
#[derive(Debug, Clone)]
pub struct RouteConfig {
    /// Original configured route pattern.
    pub pattern: String,
    /// Requested mode for the route.
    pub mode: RouteMode,
    /// The route stays on PHP by design and is not a port target.
    pub keep_legacy: bool,
    matcher: RoutePattern,
}

impl RouteConfig {
    /// Whether this route matches a request method and path.
    #[must_use]
    pub fn matches(&self, method: &str, path: &str) -> bool {
        self.matcher.matches(method, path)
    }
}

/// Configuration parsing and validation errors.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// The TOML document is malformed or has invalid field types.
    #[error("invalid Futago TOML configuration: {0}")]
    Toml(#[from] toml::de::Error),
    /// The configuration file could not be read.
    #[error("could not read Futago configuration at {path}: {source}")]
    Read {
        /// Configuration path that failed to read.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// An upstream must be an HTTP or HTTPS base URL.
    #[error("invalid {name} upstream URL `{url}`; expected an HTTP(S) base URL")]
    InvalidUpstream { name: &'static str, url: String },
    /// Shadow queue capacity must be positive.
    #[error("shadow.channel_capacity must be greater than zero")]
    EmptyShadowQueue,
    /// Shadow body cap must be positive.
    #[error("shadow.max_body_bytes must be greater than zero")]
    EmptyMaxBody,
    /// Rust upstream timeout must be positive.
    #[error("shadow.next_timeout_ms must be greater than zero")]
    EmptyNextTimeout,
    /// Ready threshold must be positive.
    #[error("shadow.ready_threshold must be greater than zero")]
    EmptyReadyThreshold,
    /// Readiness coverage thresholds must be positive.
    #[error("shadow.ready_min_users and shadow.ready_min_query_shapes must be greater than zero")]
    EmptyReadinessCoverage,
    /// The minimum readiness time window must be positive.
    #[error("shadow.ready_min_window_seconds must be greater than zero")]
    EmptyReadinessWindow,
    /// Automatic rollback sample thresholds must be positive and ordered.
    #[error("shadow.rollback_min_requests must be in 1..=shadow.rollback_window_requests")]
    InvalidRollbackSamples,
    /// Automatic rollback failure rate must be a percentage from 1 to 100.
    #[error("shadow.rollback_error_rate_percent must be between 1 and 100")]
    InvalidRollbackRate,
    /// Response diff configuration is invalid.
    #[error("invalid diff configuration: {0}")]
    Diff(#[from] DiffError),
    /// A route pattern could not be parsed.
    #[error("invalid route pattern `{pattern}`: {source}")]
    InvalidRoutePattern {
        /// Pattern from the configuration.
        pattern: String,
        /// Pattern validation error.
        #[source]
        source: RoutePatternError,
    },
    /// Route patterns must be unique within the configuration.
    #[error("duplicate route pattern `{0}`")]
    DuplicateRoute(String),
    /// A route kept on PHP by design cannot be routed to Laravel Rust.
    #[error("route `{0}` has keep_legacy = true and must stay in legacy mode")]
    KeepLegacyMode(String),
}

#[derive(Deserialize)]
struct RawConfig {
    upstreams: Upstreams,
    #[serde(default)]
    shadow: ShadowConfig,
    #[serde(default)]
    routes: Vec<RawRouteConfig>,
    #[serde(default)]
    diff: DiffConfig,
    identity: Option<IdentityConfig>,
}

#[derive(Deserialize)]
struct RawRouteConfig {
    pattern: String,
    mode: RouteMode,
    #[serde(default)]
    keep_legacy: bool,
}

impl ProxyConfig {
    /// Parses and validates a TOML configuration document.
    pub fn from_toml(input: &str) -> Result<Self, ConfigError> {
        let raw: RawConfig = toml::from_str(input)?;
        validate_upstream("upstreams.legacy", &raw.upstreams.legacy)?;
        validate_upstream("upstreams.next", &raw.upstreams.next)?;
        if raw.shadow.channel_capacity == 0 {
            return Err(ConfigError::EmptyShadowQueue);
        }
        if raw.shadow.max_body_bytes == 0 {
            return Err(ConfigError::EmptyMaxBody);
        }
        if raw.shadow.next_timeout_ms == 0 {
            return Err(ConfigError::EmptyNextTimeout);
        }
        if raw.shadow.ready_threshold == 0 {
            return Err(ConfigError::EmptyReadyThreshold);
        }
        if raw.shadow.ready_min_users == 0 || raw.shadow.ready_min_query_shapes == 0 {
            return Err(ConfigError::EmptyReadinessCoverage);
        }
        if raw.shadow.ready_min_window_seconds == 0 {
            return Err(ConfigError::EmptyReadinessWindow);
        }
        if raw.shadow.rollback_window_requests == 0
            || raw.shadow.rollback_min_requests == 0
            || raw.shadow.rollback_min_requests > raw.shadow.rollback_window_requests
        {
            return Err(ConfigError::InvalidRollbackSamples);
        }
        if !(1..=100).contains(&raw.shadow.rollback_error_rate_percent) {
            return Err(ConfigError::InvalidRollbackRate);
        }
        Differ::new(raw.diff.clone())?;

        let mut patterns = HashSet::new();
        let routes = raw
            .routes
            .into_iter()
            .map(|route| {
                if !patterns.insert(route.pattern.clone()) {
                    return Err(ConfigError::DuplicateRoute(route.pattern));
                }
                if route.keep_legacy && route.mode != RouteMode::Legacy {
                    return Err(ConfigError::KeepLegacyMode(route.pattern));
                }
                let matcher = RoutePattern::parse(&route.pattern).map_err(|source| {
                    ConfigError::InvalidRoutePattern {
                        pattern: route.pattern.clone(),
                        source,
                    }
                })?;
                Ok(RouteConfig {
                    pattern: route.pattern,
                    mode: route.mode,
                    keep_legacy: route.keep_legacy,
                    matcher,
                })
            })
            .collect::<Result<_, _>>()?;

        Ok(Self {
            upstreams: raw.upstreams,
            shadow: raw.shadow,
            routes,
            diff: raw.diff,
            identity: raw.identity,
        })
    }

    /// Reads and validates a TOML configuration file.
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, ConfigError> {
        let path = path.as_ref();
        let input = fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_toml(&input)
    }

    /// Returns the first configured route matching a request.
    #[must_use]
    pub fn route_for(&self, method: &str, path: &str) -> Option<&RouteConfig> {
        self.routes.iter().find(|route| route.matches(method, path))
    }

    /// Returns the effective mode, defaulting undeclared routes to PHP. A write is never shadowed,
    /// which would run it twice: it goes to Rust only when its route is declared `rust`.
    #[must_use]
    pub fn mode_for(&self, method: &str, path: &str) -> RouteMode {
        let mode = self
            .route_for(method, path)
            .map_or(RouteMode::Legacy, |route| route.mode);
        if is_write(method) && mode == RouteMode::Shadow {
            return RouteMode::Legacy;
        }
        mode
    }
}

/// Whether a method may change state, so that it must reach a single upstream.
#[must_use]
pub fn is_write(method: &str) -> bool {
    !matches!(method, "GET" | "HEAD" | "OPTIONS")
}

fn validate_upstream(name: &'static str, value: &str) -> Result<(), ConfigError> {
    let valid = Url::parse(value).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.query().is_none()
            && url.fragment().is_none()
    });
    if valid {
        Ok(())
    } else {
        Err(ConfigError::InvalidUpstream {
            name,
            url: value.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{ConfigError, ProxyConfig, RouteMode};

    const CONFIG: &str = r#"
[upstreams]
legacy = "http://127.0.0.1:8000"
next = "http://127.0.0.1:8080"

[[routes]]
pattern = "GET /contacts/{contact}"
mode = "rust"
"#;

    #[test]
    fn route_modes_match_paths_and_writes_are_never_shadowed() {
        let config = ProxyConfig::from_toml(&format!(
            "{CONFIG}\n[[routes]]\npattern = \"POST /login\"\nmode = \"rust\"\n\n[[routes]]\npattern = \"DELETE /logout\"\nmode = \"shadow\"\n"
        ))
        .unwrap();

        assert_eq!(config.mode_for("GET", "/contacts/42"), RouteMode::Rust);
        assert_eq!(config.mode_for("GET", "/contacts"), RouteMode::Legacy);
        assert_eq!(config.mode_for("POST", "/contacts/42"), RouteMode::Legacy);
        assert_eq!(config.mode_for("POST", "/login"), RouteMode::Rust);
        assert_eq!(config.mode_for("DELETE", "/logout"), RouteMode::Legacy);
        assert_eq!(config.shadow.channel_capacity, 1_000);
        assert_eq!(config.diff.float_tolerance, 0.0001);
    }

    #[test]
    fn keep_legacy_routes_must_stay_in_legacy_mode() {
        let kept = format!(
            "{CONFIG}\n[[routes]]\npattern = \"POST /login\"\nmode = \"legacy\"\nkeep_legacy = true\n"
        );
        let config = ProxyConfig::from_toml(&kept).unwrap();
        assert!(config.route_for("POST", "/login").unwrap().keep_legacy);
        assert!(!config.route_for("GET", "/contacts/42").unwrap().keep_legacy);

        let shadowed = kept.replace(
            "mode = \"legacy\"\nkeep_legacy",
            "mode = \"shadow\"\nkeep_legacy",
        );
        assert!(matches!(
            ProxyConfig::from_toml(&shadowed),
            Err(ConfigError::KeepLegacyMode(pattern)) if pattern == "POST /login"
        ));
    }

    #[test]
    fn duplicate_patterns_are_rejected() {
        let duplicate = format!(
            "{CONFIG}\n[[routes]]\npattern = \"GET /contacts/{{contact}}\"\nmode = \"legacy\"\n"
        );

        assert!(matches!(
            ProxyConfig::from_toml(&duplicate),
            Err(ConfigError::DuplicateRoute(_))
        ));
    }

    #[test]
    fn invalid_readiness_and_rollback_thresholds_are_rejected() {
        for (settings, expected) in [
            (
                "ready_min_users = 0",
                "shadow.ready_min_users and shadow.ready_min_query_shapes must be greater than zero",
            ),
            (
                "ready_min_window_seconds = 0",
                "shadow.ready_min_window_seconds must be greater than zero",
            ),
            (
                "rollback_window_requests = 2\nrollback_min_requests = 3",
                "shadow.rollback_min_requests must be in 1..=shadow.rollback_window_requests",
            ),
            (
                "rollback_error_rate_percent = 101",
                "shadow.rollback_error_rate_percent must be between 1 and 100",
            ),
        ] {
            let config = format!("{CONFIG}\n[shadow]\n{settings}\n");
            assert_eq!(
                ProxyConfig::from_toml(&config).unwrap_err().to_string(),
                expected
            );
        }
    }
}
