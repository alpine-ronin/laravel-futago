use laravel::db::{self, values};
use laravel::testing::prelude::*;

const APP_KEY: &str = "base64:NObpYeJPZGYzFbO6ACVLDgnCiyMjW6xEnE2PpoezaOg=";

const ORGANIZATION_ID: &str = "01jf0000000000000000000000";

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("APP_KEY", APP_KEY)])
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

/// The admin the PHP probe signs in as, in Koel's default organization, and the `user` role.
async fn seed_admin() {
    db::table("organizations")
        .insert(values! { id: ORGANIZATION_ID, name: "Koel", slug: "koel" })
        .await
        .unwrap();
    db::table("users")
        .insert(values! {
            id: 1,
            name: "Flavio Raynor",
            email: "admin@koel.test",
            password: "$2y$12$2s1oJ0j7mEJbYcUtl3ZQnuqXvUnVf1GXXl7b0kF0CTGh2Y8hHd9vK",
            public_id: "81c923bc-f3c1-4bf3-b0d4-85d5b015a22a",
            organization_id: ORGANIZATION_ID,
        })
        .await
        .unwrap();
    db::query!("SELECT setval('users_id_seq', 1)")
        .select_one_as::<i64>()
        .await
        .unwrap();
    db::table("roles")
        .insert([
            values! { id: 1, name: "admin", guard_name: "web" },
            values! { id: 2, name: "user", guard_name: "web" },
        ])
        .await
        .unwrap();
    app::testing::seed_sanctum_token(1).await.unwrap();
}

#[derive(db::FromRow)]
struct DemoUser {
    id: i64,
    name: String,
    organization_id: String,
    public_id: Option<String>,
    subsonic_api_key_hash: Option<String>,
}

async fn demo_users() -> Vec<DemoUser> {
    db::query!(
        "SELECT id::bigint, name, organization_id, public_id, subsonic_api_key_hash \
         FROM users WHERE email LIKE '%@demo.koel.dev'"
    )
    .select_as::<DemoUser>()
    .await
    .unwrap()
}

#[laravel::test(app = create)]
async fn new_session_redirects_home_like_php_and_creates_the_demo_user(app: Application) {
    seed_admin().await;

    let response = app
        .get("/demo/new-session")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", "Bearer 1|futago-1")
        .await;

    response
        .assert_status(302)
        .assert_header("location", "http://127.0.0.1:8001")
        .assert_header("content-type", "text/html; charset=utf-8");
    futago_laravel::php_page::assert_same(
        &response.text(),
        include_str!("php/get-demo-new-session/req-1edad984aeab0708.html"),
    );

    let users = demo_users().await;
    assert_eq!(users.len(), 1);
    let user = &users[0];
    assert_eq!(user.name, "Koel");
    assert_eq!(user.organization_id, ORGANIZATION_ID);
    assert_eq!(user.public_id.as_deref().map(str::len), Some(36));
    assert_eq!(
        user.subsonic_api_key_hash.as_deref().map(str::len),
        Some(64)
    );

    let user_id = user.id;
    let roles = db::query!(
        "SELECT roles.name FROM roles JOIN model_has_roles ON model_has_roles.role_id = roles.id \
         WHERE model_has_roles.model_type = 'App\\Models\\User' AND model_has_roles.model_id = {user_id}"
    )
    .select_as::<String>()
    .await
    .unwrap();
    assert_eq!(roles, ["user"]);

    let owner_id =
        db::query!("SELECT owner_id::bigint FROM organizations WHERE id = {ORGANIZATION_ID}")
            .select_one_as::<i64>()
            .await
            .unwrap();
    assert_eq!(owner_id, Some(user_id));

    let auditable_id = user_id.to_string();
    let audit = db::query!(
        "SELECT event || ' ' || COALESCE(user_id::text, '') || ' ' || url FROM audits \
         WHERE auditable_type = 'App\\Models\\User' AND auditable_id = {auditable_id}"
    )
    .select_one_as::<String>()
    .await
    .unwrap();
    assert_eq!(
        audit.as_deref(),
        Some("created 1 http://127.0.0.1:8001/demo/new-session")
    );
}

#[laravel::test(app = create)]
async fn new_session_reuses_the_demo_user_of_the_same_client(app: Application) {
    seed_admin().await;

    for _ in 0..2 {
        app.get("/demo/new-session")
            .header("Host", "127.0.0.1:8001")
            .await
            .assert_status(302);
    }

    assert_eq!(demo_users().await.len(), 1);
}

#[laravel::test(app = create)]
async fn new_session_gives_crawlers_the_shared_account(app: Application) {
    seed_admin().await;

    app.get("/demo/new-session")
        .header("Host", "127.0.0.1:8001")
        .header(
            "User-Agent",
            "Googlebot/2.1 (+http://www.google.com/bot.html)",
        )
        .await
        .assert_status(302);

    let crawler = db::query!("SELECT id::bigint FROM users WHERE email = 'demo@koel.dev'")
        .select_one_as::<i64>()
        .await
        .unwrap();
    assert!(crawler.is_some());
    assert!(demo_users().await.is_empty());
}
