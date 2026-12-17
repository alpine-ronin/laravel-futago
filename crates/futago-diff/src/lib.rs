//! Response comparison primitives for Futago.

mod config;
mod diff;
mod html;
mod inertia;
mod json;
mod model;
mod pointer;

pub use config::{DiffConfig, DiffError, Differ};
pub use model::{BodyKind, CapturedResponse, DiffOutcome, Difference};

/// An HTML page as replay compares it: CSRF tags dropped, whitespace between tags removed and
/// other runs of whitespace collapsed to one space.
#[must_use]
pub fn normalize_html(body: &[u8]) -> String {
    html::normalize_html(body)
}
