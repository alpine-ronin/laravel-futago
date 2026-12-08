use std::{net::SocketAddr, sync::Arc};

use axum::{
    Router,
    body::Body,
    http::{Request, Response, StatusCode},
};
use futago_proxy::{ProxyConfig, ProxyError, ProxyService, RouteMode};
use tokio::{net::TcpListener, sync::watch, task::JoinHandle};

async fn start_upstream(label: &'static str) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake upstream");
    let address: SocketAddr = listener.local_addr().expect("fake upstream address");
    let app = Router::new().fallback(move |request: Request<Body>| async move {
        if request.uri().path() == "/redirect" {
            return Response::builder()
                .status(StatusCode::FOUND)
                .header("location", "/")
                .header("set-cookie", "laravel_session=new")
                .body(Body::empty())
                .expect("redirect response");
        }
        Response::builder()
            .header("content-type", "text/plain; charset=utf-8")
            .body(Body::from(format!(
                "{label}:{}:{}",
                request.method(),
                request.uri()
            )))
            .expect("echo response")
    });
    let task = tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("fake upstream serves requests");
    });

    (format!("http://{address}"), task)
}

async fn start_proxy(
    legacy: &str,
    next: &str,
) -> (
    String,
    ProxyService,
    watch::Sender<Arc<ProxyConfig>>,
    Vec<JoinHandle<()>>,
) {
    let (legacy_url, legacy_task) = start_upstream("legacy").await;
    let (next_url, next_task) = start_upstream("next").await;
    let config_text = format!(
        "[upstreams]\nlegacy = \"{legacy_url}\"\nnext = \"{next_url}\"\n\n{legacy}\n{next}"
    );
    let config = ProxyConfig::from_toml(&config_text).expect("valid proxy config");
    let (sender, receiver) = watch::channel(Arc::new(config));
    let service = ProxyService::new(receiver, "sqlite::memory:")
        .await
        .expect("initialize proxy service");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind proxy");
    let address = listener.local_addr().expect("proxy address");
    let app = service.router();
    let task = tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("proxy serves requests");
    });

    (
        format!("http://{address}"),
        service,
        sender,
        vec![legacy_task, next_task, task],
    )
}

#[tokio::test]
async fn route_modes_forward_to_the_configured_upstream_and_default_to_legacy() {
    // A `rust` write reaches Rust alone; a `shadow` write stays on PHP with no comparison.
    let routes = r#"
[[routes]]
pattern = "GET /rust/{id}"
mode = "rust"

[[routes]]
pattern = "GET /shadow"
mode = "shadow"

[[routes]]
pattern = "POST /write"
mode = "rust"

[[routes]]
pattern = "POST /shadow-write"
mode = "shadow"
"#;
    let (proxy, service, _sender, tasks) = start_proxy(routes, "").await;
    let client = reqwest::Client::new();

    let rust = client
        .get(format!("{proxy}/rust/42?sort=recent"))
        .send()
        .await
        .expect("Rust route response")
        .text()
        .await
        .expect("Rust route body");
    let shadow = client
        .get(format!("{proxy}/shadow"))
        .send()
        .await
        .expect("shadow route response")
        .text()
        .await
        .expect("shadow route body");
    let undeclared = client
        .get(format!("{proxy}/undeclared"))
        .send()
        .await
        .expect("undeclared route response")
        .text()
        .await
        .expect("undeclared route body");
    let unsafe_method = client
        .post(format!("{proxy}/write"))
        .send()
        .await
        .expect("unsafe route response")
        .text()
        .await
        .expect("unsafe route body");
    let shadow_write = client
        .post(format!("{proxy}/shadow-write"))
        .send()
        .await
        .expect("shadow-configured write response")
        .text()
        .await
        .expect("shadow-configured write body");

    assert_eq!(rust, "next:GET:/rust/42?sort=recent");
    assert_eq!(shadow, "legacy:GET:/shadow");
    assert_eq!(undeclared, "legacy:GET:/undeclared");
    assert_eq!(unsafe_method, "next:POST:/write");
    assert_eq!(shadow_write, "legacy:POST:/shadow-write");
    assert!(matches!(
        service
            .wait_for_route_comparisons(
                "POST /shadow-write",
                1,
                std::time::Duration::from_millis(100)
            )
            .await,
        Err(ProxyError::WaitTimeout { .. })
    ));

    for task in tasks {
        task.abort();
    }
}

#[tokio::test]
async fn legacy_mode_forwards_head_requests() {
    let routes = r#"
[[routes]]
pattern = "HEAD /health"
mode = "legacy"
"#;
    let (proxy, _service, _sender, tasks) = start_proxy(routes, "").await;
    let response = reqwest::Client::new()
        .head(format!("{proxy}/health"))
        .header("cookie", "session=example")
        .send()
        .await
        .expect("HEAD response");

    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next(),
        Some("text/plain")
    );

    for task in tasks {
        task.abort();
    }
}

#[tokio::test]
async fn route_mode_changes_take_effect_without_restarting_the_proxy() {
    let routes = r#"
[[routes]]
pattern = "GET /switch"
mode = "legacy"
"#;
    let (proxy, _service, sender, tasks) = start_proxy(routes, "").await;
    let client = reqwest::Client::new();

    let legacy = client
        .get(format!("{proxy}/switch"))
        .send()
        .await
        .expect("initial legacy response")
        .text()
        .await
        .expect("initial legacy body");
    let current = sender.borrow().clone();
    let mut updated = current.as_ref().clone();
    updated.routes[0].mode = RouteMode::Rust;
    sender.send_replace(Arc::new(updated));

    let rust = client
        .get(format!("{proxy}/switch"))
        .send()
        .await
        .expect("updated Rust response")
        .text()
        .await
        .expect("updated Rust body");

    assert_eq!(legacy, "legacy:GET:/switch");
    assert_eq!(rust, "next:GET:/switch");

    for task in tasks {
        task.abort();
    }
}

#[tokio::test]
async fn redirects_reach_the_client_with_their_cookies() {
    let (proxy, _service, _sender, tasks) = start_proxy("", "").await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client");

    let response = client
        .post(format!("{proxy}/redirect"))
        .send()
        .await
        .expect("proxy response");
    for task in tasks {
        task.abort();
    }

    assert_eq!(response.status(), 302);
    assert_eq!(response.headers()["location"], "/");
    assert_eq!(response.headers()["set-cookie"], "laravel_session=new");
}
