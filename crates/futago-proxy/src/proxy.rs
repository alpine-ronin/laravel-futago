use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::State,
    http::{HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode},
    response::IntoResponse,
    routing::{any, get},
};
use futago_diff::{CapturedResponse, Differ};
use reqwest::Client;
use serde_json::json;
use thiserror::Error;
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
    time,
};
use tracing::{debug, error, warn};

use crate::{
    config::{ProxyConfig, RouteMode},
    identity::{IDENTITY_HEADER, IdentityResolver},
    store::{ComparisonStore, RouteStats, StoreError, StoredComparison, upstream_failure},
};

#[derive(Clone)]
struct ProxyState {
    config: watch::Receiver<Arc<ProxyConfig>>,
    client: Client,
    shadow_sender: mpsc::Sender<ShadowRequest>,
    metrics: Arc<ProxyMetrics>,
    store: ComparisonStore,
    identity: Option<Arc<IdentityResolver>>,
}

struct ShadowRequest {
    route: String,
    method: Method,
    path_and_query: String,
    headers: HeaderMap,
    body: Vec<u8>,
    legacy: CapturedResponse,
}

#[derive(Default)]
struct ProxyMetrics {
    dropped: Mutex<HashMap<String, u64>>,
}

impl ProxyMetrics {
    fn record_dropped(&self, route: &str) {
        let mut dropped = self
            .dropped
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let count = dropped.entry(route.to_owned()).or_default();
        *count = count.saturating_add(1);
    }

    fn dropped_for(&self, route: &str) -> u64 {
        self.dropped
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(route)
            .copied()
            .unwrap_or_default()
    }

    fn dropped_snapshot(&self) -> HashMap<String, u64> {
        self.dropped
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// Errors raised while starting or querying a proxy instance.
#[derive(Debug, Error)]
pub enum ProxyError {
    /// Persistent comparison storage failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The requested background comparison did not finish in time.
    #[error("timed out waiting for {count} comparisons of `{route}`")]
    WaitTimeout { route: String, count: u64 },
    /// The comparison worker stopped before publishing the requested result.
    #[error("comparison worker stopped")]
    WorkerStopped,
}

/// A running proxy router and its shadow-worker diagnostics.
pub struct ProxyService {
    router: Router,
    store: ComparisonStore,
    metrics: Arc<ProxyMetrics>,
    progress: watch::Sender<u64>,
    background_tasks: Vec<JoinHandle<()>>,
}

impl ProxyService {
    /// Starts a proxy and its bounded shadow worker.
    pub async fn new(
        config: watch::Receiver<Arc<ProxyConfig>>,
        database_url: &str,
    ) -> Result<Self, ProxyError> {
        Self::with_identity(config, database_url, None).await
    }

    /// Starts a proxy that signs the Laravel session user into the identity header sent to both apps.
    pub async fn with_identity(
        config: watch::Receiver<Arc<ProxyConfig>>,
        database_url: &str,
        identity: Option<IdentityResolver>,
    ) -> Result<Self, ProxyError> {
        let initial_config = config.borrow().clone();
        let store = ComparisonStore::open(database_url).await?;
        let metrics = Arc::new(ProxyMetrics::default());
        let (shadow_sender, shadow_receiver) =
            mpsc::channel(initial_config.shadow.channel_capacity);
        let (progress, _) = watch::channel(0_u64);
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("reqwest client builds with default TLS settings");
        let worker = tokio::spawn(run_shadow_worker(
            shadow_receiver,
            config.clone(),
            client.clone(),
            store.clone(),
            Arc::clone(&metrics),
            progress.clone(),
        ));
        let drop_flusher = tokio::spawn(flush_dropped_counts(store.clone(), Arc::clone(&metrics)));
        let router = Router::new()
            .route("/_futago/health", get(health))
            .route("/_futago/metrics", get(metrics_endpoint))
            .fallback(any(proxy_request))
            .with_state(ProxyState {
                config,
                client,
                shadow_sender,
                metrics: Arc::clone(&metrics),
                store: store.clone(),
                identity: identity.map(Arc::new),
            });

        Ok(Self {
            router,
            store,
            metrics,
            progress,
            background_tasks: vec![worker, drop_flusher],
        })
    }

    /// Returns a clone of the proxy router for serving or integration testing.
    pub fn router(&self) -> Router {
        self.router.clone()
    }

    /// Returns the in-memory drop count for one route.
    #[must_use]
    pub fn dropped_for(&self, route: &str) -> u64 {
        self.metrics.dropped_for(route)
    }

    /// Waits until a route has persisted at least `count` comparisons.
    pub async fn wait_for_route_comparisons(
        &self,
        route: &str,
        count: u64,
        timeout: Duration,
    ) -> Result<RouteStats, ProxyError> {
        let mut progress = self.progress.subscribe();
        let deadline = time::Instant::now() + timeout;
        loop {
            if let Some(stats) = self.store.route_stats(route).await?
                && stats.total >= count
            {
                return Ok(stats);
            }
            time::timeout_at(deadline, progress.changed())
                .await
                .map_err(|_| ProxyError::WaitTimeout {
                    route: route.to_owned(),
                    count,
                })?
                .map_err(|_| ProxyError::WorkerStopped)?;
        }
    }

    /// Reads the persisted statistics for one route.
    pub async fn route_stats(&self, route: &str) -> Result<Option<RouteStats>, ProxyError> {
        Ok(self.store.route_stats(route).await?)
    }

    /// Reads the newest comparison records for one route.
    pub async fn recent_comparisons(
        &self,
        route: &str,
        limit: usize,
    ) -> Result<Vec<StoredComparison>, ProxyError> {
        Ok(self.store.recent_comparisons(route, limit).await?)
    }
}

impl Drop for ProxyService {
    fn drop(&mut self) {
        for task in &self.background_tasks {
            task.abort();
        }
    }
}

async fn health(State(state): State<ProxyState>) -> Response<Body> {
    match state.store.ping().await {
        Ok(()) => Json(json!({"status": "ok"})).into_response(),
        Err(error) => {
            error!(%error, "health check failed");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"status": "unavailable"})),
            )
                .into_response()
        }
    }
}

async fn metrics_endpoint(State(state): State<ProxyState>) -> Response<Body> {
    let stats = match state.store.all_route_stats().await {
        Ok(stats) => stats,
        Err(error) => {
            error!(%error, "could not load metrics from SQLite");
            return (StatusCode::SERVICE_UNAVAILABLE, "metrics unavailable").into_response();
        }
    };
    let stats_by_route: HashMap<String, RouteStats> = stats
        .into_iter()
        .map(|stats| (stats.route.clone(), stats))
        .collect();
    let dropped = state.metrics.dropped_snapshot();
    let mut routes: Vec<String> = stats_by_route.keys().cloned().collect();
    routes.extend(
        dropped
            .keys()
            .filter(|route| !stats_by_route.contains_key(*route))
            .cloned(),
    );
    routes.sort();

    let mut output = String::from(
        "# HELP futago_shadow_comparisons_total Completed shadow comparisons.\n\
         # TYPE futago_shadow_comparisons_total counter\n\
         # HELP futago_shadow_matches_total Matched shadow comparisons.\n\
         # TYPE futago_shadow_matches_total counter\n\
         # HELP futago_shadow_mismatches_total Mismatched shadow comparisons.\n\
         # TYPE futago_shadow_mismatches_total counter\n\
         # HELP futago_shadow_dropped_total Mirror requests dropped by the bounded queue.\n\
         # TYPE futago_shadow_dropped_total counter\n\
         # HELP futago_shadow_consecutive_matches Current consecutive match streak.\n\
         # TYPE futago_shadow_consecutive_matches gauge\n\
         # HELP futago_shadow_ready Whether a route meets its readiness threshold.\n\
         # TYPE futago_shadow_ready gauge\n",
    );
    for route in routes {
        let label = prometheus_label(&route);
        let route_stats = stats_by_route.get(&route);
        let total = route_stats.map_or(0, |stats| stats.total);
        let matched = route_stats.map_or(0, |stats| stats.matched);
        let mismatched = route_stats.map_or(0, |stats| stats.mismatched);
        let consecutive_matches = route_stats.map_or(0, |stats| stats.consecutive_matches);
        let dropped_count = dropped
            .get(&route)
            .copied()
            .unwrap_or_else(|| route_stats.map_or(0, |stats| stats.dropped))
            .max(route_stats.map_or(0, |stats| stats.dropped));
        let ready = route_stats.is_some_and(|stats| stats.ready);
        output.push_str(&format!(
            "futago_shadow_comparisons_total{{route=\"{label}\"}} {total}\n\
             futago_shadow_matches_total{{route=\"{label}\"}} {matched}\n\
             futago_shadow_mismatches_total{{route=\"{label}\"}} {mismatched}\n\
             futago_shadow_dropped_total{{route=\"{label}\"}} {dropped_count}\n\
             futago_shadow_consecutive_matches{{route=\"{label}\"}} {consecutive_matches}\n\
             futago_shadow_ready{{route=\"{label}\"}} {}\n",
            u8::from(ready)
        ));
    }

    Response::builder()
        .status(StatusCode::OK)
        .header(
            axum::http::header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )
        .body(Body::from(output))
        .expect("valid Prometheus response")
}

fn prometheus_label(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

async fn proxy_request(State(state): State<ProxyState>, request: Request<Body>) -> Response<Body> {
    let config = state.config.borrow().clone();
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let path_and_query = request
        .uri()
        .path_and_query()
        .map_or_else(|| request.uri().path().to_owned(), ToString::to_string);
    let mode = config.mode_for(method.as_str(), &path);
    let shadow_route = if mode == RouteMode::Shadow {
        config
            .route_for(method.as_str(), &path)
            .map(|route| route.pattern.clone())
    } else {
        None
    };
    let upstream = match mode {
        RouteMode::Rust => &config.upstreams.next,
        RouteMode::Legacy | RouteMode::Shadow => &config.upstreams.legacy,
    };
    let target = format!("{}{}", upstream.trim_end_matches('/'), path_and_query);
    let (parts, body) = request.into_parts();
    let body = match to_bytes(body, usize::MAX).await {
        Ok(body) => body,
        Err(error) => {
            warn!(%error, "could not read incoming request body");
            return (StatusCode::BAD_REQUEST, "invalid request body").into_response();
        }
    };
    let mut request_headers = filter_hop_by_hop_headers(&parts.headers);
    request_headers.remove(IDENTITY_HEADER);
    if let Some(identity) = &state.identity {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        if let Some(value) = identity.header_for(&request_headers, now).await {
            request_headers.insert(IDENTITY_HEADER, value);
        }
    }
    let started = Instant::now();
    let upstream_response = match state
        .client
        .request(method.clone(), target)
        .headers(request_headers.clone())
        .body(body.clone())
        .send()
        .await
    {
        Ok(response) => response,
        Err(error) => {
            error!(%error, "upstream request failed");
            return (StatusCode::BAD_GATEWAY, "upstream request failed").into_response();
        }
    };

    let status = upstream_response.status();
    let headers = filter_hop_by_hop_headers(upstream_response.headers());
    let body = match upstream_response.bytes().await {
        Ok(body) => body,
        Err(error) => {
            error!(%error, "could not read upstream response body");
            return (StatusCode::BAD_GATEWAY, "upstream response failed").into_response();
        }
    };

    if let Some(route) = shadow_route {
        let legacy = CapturedResponse::new(
            status.as_u16(),
            captured_headers(&headers),
            body.to_vec(),
            started.elapsed(),
        );
        let shadow_request = ShadowRequest {
            route: route.clone(),
            method,
            path_and_query,
            headers: request_headers,
            body: body.to_vec(),
            legacy,
        };
        if let Err(error) = state.shadow_sender.try_send(shadow_request) {
            let request = match error {
                mpsc::error::TrySendError::Full(request)
                | mpsc::error::TrySendError::Closed(request) => request,
            };
            state.metrics.record_dropped(&route);
            warn!(
                route,
                "shadow request dropped because the bounded queue is unavailable"
            );
            drop(request);
        }
    }

    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

async fn run_shadow_worker(
    mut receiver: mpsc::Receiver<ShadowRequest>,
    config_receiver: watch::Receiver<Arc<ProxyConfig>>,
    client: Client,
    store: ComparisonStore,
    _metrics: Arc<ProxyMetrics>,
    progress: watch::Sender<u64>,
) {
    while let Some(request) = receiver.recv().await {
        let config = config_receiver.borrow().clone();
        let target = format!(
            "{}{}",
            config.upstreams.next.trim_end_matches('/'),
            request.path_and_query
        );
        let started = Instant::now();
        let next_result = time::timeout(
            Duration::from_millis(config.shadow.next_timeout_ms),
            async {
                let response = client
                    .request(request.method, target)
                    .headers(request.headers)
                    .body(request.body)
                    .send()
                    .await?;
                capture_response(response, started.elapsed()).await
            },
        )
        .await;
        let next_latency = started.elapsed();
        let outcome = match next_result {
            Ok(Ok(next)) => Differ::new(config.diff.clone())
                .expect("validated diff configuration")
                .compare(&request.legacy, &next),
            Ok(Err(error)) => upstream_failure(json!({"error": error.to_string()})),
            Err(_) => upstream_failure(json!({"error": "timeout"})),
        };
        if let Err(error) = store
            .record_comparison(
                &request.route,
                &outcome,
                request.legacy.latency.as_secs_f64() * 1_000.0,
                next_latency.as_secs_f64() * 1_000.0,
                config.shadow.ready_threshold,
            )
            .await
        {
            error!(route = request.route, %error, "could not persist shadow comparison");
            continue;
        }
        debug!(
            route = request.route,
            matched = outcome.matched,
            legacy_latency_ms = request.legacy.latency.as_secs_f64() * 1_000.0,
            next_latency_ms = next_latency.as_secs_f64() * 1_000.0,
            "shadow comparison completed"
        );
        progress.send_modify(|count| *count = count.saturating_add(1));
    }
}

async fn flush_dropped_counts(store: ComparisonStore, metrics: Arc<ProxyMetrics>) {
    let mut interval = time::interval(Duration::from_secs(1));
    loop {
        interval.tick().await;
        if let Err(error) = store.persist_dropped(&metrics.dropped_snapshot()).await {
            error!(%error, "could not persist dropped shadow counts");
        }
    }
}

async fn capture_response(
    response: reqwest::Response,
    latency: Duration,
) -> Result<CapturedResponse, reqwest::Error> {
    let status = response.status().as_u16();
    let headers = captured_headers(response.headers());
    let body = response.bytes().await?.to_vec();
    Ok(CapturedResponse::new(status, headers, body, latency))
}

fn captured_headers(headers: &HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_owned(),
                String::from_utf8_lossy(value.as_bytes()).into_owned(),
            )
        })
        .collect()
}

fn filter_hop_by_hop_headers(headers: &HeaderMap) -> HeaderMap {
    let mut connection_headers = HashSet::new();
    for value in headers.get_all(axum::http::header::CONNECTION) {
        if let Ok(value) = value.to_str() {
            connection_headers.extend(
                value
                    .split(',')
                    .filter_map(|header| HeaderName::from_bytes(header.trim().as_bytes()).ok()),
            );
        }
    }

    let mut filtered = HeaderMap::new();
    for (name, value) in headers {
        if !is_hop_by_hop(name) && !connection_headers.contains(name) {
            append_header(&mut filtered, name.clone(), value.clone());
        }
    }
    filtered
}

fn is_hop_by_hop(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "host"
    )
}

fn append_header(headers: &mut HeaderMap, name: HeaderName, value: HeaderValue) {
    headers.append(name, value);
}
