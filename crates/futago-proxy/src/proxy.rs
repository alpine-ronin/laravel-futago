use std::{
    collections::{HashMap, HashSet},
    error::Error as StdError,
    pin::Pin,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode},
    response::IntoResponse,
    routing::{any, get},
};
use futago_diff::{CapturedResponse, Differ};
use futures_util::{Stream, StreamExt, stream};
use reqwest::Client;
use serde_json::json;
use thiserror::Error;
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, watch},
    task::JoinHandle,
    time,
};
use tracing::{debug, error, warn};

use crate::{
    config::{ProxyConfig, RouteMode, is_write},
    identity::{IDENTITY_HEADER, IdentityResolver},
    store::{
        ComparisonStore, RequestCoverage, RouteStats, StoreError, StoredComparison,
        upstream_failure, upstream_failure_on,
    },
};

#[derive(Clone)]
struct ProxyState {
    config: watch::Receiver<Arc<ProxyConfig>>,
    client: Client,
    shadow_slots: Arc<Semaphore>,
    progress: watch::Sender<u64>,
    metrics: Arc<ProxyMetrics>,
    store: ComparisonStore,
    identity: Option<Arc<IdentityResolver>>,
}

type BoxError = Box<dyn StdError + Send + Sync>;
type BodyStream = Pin<Box<dyn Stream<Item = Result<Bytes, BoxError>> + Send>>;

enum Buffered {
    Complete(Bytes),
    /// The cap was exceeded: the chunks already read followed by the rest of the stream.
    Oversize(BodyStream),
}

#[derive(Default)]
struct ProxyMetrics {
    dropped: RouteCounter,
    oversize: RouteCounter,
}

#[derive(Default)]
struct RouteCounter(Mutex<HashMap<String, u64>>);

impl RouteCounter {
    fn increment(&self, route: &str) {
        let mut counts = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let count = counts.entry(route.to_owned()).or_default();
        *count = count.saturating_add(1);
    }

    fn get(&self, route: &str) -> u64 {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(route)
            .copied()
            .unwrap_or_default()
    }

    fn snapshot(&self) -> HashMap<String, u64> {
        self.0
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
    config: watch::Receiver<Arc<ProxyConfig>>,
    store: ComparisonStore,
    metrics: Arc<ProxyMetrics>,
    progress: watch::Sender<u64>,
    background_tasks: Vec<JoinHandle<()>>,
}

impl ProxyService {
    /// Starts a proxy with bounded concurrent shadow comparisons.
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
        let service_config = config.clone();
        let store = ComparisonStore::open(database_url).await?;
        let metrics = Arc::new(ProxyMetrics::default());
        let (progress, _) = watch::channel(0_u64);
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("reqwest client builds with default TLS settings");
        let drop_flusher = tokio::spawn(flush_dropped_counts(store.clone(), Arc::clone(&metrics)));
        let router = Router::new()
            .route("/_futago/health", get(health))
            .route("/_futago/metrics", get(metrics_endpoint))
            .fallback(any(proxy_request))
            .with_state(ProxyState {
                config,
                client,
                shadow_slots: Arc::new(Semaphore::new(initial_config.shadow.channel_capacity)),
                progress: progress.clone(),
                metrics: Arc::clone(&metrics),
                store: store.clone(),
                identity: identity.map(Arc::new),
            });

        Ok(Self {
            router,
            config: service_config,
            store,
            metrics,
            progress,
            background_tasks: vec![drop_flusher],
        })
    }

    /// Returns a clone of the proxy router for serving or integration testing.
    pub fn router(&self) -> Router {
        self.router.clone()
    }

    /// Returns the in-memory drop count for one route.
    #[must_use]
    pub fn dropped_for(&self, route: &str) -> u64 {
        self.metrics.dropped.get(route)
    }

    /// Returns how many requests of one route were not shadowed because a body exceeded the cap.
    #[must_use]
    pub fn oversize_for(&self, route: &str) -> u64 {
        self.metrics.oversize.get(route)
    }

    /// Waits until a route has persisted at least `count` comparisons.
    pub async fn wait_for_route_comparisons(
        &self,
        route: &str,
        count: u64,
        timeout: Duration,
    ) -> Result<RouteStats, ProxyError> {
        let mut progress = self.progress.subscribe();
        let readiness = self.config.borrow().shadow;
        let deadline = time::Instant::now() + timeout;
        loop {
            if let Some(stats) = self.store.route_stats(route, readiness).await?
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
        let readiness = self.config.borrow().shadow;
        Ok(self.store.route_stats(route, readiness).await?)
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
    let readiness = state.config.borrow().shadow;
    let stats = match state.store.all_route_stats(readiness).await {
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
    let dropped = state.metrics.dropped.snapshot();
    let oversize = state.metrics.oversize.snapshot();
    let mut routes: Vec<String> = stats_by_route
        .keys()
        .chain(dropped.keys())
        .chain(oversize.keys())
        .cloned()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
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
         # HELP futago_shadow_oversize_total Requests not shadowed because a body exceeded the cap.\n\
         # TYPE futago_shadow_oversize_total counter\n\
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
        let oversize_count = oversize.get(&route).copied().unwrap_or_default();
        let ready = route_stats.is_some_and(|stats| stats.ready);
        output.push_str(&format!(
            "futago_shadow_comparisons_total{{route=\"{label}\"}} {total}\n\
             futago_shadow_matches_total{{route=\"{label}\"}} {matched}\n\
             futago_shadow_mismatches_total{{route=\"{label}\"}} {mismatched}\n\
             futago_shadow_dropped_total{{route=\"{label}\"}} {dropped_count}\n\
             futago_shadow_oversize_total{{route=\"{label}\"}} {oversize_count}\n\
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
    let route = config
        .route_for(method.as_str(), &path)
        .map(|route| route.pattern.clone());
    let mut mode = config.mode_for(method.as_str(), &path);
    if mode == RouteMode::Rust
        && let Some(route) = &route
    {
        match state.store.auto_rollback_reason(route).await {
            Ok(Some(reason)) => {
                debug!(route, %reason, "serving legacy after automatic rollback");
                mode = RouteMode::Legacy;
            }
            Ok(None) => {}
            Err(error) => warn!(route, %error, "could not read automatic rollback state"),
        }
    }
    let shadow_route = if mode == RouteMode::Shadow {
        route.clone()
    } else {
        None
    };
    let (parts, body) = request.into_parts();
    let mut request_headers = filter_hop_by_hop_headers(&parts.headers);
    request_headers.remove(IDENTITY_HEADER);
    // Both apps build absolute URLs (pagination, redirects) from `Host`: keep the client's one.
    if let Some(host) = parts.headers.get(axum::http::header::HOST) {
        request_headers.insert(axum::http::header::HOST, host.clone());
    }
    let user_id = if let Some(identity) = &state.identity {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        if let Some(value) = identity.header_for(&request_headers, now).await {
            let user_id = identity_user_id(&value);
            request_headers.insert(IDENTITY_HEADER, value);
            user_id
        } else {
            None
        }
    } else {
        None
    };
    let coverage = RequestCoverage {
        user_id,
        representation: request_representation(&method, &request_headers),
        query_shape: query_shape(&path_and_query),
    };

    // A Rust-mode write is served by Rust alone: mirroring it to PHP would apply it twice.
    if mode == RouteMode::Rust && is_write(method.as_str()) {
        return forward(
            &state.client,
            method,
            upstream_url(&config.upstreams.next, &path_and_query),
            request_headers,
            reqwest::Body::wrap_stream(body.into_data_stream()),
        )
        .await;
    }

    if mode == RouteMode::Rust
        && let Some(route) = route
    {
        return rust_mode_request(
            &state,
            config,
            Mirror {
                route,
                method,
                path_and_query,
                headers: request_headers,
                coverage,
            },
            body,
        )
        .await;
    }

    if let Some(route) = shadow_route {
        match Arc::clone(&state.shadow_slots).try_acquire_owned() {
            Ok(permit) => {
                let mirror = Mirror {
                    route,
                    method,
                    path_and_query,
                    headers: request_headers,
                    coverage,
                };
                return shadow_request(&state, config, mirror, body, permit).await;
            }
            Err(_) => {
                state.metrics.dropped.increment(&route);
                warn!(
                    route,
                    "shadow request dropped because all comparison slots are busy"
                );
            }
        }
    }

    let upstream = match mode {
        RouteMode::Rust => &config.upstreams.next,
        RouteMode::Legacy | RouteMode::Shadow => &config.upstreams.legacy,
    };
    forward(
        &state.client,
        method,
        upstream_url(upstream, &path_and_query),
        request_headers,
        reqwest::Body::wrap_stream(body.into_data_stream()),
    )
    .await
}

struct Mirror {
    route: String,
    method: Method,
    path_and_query: String,
    headers: HeaderMap,
    coverage: RequestCoverage,
}

fn identity_user_id(header: &HeaderValue) -> Option<u64> {
    header.to_str().ok()?.split('.').nth(1)?.parse().ok()
}

fn request_representation(method: &Method, headers: &HeaderMap) -> &'static str {
    if method == Method::GET
        && headers
            .get("x-inertia")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.eq_ignore_ascii_case("true"))
    {
        "inertia"
    } else if method == Method::GET
        && headers
            .get(axum::http::header::ACCEPT)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| {
                value
                    .split(',')
                    .filter_map(|media_type| media_type.trim().split(';').next())
                    .any(|media_type| media_type.trim().eq_ignore_ascii_case("text/html"))
            })
    {
        "html"
    } else {
        "other"
    }
}

fn query_shape(path_and_query: &str) -> String {
    let Some((_, query)) = path_and_query.split_once('?') else {
        return "<none>".to_owned();
    };
    let mut keys: Vec<_> = query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| pair.split('=').next().unwrap_or_default())
        .collect();
    keys.sort_unstable();
    keys.dedup();
    if keys.is_empty() {
        "<none>".to_owned()
    } else {
        keys.join("&")
    }
}

async fn rust_mode_request(
    state: &ProxyState,
    config: Arc<ProxyConfig>,
    mirror: Mirror,
    body: Body,
) -> Response<Body> {
    let Mirror {
        route,
        method,
        path_and_query,
        headers,
        coverage,
    } = mirror;
    let legacy_target = upstream_url(&config.upstreams.legacy, &path_and_query);
    let next_target = upstream_url(&config.upstreams.next, &path_and_query);
    let request_body =
        match buffer_up_to(body.into_data_stream(), config.shadow.max_body_bytes).await {
            Ok(Buffered::Complete(body)) => body,
            Ok(Buffered::Oversize(stream)) => {
                state.metrics.oversize.increment(&route);
                debug!(
                    route,
                    "Rust-mode request body over the buffer cap; serving legacy"
                );
                return forward(
                    &state.client,
                    method,
                    legacy_target,
                    headers,
                    reqwest::Body::wrap_stream(stream),
                )
                .await;
            }
            Err(error) => {
                warn!(%error, "could not read incoming request body");
                return (StatusCode::BAD_REQUEST, "invalid request body").into_response();
            }
        };

    let permit = match Arc::clone(&state.shadow_slots).try_acquire_owned() {
        Ok(permit) => Some(permit),
        Err(_) => {
            state.metrics.dropped.increment(&route);
            warn!(
                route,
                "reverse shadow request dropped because all comparison slots are busy"
            );
            None
        }
    };
    let started = Instant::now();
    let legacy = permit.as_ref().map(|_| {
        tokio::spawn(send_next(
            state.client.clone(),
            method.clone(),
            legacy_target.clone(),
            headers.clone(),
            request_body.clone(),
            Duration::from_millis(config.shadow.next_timeout_ms),
            started,
        ))
    });
    let (next_result, next_latency) = send_next(
        state.client.clone(),
        method.clone(),
        next_target,
        headers.clone(),
        request_body.clone(),
        Duration::from_millis(config.shadow.next_timeout_ms),
        started,
    )
    .await;
    let status = next_result.as_ref().ok().map(|response| response.status);
    let error = next_result.as_ref().err().map(String::as_str);
    let rollback_reason = match state
        .store
        .record_rust_result(&route, status, error, config.shadow)
        .await
    {
        Ok(reason) => reason,
        Err(error) => {
            error!(route, %error, "could not record Rust upstream health");
            None
        }
    };
    let use_legacy = rollback_reason.is_some() || next_result.is_err();

    if use_legacy {
        if let (Some(legacy), Some(permit)) = (legacy, permit) {
            let (legacy_result, legacy_latency) = legacy
                .await
                .unwrap_or_else(|error| (Err(error.to_string()), Duration::ZERO));
            let client_response = legacy_result
                .as_ref()
                .map(|response| response_from_captured(response.clone()))
                .unwrap_or_else(|_| response_from_next(next_result.clone()));
            tokio::spawn(finish_reverse_comparison(
                ComparisonTask {
                    store: state.store.clone(),
                    progress: state.progress.clone(),
                    config,
                    route,
                    coverage,
                    _permit: permit,
                },
                legacy_result,
                legacy_latency,
                next_result,
                next_latency,
            ));
            return client_response;
        }
        return forward(
            &state.client,
            method,
            legacy_target,
            headers,
            reqwest::Body::from(request_body),
        )
        .await;
    }

    if let (Some(legacy), Some(permit)) = (legacy, permit) {
        let store = state.store.clone();
        let progress = state.progress.clone();
        let next_for_comparison = next_result.clone();
        tokio::spawn(async move {
            let (legacy_result, legacy_latency) = legacy
                .await
                .unwrap_or_else(|error| (Err(error.to_string()), Duration::ZERO));
            finish_reverse_comparison(
                ComparisonTask {
                    store,
                    progress,
                    config,
                    route,
                    coverage,
                    _permit: permit,
                },
                legacy_result,
                legacy_latency,
                next_for_comparison,
                next_latency,
            )
            .await;
        });
    }
    response_from_next(next_result)
}

fn response_from_next(result: Result<CapturedResponse, String>) -> Response<Body> {
    match result {
        Ok(response) => response_from_captured(response),
        Err(error) => {
            error!(%error, "Rust upstream request failed");
            (StatusCode::BAD_GATEWAY, "Rust upstream request failed").into_response()
        }
    }
}

fn response_from_captured(response: CapturedResponse) -> Response<Body> {
    let status = StatusCode::from_u16(response.status).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut headers = HeaderMap::new();
    for (name, value) in response.headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_bytes(value.as_bytes()),
        ) {
            append_header(&mut headers, name, value);
        }
    }
    client_response(
        status,
        filter_hop_by_hop_headers(&headers),
        Body::from(response.body),
    )
}

/// Sends the request to PHP and Rust at the same time and answers with PHP's response; the
/// comparison finishes in the background while it holds `permit`.
async fn shadow_request(
    state: &ProxyState,
    config: Arc<ProxyConfig>,
    mirror: Mirror,
    body: Body,
    permit: OwnedSemaphorePermit,
) -> Response<Body> {
    let coverage = mirror.coverage.clone();
    let legacy_target = upstream_url(&config.upstreams.legacy, &mirror.path_and_query);
    let limit = config.shadow.max_body_bytes;
    let request_body = match buffer_up_to(body.into_data_stream(), limit).await {
        Ok(Buffered::Complete(body)) => body,
        Ok(Buffered::Oversize(stream)) => {
            drop(permit);
            state.metrics.oversize.increment(&mirror.route);
            debug!(route = mirror.route, "request body over the shadow cap");
            return forward(
                &state.client,
                mirror.method,
                legacy_target,
                mirror.headers,
                reqwest::Body::wrap_stream(stream),
            )
            .await;
        }
        Err(error) => {
            warn!(%error, "could not read incoming request body");
            return (StatusCode::BAD_REQUEST, "invalid request body").into_response();
        }
    };

    let started = Instant::now();
    let next = tokio::spawn(send_next(
        state.client.clone(),
        mirror.method.clone(),
        upstream_url(&config.upstreams.next, &mirror.path_and_query),
        mirror.headers.clone(),
        request_body.clone(),
        Duration::from_millis(config.shadow.next_timeout_ms),
        started,
    ));
    let legacy = match state
        .client
        .request(mirror.method, legacy_target)
        .headers(mirror.headers)
        .body(request_body)
        .send()
        .await
    {
        Ok(response) => response,
        Err(error) => {
            next.abort();
            error!(%error, "upstream request failed");
            return (StatusCode::BAD_GATEWAY, "upstream request failed").into_response();
        }
    };
    let status = legacy.status();
    let headers = filter_hop_by_hop_headers(legacy.headers());
    let legacy_body = match buffer_up_to(Box::pin(legacy.bytes_stream()), limit).await {
        Ok(Buffered::Complete(body)) => body,
        Ok(Buffered::Oversize(stream)) => {
            next.abort();
            state.metrics.oversize.increment(&mirror.route);
            debug!(
                route = mirror.route,
                "legacy response body over the shadow cap"
            );
            return client_response(status, headers, Body::from_stream(stream));
        }
        Err(error) => {
            next.abort();
            error!(%error, "could not read upstream response body");
            return (StatusCode::BAD_GATEWAY, "upstream response failed").into_response();
        }
    };

    let legacy = CapturedResponse::new(
        status.as_u16(),
        captured_headers(&headers),
        legacy_body.to_vec(),
        started.elapsed(),
    );
    tokio::spawn(finish_comparison(
        ComparisonTask {
            store: state.store.clone(),
            progress: state.progress.clone(),
            config,
            route: mirror.route,
            coverage,
            _permit: permit,
        },
        legacy,
        next,
    ));
    client_response(status, headers, Body::from(legacy_body))
}

type NextResult = (Result<CapturedResponse, String>, Duration);

struct ComparisonTask {
    store: ComparisonStore,
    progress: watch::Sender<u64>,
    config: Arc<ProxyConfig>,
    route: String,
    coverage: RequestCoverage,
    _permit: OwnedSemaphorePermit,
}

async fn send_next(
    client: Client,
    method: Method,
    target: String,
    headers: HeaderMap,
    body: Bytes,
    timeout: Duration,
    started: Instant,
) -> NextResult {
    let result = time::timeout(timeout, async {
        let response = client
            .request(method, target)
            .headers(headers)
            .body(body)
            .send()
            .await?;
        capture_response(response, started.elapsed()).await
    })
    .await;
    let result = match result {
        Ok(Ok(next)) => Ok(next),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err("timeout".to_owned()),
    };
    (result, started.elapsed())
}

async fn finish_comparison(
    task: ComparisonTask,
    legacy: CapturedResponse,
    next: JoinHandle<NextResult>,
) {
    let ComparisonTask {
        store,
        progress,
        config,
        route,
        coverage,
        _permit: _,
    } = task;
    let (next_result, next_latency) = next
        .await
        .unwrap_or_else(|error| (Err(error.to_string()), Duration::ZERO));
    let outcome = match next_result {
        Ok(next) => Differ::new(config.diff.clone())
            .expect("validated diff configuration")
            .compare(&legacy, &next),
        Err(error) => upstream_failure(json!({ "error": error })),
    };
    let legacy_latency_ms = legacy.latency.as_secs_f64() * 1_000.0;
    let next_latency_ms = next_latency.as_secs_f64() * 1_000.0;
    persist_comparison(
        store,
        progress,
        route,
        outcome,
        legacy_latency_ms,
        next_latency_ms,
        coverage,
    )
    .await;
}

async fn finish_reverse_comparison(
    task: ComparisonTask,
    legacy: Result<CapturedResponse, String>,
    legacy_latency: Duration,
    next: Result<CapturedResponse, String>,
    next_latency: Duration,
) {
    let ComparisonTask {
        store,
        progress,
        config,
        route,
        coverage,
        _permit: _,
    } = task;
    let outcome = match (&legacy, &next) {
        (Ok(legacy), Ok(next)) => Differ::new(config.diff.clone())
            .expect("validated diff configuration")
            .compare(legacy, next),
        (Ok(_), Err(error)) => upstream_failure(json!({ "error": error })),
        (Err(error), _) => upstream_failure_on("legacy", json!({ "error": error })),
    };
    persist_comparison(
        store,
        progress,
        route,
        outcome,
        legacy_latency.as_secs_f64() * 1_000.0,
        next_latency.as_secs_f64() * 1_000.0,
        coverage,
    )
    .await;
}

async fn persist_comparison(
    store: ComparisonStore,
    progress: watch::Sender<u64>,
    route: String,
    outcome: futago_diff::DiffOutcome,
    legacy_latency_ms: f64,
    next_latency_ms: f64,
    coverage: RequestCoverage,
) {
    if let Err(error) = store
        .record_comparison(
            &route,
            &outcome,
            legacy_latency_ms,
            next_latency_ms,
            &coverage,
        )
        .await
    {
        error!(route, %error, "could not persist shadow comparison");
        return;
    }
    debug!(
        route,
        matched = outcome.matched,
        legacy_latency_ms,
        next_latency_ms,
        "shadow comparison completed"
    );
    progress.send_modify(|count| *count = count.saturating_add(1));
}

async fn forward(
    client: &Client,
    method: Method,
    target: String,
    headers: HeaderMap,
    body: reqwest::Body,
) -> Response<Body> {
    match client
        .request(method, target)
        .headers(headers)
        .body(body)
        .send()
        .await
    {
        Ok(response) => {
            let status = response.status();
            let headers = filter_hop_by_hop_headers(response.headers());
            client_response(status, headers, Body::from_stream(response.bytes_stream()))
        }
        Err(error) => {
            error!(%error, "upstream request failed");
            (StatusCode::BAD_GATEWAY, "upstream request failed").into_response()
        }
    }
}

fn client_response(status: StatusCode, headers: HeaderMap, body: Body) -> Response<Body> {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

fn upstream_url(base: &str, path_and_query: &str) -> String {
    format!("{}{}", base.trim_end_matches('/'), path_and_query)
}

async fn buffer_up_to<S, E>(mut body: S, limit: usize) -> Result<Buffered, E>
where
    S: Stream<Item = Result<Bytes, E>> + Send + Unpin + 'static,
    E: Into<BoxError> + 'static,
{
    let mut chunks = Vec::new();
    let mut size = 0_usize;
    while let Some(chunk) = body.next().await {
        let chunk = chunk?;
        size = size.saturating_add(chunk.len());
        chunks.push(chunk);
        if size > limit {
            let read = stream::iter(chunks.into_iter().map(Ok));
            let rest = body.map(|chunk| chunk.map_err(Into::into));
            return Ok(Buffered::Oversize(Box::pin(read.chain(rest))));
        }
    }
    Ok(Buffered::Complete(match chunks.len() {
        0 => Bytes::new(),
        1 => chunks.remove(0),
        _ => Bytes::from(chunks.concat()),
    }))
}

async fn flush_dropped_counts(store: ComparisonStore, metrics: Arc<ProxyMetrics>) {
    let mut interval = time::interval(Duration::from_secs(1));
    loop {
        interval.tick().await;
        if let Err(error) = store.persist_dropped(&metrics.dropped.snapshot()).await {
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

#[cfg(test)]
mod coverage_tests {
    use axum::http::{HeaderMap, HeaderValue, Method};

    use super::{query_shape, request_representation};

    #[test]
    fn request_coverage_requires_real_html_or_inertia_gets() {
        let mut headers = HeaderMap::new();
        headers.insert("accept", HeaderValue::from_static("text/html, */*;q=0.8"));
        assert_eq!(request_representation(&Method::GET, &headers), "html");
        assert_eq!(request_representation(&Method::HEAD, &headers), "other");

        headers.insert("accept", HeaderValue::from_static("application/json"));
        assert_eq!(request_representation(&Method::GET, &headers), "other");
        headers.insert("x-inertia", HeaderValue::from_static("true"));
        assert_eq!(request_representation(&Method::GET, &headers), "inertia");
        assert_eq!(request_representation(&Method::HEAD, &headers), "other");
    }

    #[test]
    fn query_shapes_include_parameter_names_but_not_values() {
        assert_eq!(query_shape("/contacts?search=one&page=2"), "page&search");
        assert_eq!(query_shape("/contacts?page=9&search=other"), "page&search");
        assert_ne!(
            query_shape("/contacts?search=one"),
            query_shape("/contacts?page=1")
        );
        assert_eq!(query_shape("/contacts"), "<none>");
    }
}
