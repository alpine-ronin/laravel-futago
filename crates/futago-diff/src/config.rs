use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::pointer::PointerPattern;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiffConfig {
    pub ignore_headers_except: Vec<String>,
    pub ignore_json_pointers: Vec<String>,
    pub float_tolerance: f64,
    pub array_order_sensitive: bool,
}

impl Default for DiffConfig {
    fn default() -> Self {
        Self {
            ignore_headers_except: vec![
                "content-type".to_owned(),
                "x-inertia".to_owned(),
                "x-inertia-location".to_owned(),
                "location".to_owned(),
            ],
            ignore_json_pointers: vec![
                "/version".to_owned(),
                "/props/**/updated_at".to_owned(),
                "/props/**/created_at".to_owned(),
            ],
            float_tolerance: 0.0001,
            array_order_sensitive: true,
        }
    }
}

#[derive(Debug, Error, PartialEq)]
pub enum DiffError {
    #[error("invalid JSON pointer pattern `{pattern}`: {reason}")]
    InvalidPointer { pattern: String, reason: String },
    #[error("float tolerance must be finite and non-negative")]
    InvalidFloatTolerance,
}

#[derive(Clone, Debug)]
pub struct Differ {
    pub(crate) config: DiffConfig,
    pub(crate) ignored_pointers: Vec<PointerPattern>,
    pub(crate) allowed_headers: Vec<String>,
}

impl Differ {
    pub fn new(config: DiffConfig) -> Result<Self, DiffError> {
        if !config.float_tolerance.is_finite() || config.float_tolerance < 0.0 {
            return Err(DiffError::InvalidFloatTolerance);
        }

        let ignored_pointers = config
            .ignore_json_pointers
            .iter()
            .map(|pattern| {
                PointerPattern::parse(pattern).map_err(|reason| DiffError::InvalidPointer {
                    pattern: pattern.clone(),
                    reason,
                })
            })
            .collect::<Result<_, _>>()?;

        Ok(Self {
            allowed_headers: config
                .ignore_headers_except
                .iter()
                .map(|header| header.to_ascii_lowercase())
                .collect(),
            config,
            ignored_pointers,
        })
    }
}

impl Default for Differ {
    fn default() -> Self {
        Self::new(DiffConfig::default()).expect("the default diff configuration is valid")
    }
}
