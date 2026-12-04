use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BodyKind {
    Inertia,
    Json,
    Html,
    Text,
    Empty,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CapturedResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub latency: Duration,
}

impl CapturedResponse {
    #[must_use]
    pub fn new(
        status: u16,
        headers: Vec<(String, String)>,
        body: impl Into<Vec<u8>>,
        latency: Duration,
    ) -> Self {
        Self {
            status,
            headers,
            body: body.into(),
            latency,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Difference {
    pub path: String,
    pub legacy: Option<Value>,
    pub next: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DiffOutcome {
    pub matched: bool,
    pub differences: Vec<Difference>,
    pub body_kind: BodyKind,
}

impl DiffOutcome {
    #[must_use]
    pub fn degraded(&self) -> bool {
        self.body_kind == BodyKind::Html
    }
}
