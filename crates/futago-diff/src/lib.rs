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
