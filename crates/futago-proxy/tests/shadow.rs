use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    extract::State,
    http::{Request, Response},
};
use futago_proxy::{ProxyConfig, ProxyService};
use tokio::{
    net::TcpListener,
    sync::{Notify, Semaphore, watch},
    task::JoinHandle,
    time,
};

struct UpstreamState {
    name: &'static str,
    gate: Option<Arc<Gate>>,
}

struct Gate {
    entered: Notify,
    release: Semaphore,
    first_only: bool,
    claimed: AtomicBool,
}

impl Gate {
    fn new(first_only: bool) -> Self {
        Self {
            entered: Notify::new(),
            release: Semaphore::new(0),
            first_only,
            claimed: AtomicBool::new(false),
        }
    }

    async fn block(&self) {
        self.entered.notify_one();
        let permit = self.release.acquire().await.expect("gate semaphore open");
        permit.forget();
    }
}

async fn start_upstream(name: &'static str, gate: Option<Arc<Gate>>) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake upstream");
    let address: SocketAddr = listener.local_addr().expect("fake upstream address");
    let app = Router::new()
        .fallback(upstream_response)
        .with_state(Arc::new(UpstreamState { name, gate }));
    let task = tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("fake upstream serves requests");
    });

    (format!("http://{address}"), task)
}

async fn upstream_response(
    State(state): State<Arc<UpstreamState>>,
    request: Request<Body>,
) -> Response<Body> {
    if request.uri().path() == "/blocked"
        && let Some(gate) = &state.gate
        && (!gate.first_only || !gate.claimed.swap(true, Ordering::SeqCst))
    {
        gate.block().await;
    }

    let body = if request.uri().path() == "/different" {
        state.name.to_owned()
    } else {
        format!(
            "cookie:{}",
            request
                .headers()
                .get("cookie")
                .and_then(|value| value.to_str().ok())
                .unwrap_or("<missing>")
        )
    };
    Response::builder()
        .header("content-type", "text/plain")
        .body(Body::from(body))
        .expect("build fake upstream response")
}

async fn start_service(
    channel_capacity: usize,
    next_timeout_ms: u64,
    gate: Option<Arc<Gate>>,
) -> (String, ProxyService, Vec<JoinHandle<()>>) {
    let (legacy_url, legacy_task) = start_upstream("legacy", None).await;
    let (next_url, next_task) = start_upstream("next", gate).await;
    let config_text = format!(
        r#"
[upstreams]
legacy = "{legacy_url}"
next = "{next_url}"

[shadow]
channel_capacity = {channel_capacity}
next_timeout_ms = {next_timeout_ms}
ready_threshold = 2

[[routes]]
pattern = "GET /equal"
mode = "shadow"

[[routes]]
pattern = "GET /different"
mode = "shadow"

[[routes]]
pattern = "GET /blocked"
mode = "shadow"
"#
    );
    let config = ProxyConfig::from_toml(&config_text).expect("valid shadow config");
    let (_sender, receiver) = watch::channel(Arc::new(config));
    let service = ProxyService::new(receiver, "sqlite::memory:")
        .await
        .expect("initialize shadow proxy");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind proxy");
    let address = listener.local_addr().expect("proxy address");
    let app = service.router();
    let proxy_task = tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("proxy serves requests");
    });

    (
        format!("http://{address}"),
        service,
        vec![legacy_task, next_task, proxy_task],
    )
}

async fn legacy_response(proxy: &str, path: &str) -> String {
    reqwest::Client::new()
        .get(format!("{proxy}{path}"))
        .header("cookie", "session=example")
        .send()
        .await
        .expect("legacy response reaches client")
        .text()
        .await
        .expect("legacy body reaches client")
}

fn stop_servers(tasks: Vec<JoinHandle<()>>) {
    for task in tasks {
        task.abort();
    }
}

#[tokio::test]
async fn shadow_returns_legacy_and_persists_matched_and_mismatched_comparisons() {
    let (proxy, service, tasks) = start_service(4, 1_000, None).await;

    assert_eq!(
        legacy_response(&proxy, "/equal").await,
        "cookie:session=example"
    );
    assert_eq!(
        legacy_response(&proxy, "/equal").await,
        "cookie:session=example"
    );
    assert_eq!(legacy_response(&proxy, "/different").await, "legacy");

    let equal = service
        .wait_for_route_comparisons("GET /equal", 2, Duration::from_secs(2))
        .await
        .expect("both equal response comparisons persisted");
    let different = service
        .wait_for_route_comparisons("GET /different", 1, Duration::from_secs(2))
        .await
        .expect("different response comparison persisted");

    assert_eq!(equal.matched, 2);
    assert_eq!(equal.mismatched, 0);
    assert_eq!(equal.consecutive_matches, 2);
    assert!(equal.ready);
    assert_eq!(different.matched, 0);
    assert_eq!(different.mismatched, 1);
    assert_eq!(different.consecutive_matches, 0);

    let comparisons = service
        .recent_comparisons("GET /different", 1)
        .await
        .expect("load persisted comparison");
    assert_eq!(comparisons.len(), 1);
    assert!(!comparisons[0].outcome.matched);
    assert!(!comparisons[0].outcome.differences.is_empty());

    stop_servers(tasks);
}

#[tokio::test]
async fn shadow_timeout_is_recorded_without_changing_the_legacy_response() {
    let gate = Arc::new(Gate::new(false));
    let (proxy, service, tasks) = start_service(2, 50, Some(Arc::clone(&gate))).await;

    assert_eq!(
        legacy_response(&proxy, "/blocked").await,
        "cookie:session=example"
    );
    gate.entered.notified().await;
    let stats = service
        .wait_for_route_comparisons("GET /blocked", 1, Duration::from_secs(2))
        .await
        .expect("timed-out comparison is persisted");
    assert_eq!(stats.total, 1);
    assert_eq!(stats.mismatched, 1);

    let comparisons = service
        .recent_comparisons("GET /blocked", 1)
        .await
        .expect("load timeout comparison");
    assert_eq!(comparisons[0].outcome.differences[0].path, "upstream:next");

    gate.release.add_permits(1);
    stop_servers(tasks);
}

#[tokio::test]
async fn saturated_shadow_queue_drops_mirrors_without_delaying_the_client() {
    let gate = Arc::new(Gate::new(true));
    let (proxy, service, tasks) = start_service(1, 5_000, Some(Arc::clone(&gate))).await;

    assert_eq!(
        legacy_response(&proxy, "/blocked").await,
        "cookie:session=example"
    );
    time::timeout(Duration::from_secs(2), gate.entered.notified())
        .await
        .expect("worker has started the first mirror");
    assert_eq!(
        legacy_response(&proxy, "/blocked").await,
        "cookie:session=example"
    );

    let response = time::timeout(
        Duration::from_secs(1),
        reqwest::Client::new()
            .get(format!("{proxy}/blocked"))
            .header("cookie", "session=example")
            .send(),
    )
    .await
    .expect("full queue does not block the client")
    .expect("legacy response is returned");
    assert_eq!(
        response.text().await.expect("legacy response body"),
        "cookie:session=example"
    );
    assert_eq!(service.dropped_for("GET /blocked"), 1);
    let metrics = reqwest::Client::new()
        .get(format!("{proxy}/_futago/metrics"))
        .send()
        .await
        .expect("metrics response")
        .text()
        .await
        .expect("metrics body");
    assert!(metrics.contains("futago_shadow_dropped_total{route=\"GET /blocked\"} 1"));

    gate.release.add_permits(1);
    stop_servers(tasks);
}

#[tokio::test]
async fn health_and_metrics_endpoints_report_database_and_shadow_state() {
    let (proxy, service, tasks) = start_service(2, 1_000, None).await;
    assert_eq!(
        legacy_response(&proxy, "/equal").await,
        "cookie:session=example"
    );
    service
        .wait_for_route_comparisons("GET /equal", 1, Duration::from_secs(2))
        .await
        .expect("shadow comparison persisted");

    let client = reqwest::Client::new();
    let health = client
        .get(format!("{proxy}/_futago/health"))
        .send()
        .await
        .expect("health response");
    assert_eq!(health.status(), reqwest::StatusCode::OK);
    let health_body = health.text().await.expect("health body");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&health_body).unwrap()["status"],
        "ok"
    );

    let metrics = client
        .get(format!("{proxy}/_futago/metrics"))
        .send()
        .await
        .expect("metrics response");
    assert_eq!(metrics.status(), reqwest::StatusCode::OK);
    let metrics = metrics.text().await.expect("metrics exposition");
    assert!(metrics.contains("futago_shadow_comparisons_total{route=\"GET /equal\"} 1"));
    assert!(metrics.contains("futago_shadow_matches_total{route=\"GET /equal\"} 1"));
    assert!(metrics.contains("futago_shadow_ready{route=\"GET /equal\"} 0"));

    stop_servers(tasks);
}
