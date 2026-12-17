//! The tables come from the PHP database's schema (`tests/php/schema.sql`), not from the test:
//! a write to a column the PHP table lacks fails here as it fails in production.

use laravel::db;
use laravel::testing::prelude::*;

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

#[laravel::test(app = create)]
async fn the_php_tables_are_there_without_a_create_table(_app: Application) {
    db::query!(
        "INSERT INTO users (name, email, password) VALUES ('Signed In', 'schema@example.com', 'x')"
    )
    .insert()
    .await
    .unwrap();
    db::query!("INSERT INTO chirps (creator_id, message) SELECT id, 'Hello' FROM users WHERE email = 'schema@example.com'")
        .insert()
        .await
        .unwrap();
}

/// Session 11's gap: a helper set `users.updated_at`, which Chirper's table does not have, and a
/// test that built its own `users` table with it passed.
#[laravel::test(app = create)]
async fn a_write_to_a_column_the_php_table_lacks_fails(_app: Application) {
    let error = db::query!("UPDATE users SET updated_at = NOW()")
        .update()
        .await
        .expect_err("Chirper's users table has no updated_at");
    assert!(error.to_string().contains("updated_at"), "{error}");
}
