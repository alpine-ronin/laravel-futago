//! The PHP app's tables in the Laravel Rust tests. The Rust app has no migrations: `futago env
//! testing` writes the PHP database's schema to `tests/php/schema.sql`, and the tests build their
//! tables from it rather than from their own `CREATE TABLE`, so a column the PHP table lacks fails
//! the test as it fails in production.
//!
//! ```ignore
//! #[laravel::db::seeder]
//! pub async fn legacy_schema() -> laravel::Result<()> {
//!     futago_laravel::legacy_schema::create(include_str!("../tests/php/schema.sql")).await
//! }
//!
//! fn create() -> Application {
//!     app::configure()
//!         .for_testing(env!("CARGO_MANIFEST_DIR"))
//!         .refresh_database()
//!         .seed_once(app::testing::legacy_schema)
//!         .create()
//! }
//! ```

use laravel::db;
use laravel::db::sqlx::AssertSqlSafe;

/// Runs the schema dump's statements on the default connection. A dump with only comments, as
/// a new app's before `futago env testing`, creates nothing.
///
/// # Errors
///
/// When there is no default connection or PostgreSQL refuses a statement.
pub async fn create(dump: &str) -> laravel::Result<()> {
    let empty = dump
        .lines()
        .all(|line| line.trim().is_empty() || line.starts_with("--"));
    if empty {
        return Ok(());
    }
    db::default_connection()?
        .query(AssertSqlSafe(dump.to_owned()))
        .unprepared()
        .await?;
    Ok(())
}
