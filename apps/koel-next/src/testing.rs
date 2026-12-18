//! Test support: the PHP app's tables, from the schema `futago env testing` dumps.

/// Creates the PHP database's tables in each test database, once (`seed_once`).
#[laravel::db::seeder]
pub async fn legacy_schema() -> laravel::Result<()> {
    futago_laravel::legacy_schema::create(include_str!("../tests/php/schema.sql")).await
}

/// The Sanctum token the seed patch gives `user_id`: id `user_id`, plain text `futago-<user_id>`,
/// so `Authorization: Bearer <user_id>|futago-<user_id>` signs in as that user, as replay does.
pub async fn seed_sanctum_token(user_id: i64) -> laravel::Result<()> {
    use sha2::{Digest, Sha256};

    let token = hex::encode(Sha256::digest(format!("futago-{user_id}").as_bytes()));
    laravel::db::table("personal_access_tokens")
        .insert(laravel::db::values! {
            id: user_id,
            tokenable_type: "App\\Models\\User",
            tokenable_id: user_id,
            name: "futago",
            token: token,
        })
        .await?;

    Ok(())
}
