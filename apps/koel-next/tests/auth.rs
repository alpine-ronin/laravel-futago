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
