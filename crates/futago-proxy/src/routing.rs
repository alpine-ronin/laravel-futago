use axum::http::Method;
use thiserror::Error;

/// A parsed HTTP method and path pattern such as `GET /contacts/{contact}/edit`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutePattern {
    original: String,
    method: String,
    segments: Vec<PathSegment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PathSegment {
    Literal(String),
    Parameter,
}

/// An invalid route pattern.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum RoutePatternError {
    /// The pattern must contain exactly a method and an absolute path.
    #[error("expected `METHOD /path` route pattern")]
    InvalidFormat,
    /// The HTTP method is not valid.
    #[error("invalid HTTP method `{0}`")]
    InvalidMethod(String),
    /// The path must be absolute and cannot contain a query or fragment.
    #[error("route path must be absolute and cannot contain a query or fragment")]
    InvalidPath,
    /// A parameter must occupy a whole path segment and have a non-empty name.
    #[error("invalid path parameter segment `{0}`")]
    InvalidParameter(String),
}

impl RoutePattern {
    /// Parses a route pattern.
    pub fn parse(pattern: &str) -> Result<Self, RoutePatternError> {
        let mut parts = pattern.split_whitespace();
        let method = parts.next().ok_or(RoutePatternError::InvalidFormat)?;
        let path = parts.next().ok_or(RoutePatternError::InvalidFormat)?;
        if parts.next().is_some() {
            return Err(RoutePatternError::InvalidFormat);
        }

        let method = Method::from_bytes(method.as_bytes())
            .map_err(|_| RoutePatternError::InvalidMethod(method.to_owned()))?
            .as_str()
            .to_owned();
        if !path.starts_with('/') || path.contains(['?', '#']) {
            return Err(RoutePatternError::InvalidPath);
        }

        let segments = path
            .split('/')
            .skip(1)
            .map(|segment| {
                if segment.starts_with('{') || segment.ends_with('}') {
                    let name = segment
                        .strip_prefix('{')
                        .and_then(|segment| segment.strip_suffix('}'))
                        .filter(|name| !name.is_empty() && !name.contains(['{', '}']));
                    if name.is_none() {
                        return Err(RoutePatternError::InvalidParameter(segment.to_owned()));
                    }
                    Ok(PathSegment::Parameter)
                } else if segment.contains(['{', '}']) {
                    Err(RoutePatternError::InvalidParameter(segment.to_owned()))
                } else {
                    Ok(PathSegment::Literal(segment.to_owned()))
                }
            })
            .collect::<Result<_, _>>()?;

        Ok(Self {
            original: pattern.to_owned(),
            method,
            segments,
        })
    }

    /// Returns the original `METHOD /path` representation.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.original
    }

    /// Returns whether the method and path match this pattern.
    #[must_use]
    pub fn matches(&self, method: &str, path: &str) -> bool {
        if self.method != method || !path.starts_with('/') {
            return false;
        }

        let path_segments: Vec<&str> = path.split('/').skip(1).collect();
        self.segments.len() == path_segments.len()
            && self
                .segments
                .iter()
                .zip(path_segments)
                .all(|(pattern, value)| match pattern {
                    PathSegment::Literal(literal) => literal == value,
                    PathSegment::Parameter => !value.is_empty(),
                })
    }
}
