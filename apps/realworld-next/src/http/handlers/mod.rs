pub mod article;
pub mod auth;
pub mod comments;
pub mod favorites;
pub mod profile;
pub mod tags;
pub mod user;

/// `Handler::register()`'s message for a `ModelNotFoundException`: `models.resource.404`.
pub const RESOURCE_NOT_FOUND: &str = "Resource not found.";
