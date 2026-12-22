use laravel::db::{self, values};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

/// User 1's Sanctum token, as `app::testing::seed_sanctum_token(1)` stores it.
const TOKEN_USER_1: &str = "Bearer 1|futago-1";

const NOT_PRESENT: &str = r#"{"message":"The songs field must be present.","errors":{"songs":["The songs field must be present."]}}"#;
const NOT_AN_ARRAY: &str = r#"{"message":"The songs must be an array.","errors":{"songs":["The songs must be an array."]}}"#;
const NOT_ACCESSIBLE: &str = r#"{"message":"Not all songs or episodes exist in the database or are accessible by the user.","errors":{"songs":["Not all songs or episodes exist in the database or are accessible by the user."]}}"#;
const NOT_AN_ARRAY_NOR_ACCESSIBLE: &str = r#"{"message":"The songs must be an array. (and 1 more error)","errors":{"songs":["The songs must be an array.","Not all songs or episodes exist in the database or are accessible by the user."]}}"#;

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
    for (id, owner_id) in [("song-1", 1), ("song-2", 2), ("é/3", 1)] {
        db::table("songs")
            .insert(values! {
                id: id,
                title: id,
                length: 1.0,
                lyrics: "",
                path: id,
                mtime: 1,
                owner_id: owner_id,
            })
            .await
            .unwrap();
    }
    app::testing::seed_sanctum_token(1).await.unwrap();
}

/// A queue of `user_id` last saved in 2020.
async fn seed_queue(user_id: i64, song_ids: &str) {
    db::query!(
        "INSERT INTO queue_states \
         (user_id, song_ids, current_song_id, playback_position, changed_by, created_at, updated_at) \
         VALUES ({user_id}, {song_ids}, 'song-1', 42, 'client', '2020-01-01', '2020-01-01')"
    )
    .update()
    .await
    .unwrap();
}

/// `user_id|song_ids|current_song_id|playback_position|changed_by|created_at is old|updated_at is
/// old` of every queue.
async fn queues() -> Vec<String> {
    db::query!(
        "SELECT concat_ws('|', user_id, song_ids, coalesce(current_song_id, 'null'), \
         playback_position, coalesce(changed_by, 'null'), created_at = '2020-01-01', \
         updated_at = '2020-01-01') FROM queue_states ORDER BY user_id"
    )
    .select_as::<String>()
    .await
    .unwrap()
}

async fn put(app: &Application, body: &Value) -> TestResponse {
    app.put("/api/queue/state")
        .header("Host", "127.0.0.1:8001")
        .header("Authorization", TOKEN_USER_1)
        .json(body)
        .await
}

#[laravel::test(app = create)]
async fn a_guest_or_a_forged_token_gets_koels_unauthenticated_body(app: Application) {
    seed().await;

    for request in [
        app.put("/api/queue/state"),
        app.put("/api/queue/state")
            .header("Authorization", "Bearer 1|futago-2"),
    ] {
        let response = request
            .header("Host", "127.0.0.1:8001")
            .json(json!({ "songs": ["song-1"] }))
            .await;

        response
            .assert_status(401)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), r#"{"error":"Unauthenticated."}"#);
    }
    assert!(queues().await.is_empty());
}

#[laravel::test(app = create)]
async fn creates_the_queue_keeping_order_and_duplicates(app: Application) {
    seed().await;

    let response = put(
        &app,
        &json!({ "songs": ["song-2", " song-1 ", "é/3", "song-2"] }),
    )
    .await;

    response.assert_status(204);
    assert_eq!(response.text(), "");
    assert_eq!(
        queues().await,
        [r#"1|["song-2","song-1","\u00e9\/3","song-2"]|null|0|null|f|f"#],
    );
}

#[laravel::test(app = create)]
async fn updates_only_the_songs_of_the_users_own_queue(app: Application) {
    seed().await;
    seed_queue(1, r#"["song-1"]"#).await;
    seed_queue(2, r#"["song-1"]"#).await;

    put(&app, &json!({ "songs": [] })).await.assert_status(204);

    assert_eq!(
        queues().await,
        [
            "1|[]|song-1|42|client|t|f",
            r#"2|["song-1"]|song-1|42|client|t|t"#,
        ],
    );
}

#[laravel::test(app = create)]
async fn saving_the_same_songs_does_not_touch_the_queue(app: Application) {
    seed().await;
    seed_queue(1, r#"["song-1", "song-2"]"#).await;

    put(&app, &json!({ "songs": ["song-1", "song-2"] }))
        .await
        .assert_status(204);

    assert_eq!(
        queues().await,
        [r#"1|["song-1", "song-2"]|song-1|42|client|t|t"#],
    );
}

#[laravel::test(app = create)]
async fn a_keyed_array_is_stored_as_an_object(app: Application) {
    seed().await;

    put(&app, &json!({ "songs": { "b": "song-2", "a": "song-1" } }))
        .await
        .assert_status(204);

    assert_eq!(
        queues().await,
        [r#"1|{"b":"song-2","a":"song-1"}|null|0|null|f|f"#],
    );
}

#[laravel::test(app = create)]
async fn refuses_invalid_songs_like_the_form_request(app: Application) {
    seed().await;

    for (body, expected) in [
        (json!({}), NOT_PRESENT),
        (json!({ "songs": null }), NOT_AN_ARRAY),
        (json!({ "songs": " " }), NOT_AN_ARRAY),
        (json!({ "songs": "song-1" }), NOT_AN_ARRAY),
        (json!({ "songs": "missing" }), NOT_AN_ARRAY_NOR_ACCESSIBLE),
        (json!({ "songs": false }), NOT_AN_ARRAY_NOR_ACCESSIBLE),
        (json!({ "songs": ["song-1", "missing"] }), NOT_ACCESSIBLE),
        (json!({ "songs": ["song-1", null] }), NOT_ACCESSIBLE),
        (json!({ "songs": [12] }), NOT_ACCESSIBLE),
        (json!({ "songs": ["song-1\u{0}"] }), NOT_ACCESSIBLE),
    ] {
        let response = put(&app, &body).await;

        response
            .assert_status(422)
            .assert_header("content-type", "application/json");
        assert_eq!(response.text(), expected, "{body}");
    }
    assert!(queues().await.is_empty());
}

#[laravel::test(app = create)]
async fn nested_songs_are_a_server_error(app: Application) {
    seed().await;

    let response = put(&app, &json!({ "songs": [["song-1"]] })).await;

    response
        .assert_status(500)
        .assert_header("content-type", "application/json");
    assert_eq!(response.text(), "{\n    \"message\": \"Server Error\"\n}");
    assert!(queues().await.is_empty());
}

#[laravel::test(app = create)]
async fn reads_songs_from_the_query_string(app: Application) {
    seed().await;

    for (query, status) in [("songs=song-1", 422), ("songs%5B%5D=song-1", 204)] {
        app.put(format!("/api/queue/state?{query}"))
            .header("Host", "127.0.0.1:8001")
            .header("Authorization", TOKEN_USER_1)
            .await
            .assert_status(status);
    }

    assert_eq!(queues().await, [r#"1|["song-1"]|null|0|null|f|f"#]);
}
