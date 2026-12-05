use axum::http::Method;
use thiserror::Error;

/// A parsed HTTP method list and path pattern such as `GET|HEAD /contacts/{contact}/edit`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutePattern {
    original: String,
    methods: Vec<String>,
    path: String,
    segments: Vec<PathSegment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PathSegment {
    Literal(String),
    Parameter { optional: bool },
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
    /// Parses a route pattern, accepting a `|`-separated method list as Laravel reports it.
    pub fn parse(pattern: &str) -> Result<Self, RoutePatternError> {
        let mut parts = pattern.split_whitespace();
        let method_list = parts.next().ok_or(RoutePatternError::InvalidFormat)?;
        let path = parts.next().ok_or(RoutePatternError::InvalidFormat)?;
        if parts.next().is_some() {
            return Err(RoutePatternError::InvalidFormat);
        }

        let mut methods = Vec::new();
        for method in method_list.split('|') {
            let method = Method::from_bytes(method.as_bytes())
                .map_err(|_| RoutePatternError::InvalidMethod(method.to_owned()))?
                .as_str()
                .to_owned();
            if !methods.contains(&method) {
                methods.push(method);
            }
        }
        if methods.is_empty() {
            return Err(RoutePatternError::InvalidFormat);
        }

        if !path.starts_with('/') || path.contains('#') {
            return Err(RoutePatternError::InvalidPath);
        }

        let segments = path
            .split('/')
            .skip(1)
            .map(parse_segment)
            .collect::<Result<_, _>>()?;

        Ok(Self {
            original: pattern.to_owned(),
            methods,
            path: path.to_owned(),
            segments,
        })
    }

    /// Returns the original `METHOD /path` representation.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.original
    }

    /// Returns the path part of the pattern.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Returns the accepted HTTP methods.
    #[must_use]
    pub fn methods(&self) -> &[String] {
        &self.methods
    }

    /// Whether another pattern targets the same path and at least one of the same methods.
    #[must_use]
    pub fn overlaps(&self, other: &Self) -> bool {
        self.path == other.path
            && self
                .methods
                .iter()
                .any(|method| other.methods.contains(method))
    }

    /// Returns whether the method and path match this pattern.
    #[must_use]
    pub fn matches(&self, method: &str, path: &str) -> bool {
        if !self.methods.iter().any(|accepted| accepted == method) || !path.starts_with('/') {
            return false;
        }

        let path_segments: Vec<&str> = path.split('/').skip(1).collect();
        segments_match(&self.segments, &path_segments)
    }
}

fn parse_segment(segment: &str) -> Result<PathSegment, RoutePatternError> {
    if segment.starts_with('{') || segment.ends_with('}') {
        let inner = segment
            .strip_prefix('{')
            .and_then(|segment| segment.strip_suffix('}'))
            .filter(|name| !name.contains(['{', '}']));
        let Some(inner) = inner else {
            return Err(RoutePatternError::InvalidParameter(segment.to_owned()));
        };
        let (name, optional) = inner
            .strip_suffix('?')
            .map_or((inner, false), |name| (name, true));
        if name.is_empty() || name.contains('?') {
            return Err(RoutePatternError::InvalidParameter(segment.to_owned()));
        }
        Ok(PathSegment::Parameter { optional })
    } else if segment.contains(['{', '}']) {
        Err(RoutePatternError::InvalidParameter(segment.to_owned()))
    } else if segment.contains('?') {
        Err(RoutePatternError::InvalidPath)
    } else {
        Ok(PathSegment::Literal(segment.to_owned()))
    }
}

fn segments_match(pattern: &[PathSegment], path: &[&str]) -> bool {
    let Some((segment, rest)) = pattern.split_first() else {
        return path.is_empty();
    };

    match segment {
        PathSegment::Literal(literal) => {
            path.first().is_some_and(|value| value == literal) && segments_match(rest, &path[1..])
        }
        PathSegment::Parameter { optional: true } => {
            segments_match(rest, path)
                || (path.first().is_some_and(|value| !value.is_empty())
                    && segments_match(rest, &path[1..]))
        }
        PathSegment::Parameter { optional: false } => {
            path.first().is_some_and(|value| !value.is_empty()) && segments_match(rest, &path[1..])
        }
    }
}
