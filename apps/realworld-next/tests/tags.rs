use app::models::Tag;
use laravel::testing::prelude::*;

// No migrations: DATABASE_URL already holds the PHP app's schema and seed, so these tests only read.
fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .create()
}

#[laravel::test(app = create)]
async fn tags_lists_every_tag_name_under_tags(app: Application) {
    let names: Vec<String> = Tag::all()
        .await
        .unwrap()
        .into_iter()
        .map(|tag| tag.name)
        .collect();
    assert!(!names.is_empty(), "the seeded database should hold tags");

    app.get("/api/tags")
        .await
        .assert_ok()
        .assert_exact_json(json!({ "tags": names }));
}

#[laravel::test(app = create)]
async fn tags_is_public_and_ignores_an_invalid_token(app: Application) {
    app.get("/api/tags")
        .header("Authorization", "Token not-a-valid-jwt")
        .await
        .assert_ok();
}
