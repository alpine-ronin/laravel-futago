//! Test support: the PHP app's tables, from the schema `futago env testing` dumps.

/// Creates the PHP database's tables in each test database, once (`seed_once`).
#[laravel::db::seeder]
pub async fn legacy_schema() -> laravel::Result<()> {
    futago_laravel::legacy_schema::create(include_str!("../tests/php/schema.sql")).await
}
