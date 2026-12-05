use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::{
    Router,
    body::Body,
    extract::State,
    http::{Request, Response},
};
use futago_proxy::{IdentityResolver, IdentitySigner, LaravelSession, ProxyConfig, ProxyService};
use tokio::{net::TcpListener, sync::watch, task::JoinHandle};

/// Laravel-encrypted `laravel_session` cookie for `SESSION_ID`, see the unit tests of `identity`.
const APP_KEY: &str = "base64:BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";
const ENCRYPTED: &str = "eyJpdiI6IlVQSEtCRENlV0xHRDRPcmNPeXEzREE9PSIsInZhbHVlIjoidVdIaXR2dWZ5amRwbWxaVmtvbGMyNHNtSUljUnloWTlXaGQwWHMyaVRkNWNyNDdwRml5T1JQZExFcGowY2xJdEpzMlB0dllCTjBCdWVhbkNMbnMrcjhSbkF1V3FjWCtQUy9Ccncyd0ZHMXFheTBPZ0N3SUhTakRRc21xZk1rdWsiLCJtYWMiOiI0MzNiNmJkMzliMGY4ZGQ0MTYwOWNjMGNhMzg1MmFhODE2NmU0YzhiNGZiZDU3ZTc1NTAzNjUyZWEwMGJiOWVlIiwidGFnIjoiIn0%3D";
const SESSION_ID: &str = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789abcd";

type Seen = Arc<Mutex<Vec<String>>>;

async fn start_upstream(seen: Seen) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake upstream");
    let address: SocketAddr = listener.local_addr().expect("fake upstream address");
    let app = Router::new().fallback(echo_identity).with_state(seen);
    let task = tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("fake upstream serves requests");
    });
    (format!("http://{address}"), task)
}

async fn echo_identity(State(seen): State<Seen>, request: Request<Body>) -> Response<Body> {
    let identity = request
        .headers()
        .get_all("x-futago-identity")
        .iter()
        .map(|value| value.to_str().unwrap_or("<binary>").to_owned())
        .collect::<Vec<_>>()
        .join(",");
    let identity = if identity.is_empty() {
        "<missing>".to_owned()
    } else {
        identity
    };
    seen.lock().expect("seen lock").push(identity.clone());
    Response::builder()
        .header("content-type", "text/plain")
        .body(Body::from(identity))
        .expect("build fake upstream response")
}

#[tokio::test]
async fn signs_the_session_user_for_both_apps_and_drops_client_headers() {
    let sessions =
        std::env::temp_dir().join(format!("futago-proxy-identity-{}", std::process::id()));
    std::fs::create_dir_all(&sessions).expect("session dir");
    std::fs::write(
        sessions.join(SESSION_ID),
        r#"a:1:{s:50:"login_web_59ba36addc2b2f9401580f014c7f58ea4e30989d";i:7;}"#,
    )
    .expect("session file");
    let legacy_seen = Seen::default();
    let next_seen = Seen::default();
    let (legacy_url, legacy_task) = start_upstream(Arc::clone(&legacy_seen)).await;
    let (next_url, next_task) = start_upstream(Arc::clone(&next_seen)).await;
    let config = ProxyConfig::from_toml(&format!(
        r#"
[upstreams]
legacy = "{legacy_url}"
next = "{next_url}"

[[routes]]
pattern = "GET /"
mode = "shadow"
"#
    ))
    .expect("valid config");
    let (_sender, receiver) = watch::channel(Arc::new(config));
    let signer = IdentitySigner::new("shared-secret").expect("secret");
    let session = LaravelSession::new(APP_KEY, "laravel_session", &sessions).expect("app key");
    let service = ProxyService::with_identity(
        receiver,
        "sqlite::memory:",
        Some(IdentityResolver::new(session, signer.clone())),
    )
    .await
    .expect("proxy starts");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind proxy");
    let proxy = format!("http://{}", listener.local_addr().expect("proxy address"));
    let app = service.router();
    let proxy_task = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("proxy serves");
    });
    let client = reqwest::Client::new();

    let before = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    let logged_in = client
        .get(format!("{proxy}/"))
        .header("cookie", format!("laravel_session={ENCRYPTED}"))
        .header("x-futago-identity", "v1.1.0.forged")
        .send()
        .await
        .expect("response")
        .text()
        .await
        .expect("body");
    let after = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    let guest = client
        .get(format!("{proxy}/"))
        .header("x-futago-identity", "v1.1.0.forged")
        .send()
        .await
        .expect("response")
        .text()
        .await
        .expect("body");
    service
        .wait_for_route_comparisons("GET /", 2, Duration::from_secs(5))
        .await
        .expect("shadow comparisons recorded");
    std::fs::remove_dir_all(&sessions).expect("cleanup");
    for task in [legacy_task, next_task, proxy_task] {
        task.abort();
    }

    assert!(
        (before..=after).any(|now| logged_in == signer.sign(7, now)),
        "unexpected identity {logged_in}"
    );
    assert_eq!(guest, "<missing>");
    assert_eq!(
        *legacy_seen.lock().expect("seen"),
        vec![logged_in.clone(), guest.clone()]
    );
    assert_eq!(*next_seen.lock().expect("seen"), vec![logged_in, guest]);
}
