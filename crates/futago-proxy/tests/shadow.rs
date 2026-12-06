use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use axum::{
    Router,
    body::Body,
    extract::State,
    http::{Request, Response},
};
use futago_proxy::{ProxyConfig, ProxyService};
use futures_util::stream;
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

    match request.uri().path() {
        "/slow" => time::sleep(SLOW_UPSTREAM).await,
        "/rust" if state.name == "next" => {
            return Response::builder()
                .status(500)
                .header("content-type", "text/plain")
                .body(Body::from("next failure"))
                .expect("build failing Rust response");
        }
        "/large" => return text_response("x".repeat(LARGE_BODY)),
        "/host" => {
            let host = request
                .headers()
                .get("host")
                .and_then(|value| value.to_str().ok())
                .unwrap_or("<missing>");
            return text_response(format!("host:{host}"));
        }
        "/stream" => {
            let gate = state.gate.clone();
            let chunks = stream::unfold(0_u8, move |step| {
                let gate = gate.clone();
                async move {
                    match step {
                        0 => Some((Ok::<_, std::io::Error>("first;"), 1)),
                        1 => {
                            if let Some(gate) = gate {
                                gate.block().await;
                            }
                            Some((Ok("second"), 2))
                        }
                        _ => None,
                    }
                }
            });
            return Response::builder()
                .header("content-type", "text/plain")
                .body(Body::from_stream(chunks))
                .expect("build streamed upstream response");
        }
        _ => {}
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
    text_response(body)
}

const SLOW_UPSTREAM: Duration = Duration::from_millis(400);
const LARGE_BODY: usize = 1_000;
const BODY_CAP: usize = 256;

fn text_response(body: String) -> Response<Body> {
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
    start_service_with_ready_threshold(channel_capacity, next_timeout_ms, gate, 2).await
}

async fn start_service_with_ready_threshold(
    channel_capacity: usize,
    next_timeout_ms: u64,
    gate: Option<Arc<Gate>>,
    ready_threshold: u64,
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
max_body_bytes = {BODY_CAP}
next_timeout_ms = {next_timeout_ms}
ready_threshold = {ready_threshold}
rollback_window_requests = 4
rollback_min_requests = 2
rollback_error_rate_percent = 50

[[routes]]
pattern = "GET /equal"
mode = "shadow"

[[routes]]
pattern = "GET /different"
mode = "shadow"

[[routes]]
pattern = "GET /host"
mode = "shadow"

[[routes]]
pattern = "GET /blocked"
mode = "shadow"

[[routes]]
pattern = "GET /slow"
mode = "shadow"

[[routes]]
pattern = "GET /large"
mode = "shadow"

[[routes]]
pattern = "GET /rust"
mode = "rust"
"#
    );
    let (proxy, service, proxy_task) = start_proxy(&config_text).await;
    (proxy, service, vec![legacy_task, next_task, proxy_task])
}

async fn start_proxy(config_text: &str) -> (String, ProxyService, JoinHandle<()>) {
    let config = ProxyConfig::from_toml(config_text).expect("valid shadow config");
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

    (format!("http://{address}"), service, proxy_task)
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
    assert!(!equal.ready);
    assert!(equal.readiness_reason.contains("missing Inertia"));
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
async fn both_upstreams_receive_the_client_host() {
    let (proxy, service, tasks) = start_service(4, 1_000, None).await;

    let body = reqwest::Client::new()
        .get(format!("{proxy}/host"))
        .header("host", "crm.example.test")
        .send()
        .await
        .expect("legacy response reaches client")
        .text()
        .await
        .expect("legacy body reaches client");
    assert_eq!(body, "host:crm.example.test");

    let stats = service
        .wait_for_route_comparisons("GET /host", 1, Duration::from_secs(2))
        .await
        .expect("host comparison persisted");
    assert_eq!(stats.matched, 1);

    stop_servers(tasks);
}

#[tokio::test]
async fn repeated_identical_requests_do_not_make_route_ready() {
    let (proxy, service, tasks) = start_service_with_ready_threshold(256, 1_000, None, 200).await;

    for _ in 0..200 {
        assert_eq!(
            legacy_response(&proxy, "/equal").await,
            "cookie:session=example"
        );
    }
    let stats = service
        .wait_for_route_comparisons("GET /equal", 200, Duration::from_secs(30))
        .await
        .expect("all identical response comparisons persisted");

    assert_eq!(stats.matched, 200);
    assert_eq!(stats.consecutive_matches, 200);
    assert!(!stats.ready);

    stop_servers(tasks);
}

#[tokio::test]
async fn rust_error_burst_falls_back_to_legacy_and_reports_the_reason() {
    let (proxy, service, tasks) = start_service(4, 1_000, None).await;
    let client = reqwest::Client::new();

    let first = client
        .get(format!("{proxy}/rust"))
        .header("cookie", "session=example")
        .send()
        .await
        .expect("first request reaches Rust");
    assert_eq!(first.status(), reqwest::StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(first.text().await.unwrap(), "next failure");

    let second = client
        .get(format!("{proxy}/rust"))
        .header("cookie", "session=example")
        .send()
        .await
        .expect("threshold-crossing request reaches legacy");
    assert_eq!(second.status(), reqwest::StatusCode::OK);
    assert_eq!(second.text().await.unwrap(), "cookie:session=example");

    let third = client
        .get(format!("{proxy}/rust"))
        .header("cookie", "session=example")
        .send()
        .await
        .expect("subsequent request uses legacy after rollback");
    assert_eq!(third.status(), reqwest::StatusCode::OK);
    assert_eq!(third.text().await.unwrap(), "cookie:session=example");

    let stats = service
        .wait_for_route_comparisons("GET /rust", 2, Duration::from_secs(2))
        .await
        .expect("reverse comparisons persisted");
    assert_eq!(stats.total, 2);
    assert!(
        stats
            .rollback_reason
            .as_deref()
            .is_some_and(|reason| { reason.contains("Rust error rate 2/2 (100%)") })
    );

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
async fn busy_comparison_slots_drop_mirrors_without_delaying_the_client() {
    let gate = Arc::new(Gate::new(true));
    let (proxy, service, tasks) = start_service(1, 5_000, Some(Arc::clone(&gate))).await;

    assert_eq!(
        legacy_response(&proxy, "/blocked").await,
        "cookie:session=example"
    );
    time::timeout(Duration::from_secs(2), gate.entered.notified())
        .await
        .expect("the first mirror holds the only comparison slot");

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

#[tokio::test]
async fn concurrent_comparisons_run_in_parallel_and_keep_an_exact_streak() {
    let (proxy, service, tasks) = start_service(16, 5_000, None).await;
    let started = Instant::now();

    let clients: Vec<_> = (0..10)
        .map(|_| {
            let proxy = proxy.clone();
            tokio::spawn(async move { legacy_response(&proxy, "/slow").await })
        })
        .collect();
    for client in clients {
        assert_eq!(client.await.expect("client task"), "cookie:session=example");
    }
    let stats = service
        .wait_for_route_comparisons("GET /slow", 10, Duration::from_secs(5))
        .await
        .expect("all comparisons persisted");

    // One worker would need 10 x 400 ms for the Rust side alone.
    assert!(
        started.elapsed() < SLOW_UPSTREAM * 3,
        "{:?}",
        started.elapsed()
    );
    assert_eq!(stats.total, 10);
    assert_eq!(stats.matched, 10);
    assert_eq!(stats.consecutive_matches, 10);
    assert!(!stats.ready);
    assert!(stats.readiness_reason.contains("users 0/2"));
    assert_eq!(service.dropped_for("GET /slow"), 0);

    stop_servers(tasks);
}

#[tokio::test]
async fn legacy_and_rust_requests_are_sent_together() {
    let (proxy, service, tasks) = start_service(4, 5_000, None).await;
    let started = Instant::now();

    assert_eq!(
        legacy_response(&proxy, "/slow").await,
        "cookie:session=example"
    );
    service
        .wait_for_route_comparisons("GET /slow", 1, Duration::from_secs(5))
        .await
        .expect("comparison persisted");

    // Sending Rust after PHP answered would take at least 2 x 400 ms.
    assert!(
        started.elapsed() < SLOW_UPSTREAM * 3 / 2,
        "{:?}",
        started.elapsed()
    );

    stop_servers(tasks);
}

#[tokio::test]
async fn oversize_bodies_are_passed_through_and_counted_without_a_comparison() {
    let (proxy, service, tasks) = start_service(4, 1_000, None).await;
    let client = reqwest::Client::new();

    let large_request = client
        .get(format!("{proxy}/equal"))
        .header("cookie", "session=example")
        .body(vec![b'x'; BODY_CAP + 1])
        .send()
        .await
        .expect("oversize request reaches legacy");
    assert_eq!(
        large_request.text().await.expect("legacy body"),
        "cookie:session=example"
    );
    let large_response = client
        .get(format!("{proxy}/large"))
        .send()
        .await
        .expect("oversize response reaches client")
        .text()
        .await
        .expect("full legacy body");
    assert_eq!(large_response.len(), LARGE_BODY);

    assert_eq!(service.oversize_for("GET /equal"), 1);
    assert_eq!(service.oversize_for("GET /large"), 1);
    assert!(service.route_stats("GET /equal").await.unwrap().is_none());
    assert!(service.route_stats("GET /large").await.unwrap().is_none());
    let metrics = client
        .get(format!("{proxy}/_futago/metrics"))
        .send()
        .await
        .expect("metrics response")
        .text()
        .await
        .expect("metrics body");
    assert!(metrics.contains("futago_shadow_oversize_total{route=\"GET /large\"} 1"));

    stop_servers(tasks);
}

#[tokio::test]
async fn pass_through_responses_stream_before_the_upstream_finishes() {
    let gate = Arc::new(Gate::new(false));
    let (upstream, upstream_task) = start_upstream("legacy", Some(Arc::clone(&gate))).await;
    let (proxy, _service, proxy_task) = start_proxy(&format!(
        r#"
[upstreams]
legacy = "{upstream}"
next = "{upstream}"
"#
    ))
    .await;

    let mut response = reqwest::get(format!("{proxy}/stream"))
        .await
        .expect("streamed response headers");
    let first = time::timeout(Duration::from_secs(2), response.chunk())
        .await
        .expect("first chunk arrives while the upstream is still open")
        .expect("read first chunk")
        .expect("first chunk present");
    assert_eq!(&first[..], b"first;");

    gate.release.add_permits(1);
    let rest = response.text().await.expect("rest of the stream");
    assert_eq!(rest, "second");

    stop_servers(vec![upstream_task, proxy_task]);
}
