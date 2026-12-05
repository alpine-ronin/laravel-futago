use laravel::config::Section;

#[derive(Debug, Clone, Section)]
pub struct Sentry {
    #[env("SENTRY_DSN")]
    pub dsn: Option<String>,
}

/// Secret shared with the Futago proxy to verify the signed `X-Futago-Identity` header.
#[derive(Debug, Clone, Section)]
pub struct FutagoIdentity {
    #[env("FUTAGO_IDENTITY_SECRET")]
    pub secret: Option<String>,
    /// Oldest accepted signature, in seconds.
    #[env("FUTAGO_IDENTITY_MAX_AGE", default = 60)]
    pub max_age: u64,
}
