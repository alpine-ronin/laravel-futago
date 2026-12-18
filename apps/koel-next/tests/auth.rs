use laravel::testing::prelude::*;

fn create() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .create()
}

#[laravel::test(app = create)]
async fn google_redirect_sends_to_google_with_a_session_state_like_php(app: Application) {
    let response = app
        .get("/auth/google/redirect")
        .header("Host", "127.0.0.1:8014")
        .await;

    response
        .assert_status(302)
        .assert_header("content-type", "text/html; charset=utf-8");

    let state = response
        .session("state")
        .and_then(|state| state.as_str())
        .expect("the state is stored in the session")
        .to_owned();
    assert_eq!(state.len(), 40);
    assert!(
        state
            .chars()
            .all(|character| character.is_ascii_alphanumeric())
    );

    let location = format!(
        "https://accounts.google.com/o/oauth2/auth?client_id=&redirect_uri=http%3A%2F%2F127.0.0.1%3A8014%2Fauth%2Fgoogle%2Fcallback&scope=openid+profile+email&response_type=code&state={state}"
    );
    assert_eq!(response.header("location"), Some(location.as_str()));

    let php_body = include_str!("php/get-auth-google-redirect/req-a8b4e52fb948a718.html");
    let php_state = php_body
        .split("state=")
        .nth(1)
        .and_then(|rest| rest.get(..40))
        .expect("PHP's answer carries a state");
    let php_body = php_body.replace(php_state, &state);
    futago_laravel::php_page::assert_same(&response.text(), &php_body);
}

fn create_without_debug() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("APP_DEBUG", "false")
        .create()
}

#[laravel::test(app = create_without_debug)]
async fn oidc_redirect_without_an_oidc_config_fails_like_php(app: Application) {
    let response = app
        .get("/auth/oidc/redirect")
        .header("Host", "127.0.0.1:8014")
        .header("Accept", "application/json")
        .await;

    response
        .assert_status(500)
        .assert_header("content-type", "application/json");

    let php_body: serde_json::Value = serde_json::from_str(include_str!(
        "php/get-auth-oidc-redirect/req-2138f8160a166268.json.body"
    ))
    .expect("PHP's answer is JSON");
    let body: serde_json::Value =
        serde_json::from_str(&response.text()).expect("the answer is JSON");
    assert_eq!(body, php_body);
    assert!(response.session("state").is_none());
}

fn create_with_oidc() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("SSO_OIDC_ISSUER", "https://id.example.com/realm")
        .with_env("SSO_OIDC_CLIENT_ID", "koel")
        .with_env("SSO_OIDC_CLIENT_SECRET", "secret")
        .create()
}

#[laravel::test(app = create_with_oidc)]
async fn oidc_redirect_sends_to_the_discovered_authorization_endpoint(app: Application) {
    let http = laravel::http::client::fake().with(
        "https://id.example.com/realm/.well-known/openid-configuration",
        serde_json::json!({ "authorization_endpoint": "https://id.example.com/realm/auth" }),
    );

    let response = app
        .get("/auth/oidc/redirect")
        .header("Host", "127.0.0.1:8014")
        .await;

    response.assert_status(302);
    http.assert_sent_count(1);

    let state = response
        .session("state")
        .and_then(|state| state.as_str())
        .expect("the state is stored in the session")
        .to_owned();
    assert_eq!(state.len(), 40);

    let location = format!(
        "https://id.example.com/realm/auth?client_id=koel&redirect_uri=http%3A%2F%2F127.0.0.1%3A8014%2Fauth%2Foidc%2Fcallback&scope=openid+email+profile&response_type=code&state={state}"
    );
    assert_eq!(response.header("location"), Some(location.as_str()));
}
