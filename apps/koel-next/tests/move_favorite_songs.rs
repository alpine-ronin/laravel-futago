use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";

const A: &str = "5c0e8f52-7a36-4d0b-9b0e-2f7f3f1a6e01";
const B: &str = "5c0e8f52-7a36-4d0b-9b0e-2f7f3f1a6e02";
const C: &str = "5c0e8f52-7a36-4d0b-9b0e-2f7f3f1a6e03";
const D: &str = "5c0e8f52-7a36-4d0b-9b0e-2f7f3f1a6e04";
const E: &str = "5c0e8f52-7a36-4d0b-9b0e-2f7f3f1a6e05";
const OTHERS: &str = "5c0e8f52-7a36-4d0b-9b0e-2f7f3f1a6e06";
/// An album user 1 has as a favorite, after the songs.
const ALBUM: &str = "01jf0000000000000000000001";

const SERVER_ERROR: &str = "{\n    \"message\": \"Server Error\"\n}";

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .refresh_database()
        .seed_once(app::testing::legacy_schema)
        .create()
}

async fn seed() {
    db::table("organizations")
        .insert(values! { id: "01jf0000000000000000000000", name: "Koel" })
        .await
        .unwrap();
    for (id, email, public_id) in [
        (1, "one@koel.test", "81c923bc-f3c1-4bf3-b0d4-85d5b015a22a"),
        (2, "two@koel.test", "81c923bc-f3c1-4bf3-b0d4-85d5b015a22b"),
    ] {
        db::table("users")
            .insert(values! {
                id: id,
                name: "Flavio Raynor",
                email: email,
                password: "secret",
                public_id: public_id,
                organization_id: "01jf0000000000000000000000",
            })
            .await
            .unwrap();
    }
    app::testing::seed_sanctum_token(1).await.unwrap();
    for (user_id, id, kind, position) in [
        (1, A, "playable", 0),
        (1, B, "playable", 1),
        (1, C, "playable", 2),
        (1, D, "playable", 3),
        (1, E, "playable", 4),
        (1, ALBUM, "album", 5),
        (2, A, "playable", 3),
        (2, OTHERS, "playable", 4),
    ] {
        db::table("favorites")
            .insert(values! {
                user_id: user_id,
                favoriteable_id: id,
                favoriteable_type: kind,
                position: position,
            })
            .await
            .unwrap();
    }
}

/// The user's favorites in order, as `<position> <id>`.
async fn favorites(user_id: i64) -> Vec<String> {
    db::query!(
        "SELECT position || ' ' || favoriteable_id FROM favorites \
         WHERE user_id = {user_id} ORDER BY position, favoriteable_id"
    )
    .select_as::<String>()
    .await
    .unwrap()
}

fn positions<const N: usize>(expected: [(i64, &str); N]) -> Vec<String> {
    expected
        .iter()
        .map(|(position, id)| format!("{position} {id}"))
        .collect()
}

async fn post(app: &Application, body: &Value) -> TestResponse {
    app.post("/api/favorites/move")
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .json(body)
        .await
}

#[laravel::test(app = create)]
async fn moves_favorites_after_the_target(app: Application) {
    seed().await;
    let others = favorites(2).await;

    let response = post(
        &app,
        &json!({ "songs": [A, format!(" {B} ")], "target": D, "placement": "after" }),
    )
    .await;

    response.assert_status(204);
    assert_eq!(response.text(), "");
    assert_eq!(
        favorites(1).await,
        positions([(2, C), (3, D), (4, A), (5, B), (6, E), (7, ALBUM)]),
    );
    assert_eq!(favorites(2).await, others);
}

#[laravel::test(app = create)]
async fn moves_favorites_before_the_target_in_the_given_order(app: Application) {
    seed().await;

    post(
        &app,
        &json!({ "songs": { "x": E, "y": D }, "target": B, "placement": "before" }),
    )
    .await
    .assert_status(204);

    assert_eq!(
        favorites(1).await,
        positions([(0, A), (1, E), (2, D), (3, B), (4, C), (7, ALBUM)]),
    );
}

#[laravel::test(app = create)]
async fn a_repeated_song_takes_its_last_place(app: Application) {
    seed().await;

    post(
        &app,
        &json!({ "songs": [D, E, D], "target": A, "placement": "after" }),
    )
    .await
    .assert_status(204);

    assert_eq!(
        favorites(1).await,
        positions([(0, A), (2, E), (3, D), (4, B), (5, C), (8, ALBUM)]),
    );
}

#[laravel::test(app = create)]
async fn refuses_invalid_input_like_the_form_request(app: Application) {
    seed().await;
    let before = favorites(1).await;

    for (body, expected) in [
        (
            json!({}),
            r#"{"message":"The songs field is required. (and 2 more errors)","errors":{"songs":["The songs field is required."],"target":["The target field is required."],"placement":["The placement field is required."]}}"#,
        ),
        (
            json!({ "songs": [], "target": " ", "placement": [] }),
            r#"{"message":"The songs field is required. (and 2 more errors)","errors":{"songs":["The songs field is required."],"target":["The target field is required."],"placement":["The placement field is required."]}}"#,
        ),
        (
            json!({ "songs": A, "target": B, "placement": "after" }),
            r#"{"message":"The songs must be an array.","errors":{"songs":["The songs must be an array."]}}"#,
        ),
        (
            json!({ "songs": A, "target": A, "placement": "after" }),
            r#"{"message":"The songs must be an array. (and 1 more error)","errors":{"songs":["The songs must be an array."],"target":["The selected target is invalid."]}}"#,
        ),
        (
            json!({ "songs": [A, B], "target": B, "placement": "after" }),
            r#"{"message":"The selected target is invalid.","errors":{"target":["The selected target is invalid."]}}"#,
        ),
        (
            json!({ "songs": [OTHERS, A, null, 12, ALBUM, "\u{0}"], "target": OTHERS, "placement": "middle" }),
            r#"{"message":"The selected target is invalid. (and 6 more errors)","errors":{"target":["The selected target is invalid."],"placement":["The selected placement is invalid."],"songs.0":["The selected songs.0 is invalid."],"songs.2":["The selected songs.2 is invalid."],"songs.3":["The selected songs.3 is invalid."],"songs.4":["The selected songs.4 is invalid."],"songs.5":["The selected songs.5 is invalid."]}}"#,
        ),
        (
            json!({ "songs": { "é": OTHERS }, "target": A, "placement": ["after"] }),
            r#"{"message":"The selected placement is invalid. (and 1 more error)","errors":{"placement":["The selected placement is invalid."],"songs.\u00e9":["The selected songs.\u00e9 is invalid."]}}"#,
        ),
    ] {
        let response = post(&app, &body).await;

        response
            .assert_status(422)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), expected, "{body}");
    }
    assert_eq!(favorites(1).await, before);
}

#[laravel::test(app = create)]
async fn nested_songs_or_an_array_target_are_a_server_error(app: Application) {
    seed().await;
    let before = favorites(1).await;

    for body in [
        json!({ "songs": [[A]] }),
        json!({ "songs": [A], "target": [[B]], "placement": "after" }),
        json!({ "songs": [A], "target": [B], "placement": "after" }),
        json!({ "songs": [A], "target": [B, C], "placement": "after" }),
    ] {
        let response = post(&app, &body).await;

        response
            .assert_status(500)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), SERVER_ERROR, "{body}");
    }
    assert_eq!(favorites(1).await, before);
}

#[laravel::test(app = create)]
async fn a_guest_or_a_forged_token_gets_koels_unauthenticated_body(app: Application) {
    seed().await;
    let before = favorites(1).await;

    for request in [
        app.post("/api/favorites/move"),
        app.post("/api/favorites/move")
            .header("Authorization", "Bearer 1|futago-2"),
    ] {
        let response = request
            .header("Host", "127.0.0.1:8014")
            .json(json!({ "songs": [A], "target": C, "placement": "after" }))
            .await;

        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert_eq!(favorites(1).await, before);
}

#[laravel::test(app = create)]
async fn reads_the_fields_from_the_query_string(app: Application) {
    seed().await;

    for (songs, status) in [("songs", 422), ("songs%5B%5D", 204)] {
        app.post(format!(
            "/api/favorites/move?{songs}={A}&target={B}&placement=after"
        ))
        .header("Host", "127.0.0.1:8014")
        .header("Authorization", TOKEN_USER_1)
        .await
        .assert_status(status);
    }

    assert_eq!(
        favorites(1).await,
        positions([(1, B), (2, A), (3, C), (4, D), (5, E), (6, ALBUM)]),
    );
}
