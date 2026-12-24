use std::{
    collections::HashMap,
    str::FromStr,
    time::{SystemTime, UNIX_EPOCH},
};

use futago_diff::{BodyKind, DiffOutcome, Difference};
use serde_json::Value;
use sqlx::{
    Row,
    sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions, SqliteRow},
};
use thiserror::Error;

use crate::config::ShadowConfig;

/// SQLite comparison database errors.
#[derive(Debug, Error)]
pub enum StoreError {
    /// The SQLite database URL could not be parsed.
    #[error("invalid SQLite database URL `{url}`: {reason}")]
    InvalidDatabaseUrl { url: String, reason: String },
    /// SQLite operation failed.
    #[error("SQLite operation failed: {0}")]
    Sqlx(#[from] sqlx::Error),
    /// A comparison result could not be encoded or decoded as JSON.
    #[error("could not serialize comparison data: {0}")]
    Json(#[from] serde_json::Error),
    /// A requested comparison limit is too large for SQLite.
    #[error("comparison limit exceeds SQLite's integer range")]
    InvalidLimit,
}

/// One route's persisted comparison counters and current readiness state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteStats {
    /// Route pattern used to group comparisons.
    pub route: String,
    /// Total comparisons completed.
    pub total: u64,
    /// Comparisons with no differences.
    pub matched: u64,
    /// Comparisons with one or more differences or an upstream failure.
    pub mismatched: u64,
    /// Current consecutive-match streak.
    pub consecutive_matches: u64,
    /// Mirror requests dropped because the bounded queue was full or closed.
    pub dropped: u64,
    /// Whether the current matching streak meets all configured coverage requirements.
    pub ready: bool,
    /// Current readiness blockers, or a confirmation that coverage requirements are met.
    pub readiness_reason: String,
    /// Reason an automatic Rust-to-legacy rollback was activated, if any.
    pub rollback_reason: Option<String>,
}

#[derive(Debug, Clone)]
/// Coverage metadata associated with a comparison request.
pub struct RequestCoverage {
    /// Signed identity user ID, when the request was authenticated.
    pub user_id: Option<u64>,
    /// Request representation, such as `html`, `inertia`, or `other`.
    pub representation: &'static str,
    /// Sorted query parameter names, without their values.
    pub query_shape: String,
}

/// A stored diff result, ordered newest-first by the query API.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredComparison {
    /// SQLite row identifier.
    pub id: i64,
    /// Route pattern used to group the request.
    pub route: String,
    /// Unix timestamp in milliseconds.
    pub recorded_at_ms: i64,
    /// Diff outcome and body classification.
    pub outcome: DiffOutcome,
    /// Legacy upstream latency in milliseconds.
    pub legacy_latency_ms: f64,
    /// Next upstream latency in milliseconds.
    pub next_latency_ms: f64,
}

/// Nearest-rank latency percentiles for one route, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LatencyPercentiles {
    /// Median legacy upstream latency.
    pub legacy_p50_ms: f64,
    /// 95th percentile legacy upstream latency.
    pub legacy_p95_ms: f64,
    /// Median Laravel Rust upstream latency.
    pub next_p50_ms: f64,
    /// 95th percentile Laravel Rust upstream latency.
    pub next_p95_ms: f64,
}

/// Async access to the proxy's local SQLite comparison store.
#[derive(Clone)]
pub struct ComparisonStore {
    pool: SqlitePool,
}

impl ComparisonStore {
    /// Opens a SQLite database and creates the proxy tables if needed.
    pub async fn open(url: &str) -> Result<Self, StoreError> {
        let options = SqliteConnectOptions::from_str(url)
            .map_err(|error| StoreError::InvalidDatabaseUrl {
                url: url.to_owned(),
                reason: error.to_string(),
            })?
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS comparisons (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                route TEXT NOT NULL,
                recorded_at_ms INTEGER NOT NULL,
                matched INTEGER NOT NULL,
                differences_json TEXT NOT NULL,
                body_kind TEXT NOT NULL,
                user_id TEXT,
                representation TEXT NOT NULL DEFAULT 'other',
                query_shape TEXT NOT NULL DEFAULT '',
                legacy_latency_ms REAL NOT NULL,
                next_latency_ms REAL NOT NULL
            )",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS comparisons_route_id ON comparisons(route, id DESC)",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS route_stats (
                route TEXT PRIMARY KEY,
                total INTEGER NOT NULL DEFAULT 0,
                matched INTEGER NOT NULL DEFAULT 0,
                mismatched INTEGER NOT NULL DEFAULT 0,
                consecutive_matches INTEGER NOT NULL DEFAULT 0,
                dropped INTEGER NOT NULL DEFAULT 0,
                ready INTEGER NOT NULL DEFAULT 0,
                rollback_reason TEXT
            )",
        )
        .execute(&pool)
        .await?;
        ensure_column(&pool, "comparisons", "user_id", "TEXT").await?;
        ensure_column(
            &pool,
            "comparisons",
            "representation",
            "TEXT NOT NULL DEFAULT 'other'",
        )
        .await?;
        ensure_column(
            &pool,
            "comparisons",
            "query_shape",
            "TEXT NOT NULL DEFAULT ''",
        )
        .await?;
        ensure_column(&pool, "route_stats", "rollback_reason", "TEXT").await?;
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS rust_health (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                route TEXT NOT NULL,
                recorded_at_ms INTEGER NOT NULL,
                failed INTEGER NOT NULL,
                status_code INTEGER,
                error TEXT
            )",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS rust_health_route_id ON rust_health(route, id DESC)",
        )
        .execute(&pool)
        .await?;

        Ok(Self { pool })
    }

    /// Checks that SQLite can execute a simple query.
    pub async fn ping(&self) -> Result<(), StoreError> {
        sqlx::query_scalar::<_, i64>("SELECT 1")
            .fetch_one(&self.pool)
            .await?;
        Ok(())
    }

    pub(crate) async fn record_rust_result(
        &self,
        route: &str,
        status: Option<u16>,
        error: Option<&str>,
        config: ShadowConfig,
    ) -> Result<Option<String>, StoreError> {
        let failed = status.is_none_or(|status| status >= 500);
        let recorded_at_ms = current_time_ms();
        let window = i64::try_from(config.rollback_window_requests).unwrap_or(i64::MAX);
        let mut transaction = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO rust_health (route, recorded_at_ms, failed, status_code, error)
            VALUES (?1, ?2, ?3, ?4, ?5)",
        )
        .bind(route)
        .bind(recorded_at_ms)
        .bind(i64::from(failed))
        .bind(status.map(i64::from))
        .bind(error)
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "DELETE FROM rust_health WHERE route = ?1 AND id NOT IN (
                SELECT id FROM rust_health WHERE route = ?1 ORDER BY id DESC LIMIT ?2
            )",
        )
        .bind(route)
        .bind(window)
        .execute(&mut *transaction)
        .await?;
        let samples = sqlx::query("SELECT failed FROM rust_health WHERE route = ?1")
            .bind(route)
            .fetch_all(&mut *transaction)
            .await?;
        let failures = samples
            .iter()
            .filter_map(|row| row.try_get::<i64, _>("failed").ok())
            .filter(|failed| *failed != 0)
            .count();
        let sample_count = samples.len();
        let min_samples = usize::try_from(config.rollback_min_requests).unwrap_or(usize::MAX);
        let error_rate = u128::try_from(failures).unwrap_or(u128::MAX) * 100
            / u128::try_from(sample_count.max(1)).unwrap_or(u128::MAX);
        let rollback_reason = (sample_count >= min_samples
            && error_rate >= u128::from(config.rollback_error_rate_percent))
        .then(|| {
            format!(
                "Rust error rate {failures}/{sample_count} ({error_rate}%) reached the {}% threshold over the latest {} requests",
                config.rollback_error_rate_percent, config.rollback_window_requests
            )
        });
        if let Some(reason) = &rollback_reason {
            sqlx::query(
                "INSERT INTO route_stats (route, rollback_reason) VALUES (?1, ?2)
                ON CONFLICT(route) DO UPDATE SET
                    rollback_reason = COALESCE(route_stats.rollback_reason, excluded.rollback_reason)",
            )
            .bind(route)
            .bind(reason)
            .execute(&mut *transaction)
            .await?;
        }
        let existing_reason = sqlx::query_scalar::<_, Option<String>>(
            "SELECT rollback_reason FROM route_stats WHERE route = ?1",
        )
        .bind(route)
        .fetch_optional(&mut *transaction)
        .await?
        .flatten();
        transaction.commit().await?;
        Ok(existing_reason)
    }

    /// Clears a route's automatic rollback and its recent Rust health samples.
    pub async fn clear_auto_rollback(&self, route: &str) -> Result<(), StoreError> {
        sqlx::query("UPDATE route_stats SET rollback_reason = NULL WHERE route = ?1")
            .bind(route)
            .execute(&self.pool)
            .await?;
        sqlx::query("DELETE FROM rust_health WHERE route = ?1")
            .bind(route)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Reads the persisted reason a route was automatically rolled back.
    pub async fn auto_rollback_reason(&self, route: &str) -> Result<Option<String>, StoreError> {
        Ok(sqlx::query_scalar::<_, Option<String>>(
            "SELECT rollback_reason FROM route_stats WHERE route = ?1",
        )
        .bind(route)
        .fetch_optional(&self.pool)
        .await?
        .flatten())
    }

    /// Persists a comparison result and updates its route counters.
    pub async fn record_comparison(
        &self,
        route: &str,
        outcome: &DiffOutcome,
        legacy_latency_ms: f64,
        next_latency_ms: f64,
        coverage: &RequestCoverage,
    ) -> Result<(), StoreError> {
        let recorded_at_ms = current_time_ms();
        self.record_comparison_at(
            route,
            outcome,
            legacy_latency_ms,
            next_latency_ms,
            coverage,
            recorded_at_ms,
        )
        .await
    }

    async fn record_comparison_at(
        &self,
        route: &str,
        outcome: &DiffOutcome,
        legacy_latency_ms: f64,
        next_latency_ms: f64,
        coverage: &RequestCoverage,
        recorded_at_ms: i64,
    ) -> Result<(), StoreError> {
        let differences = serde_json::to_string(&outcome.differences)?;
        let body_kind = serde_json::to_string(&outcome.body_kind)?;
        let mut transaction = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO comparisons (
                route, recorded_at_ms, matched, differences_json, body_kind,
                user_id, representation, query_shape,
                legacy_latency_ms, next_latency_ms
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )
        .bind(route)
        .bind(recorded_at_ms)
        .bind(i64::from(outcome.matched))
        .bind(differences)
        .bind(body_kind)
        .bind(coverage.user_id.map(|user_id| user_id.to_string()))
        .bind(coverage.representation)
        .bind(&coverage.query_shape)
        .bind(legacy_latency_ms)
        .bind(next_latency_ms)
        .execute(&mut *transaction)
        .await?;
        // The streak is computed from the stored row in the same statement, so concurrent
        // comparisons cannot overwrite each other's increments.
        sqlx::query(
            "INSERT INTO route_stats (
                route, total, matched, mismatched, consecutive_matches, ready
            ) VALUES (?1, 1, ?2, 1 - ?2, ?2, 0)
            ON CONFLICT(route) DO UPDATE SET
                total = total + 1,
                matched = matched + excluded.matched,
                mismatched = mismatched + excluded.mismatched,
                consecutive_matches = CASE WHEN excluded.matched = 1
                    THEN consecutive_matches + 1 ELSE 0 END,
                ready = 0",
        )
        .bind(route)
        .bind(i64::from(outcome.matched))
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    pub(crate) async fn persist_dropped(
        &self,
        dropped_by_route: &HashMap<String, u64>,
    ) -> Result<(), StoreError> {
        for (route, dropped) in dropped_by_route {
            sqlx::query(
                "INSERT INTO route_stats (route, dropped) VALUES (?1, ?2)
                ON CONFLICT(route) DO UPDATE SET dropped = excluded.dropped",
            )
            .bind(route)
            .bind(i64::try_from(*dropped).unwrap_or(i64::MAX))
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Reads persisted statistics for a route using the current coverage thresholds.
    pub async fn route_stats(
        &self,
        route: &str,
        config: ShadowConfig,
    ) -> Result<Option<RouteStats>, StoreError> {
        let row = sqlx::query(
            "SELECT route, total, matched, mismatched, consecutive_matches, dropped, ready,
                rollback_reason
            FROM route_stats WHERE route = ?1",
        )
        .bind(route)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let mut stats = route_stats_from_row(row)?;
        self.update_readiness(&mut stats, config).await?;
        Ok(Some(stats))
    }

    /// Reads persisted statistics for all routes using the current coverage thresholds.
    pub async fn all_route_stats(
        &self,
        config: ShadowConfig,
    ) -> Result<Vec<RouteStats>, StoreError> {
        let rows = sqlx::query(
            "SELECT route, total, matched, mismatched, consecutive_matches, dropped, ready,
                rollback_reason
            FROM route_stats ORDER BY route",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut stats = Vec::with_capacity(rows.len());
        for row in rows {
            let mut route_stats = route_stats_from_row(row)?;
            self.update_readiness(&mut route_stats, config).await?;
            stats.push(route_stats);
        }
        Ok(stats)
    }

    async fn update_readiness(
        &self,
        stats: &mut RouteStats,
        config: ShadowConfig,
    ) -> Result<(), StoreError> {
        let row = sqlx::query(
            "SELECT
                COUNT(DISTINCT user_id) AS users,
                MAX(CASE WHEN representation = 'html' THEN 1 ELSE 0 END) AS has_html,
                MAX(CASE WHEN representation = 'inertia' THEN 1 ELSE 0 END) AS has_inertia,
                COUNT(DISTINCT query_shape) AS query_shapes,
                MIN(recorded_at_ms) AS first_at_ms,
                MAX(recorded_at_ms) AS last_at_ms
            FROM comparisons
            WHERE route = ?1 AND matched = 1
                AND id > COALESCE((
                    SELECT MAX(id) FROM comparisons WHERE route = ?1 AND matched = 0
                ), 0)",
        )
        .bind(&stats.route)
        .fetch_one(&self.pool)
        .await?;
        let users = as_u64(row.try_get("users")?);
        let has_html = row
            .try_get::<Option<i64>, _>("has_html")?
            .unwrap_or_default()
            != 0;
        let has_inertia = row
            .try_get::<Option<i64>, _>("has_inertia")?
            .unwrap_or_default()
            != 0;
        let query_shapes = as_u64(row.try_get("query_shapes")?);
        let first_at_ms = row.try_get::<Option<i64>, _>("first_at_ms")?;
        let last_at_ms = row.try_get::<Option<i64>, _>("last_at_ms")?;
        let window_ms = first_at_ms
            .zip(last_at_ms)
            .map_or(0, |(first, last)| last.saturating_sub(first));
        let required_window_ms = config
            .ready_min_window_seconds
            .saturating_mul(1_000)
            .min(i64::MAX as u64) as i64;

        let mut blockers = Vec::new();
        if stats.consecutive_matches < config.ready_threshold {
            blockers.push(format!(
                "matches {}/{}",
                stats.consecutive_matches, config.ready_threshold
            ));
        }
        if users < config.ready_min_users {
            blockers.push(format!("users {users}/{}", config.ready_min_users));
        }
        if !has_html {
            blockers.push("missing HTML".to_owned());
        }
        if !has_inertia {
            blockers.push("missing Inertia".to_owned());
        }
        if query_shapes < config.ready_min_query_shapes {
            blockers.push(format!(
                "query shapes {query_shapes}/{}",
                config.ready_min_query_shapes
            ));
        }
        if window_ms < required_window_ms {
            blockers.push(format!(
                "time window {:.1}/{:.1}s",
                window_ms as f64 / 1_000.0,
                config.ready_min_window_seconds
            ));
        }
        stats.ready = blockers.is_empty();
        stats.readiness_reason = if stats.ready {
            "coverage requirements met".to_owned()
        } else {
            blockers.join(", ")
        };
        Ok(())
    }

    /// Calculates nearest-rank p50 and p95 latency from all comparisons for a route.
    pub async fn latency_percentiles(
        &self,
        route: &str,
    ) -> Result<Option<LatencyPercentiles>, StoreError> {
        let rows = sqlx::query(
            "SELECT legacy_latency_ms, next_latency_ms FROM comparisons WHERE route = ?1",
        )
        .bind(route)
        .fetch_all(&self.pool)
        .await?;
        if rows.is_empty() {
            return Ok(None);
        }

        let mut legacy = Vec::with_capacity(rows.len());
        let mut next = Vec::with_capacity(rows.len());
        for row in rows {
            legacy.push(row.try_get("legacy_latency_ms")?);
            next.push(row.try_get("next_latency_ms")?);
        }

        Ok(Some(LatencyPercentiles {
            legacy_p50_ms: nearest_rank_percentile(&mut legacy, 0.50),
            legacy_p95_ms: nearest_rank_percentile(&mut legacy, 0.95),
            next_p50_ms: nearest_rank_percentile(&mut next, 0.50),
            next_p95_ms: nearest_rank_percentile(&mut next, 0.95),
        }))
    }

    /// Reads the newest diff results for a route.
    pub async fn recent_comparisons(
        &self,
        route: &str,
        limit: usize,
    ) -> Result<Vec<StoredComparison>, StoreError> {
        let limit = i64::try_from(limit).map_err(|_| StoreError::InvalidLimit)?;
        let rows = sqlx::query(
            "SELECT id, route, recorded_at_ms, matched, differences_json, body_kind,
                legacy_latency_ms, next_latency_ms
            FROM comparisons WHERE route = ?1 ORDER BY id DESC LIMIT ?2",
        )
        .bind(route)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                let matched = row.try_get::<i64, _>("matched")? != 0;
                let differences_json: String = row.try_get("differences_json")?;
                let body_kind_json: String = row.try_get("body_kind")?;
                Ok(StoredComparison {
                    id: row.try_get("id")?,
                    route: row.try_get("route")?,
                    recorded_at_ms: row.try_get("recorded_at_ms")?,
                    outcome: DiffOutcome {
                        matched,
                        differences: serde_json::from_str(&differences_json)?,
                        body_kind: serde_json::from_str(&body_kind_json)?,
                    },
                    legacy_latency_ms: row.try_get("legacy_latency_ms")?,
                    next_latency_ms: row.try_get("next_latency_ms")?,
                })
            })
            .collect()
    }
}

/// Takes `&'static str` names: they are interpolated into the SQL, so they must not come from input.
async fn ensure_column(
    pool: &SqlitePool,
    table: &'static str,
    column: &'static str,
    definition: &'static str,
) -> Result<(), StoreError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!("PRAGMA table_info({table})")))
        .fetch_all(pool)
        .await?;
    let exists = rows.iter().any(|row| {
        row.try_get::<String, _>("name")
            .is_ok_and(|name| name == column)
    });
    if !exists {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE {table} ADD COLUMN {column} {definition}"
        )))
        .execute(pool)
        .await?;
    }
    Ok(())
}

fn current_time_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(i64::MAX)
}

fn nearest_rank_percentile(values: &mut [f64], percentile: f64) -> f64 {
    values.sort_by(f64::total_cmp);
    let rank = (values.len() as f64 * percentile).ceil() as usize;
    values[rank.saturating_sub(1)]
}

fn as_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or_default()
}

fn route_stats_from_row(row: SqliteRow) -> Result<RouteStats, StoreError> {
    Ok(RouteStats {
        route: row.try_get("route")?,
        total: as_u64(row.try_get("total")?),
        matched: as_u64(row.try_get("matched")?),
        mismatched: as_u64(row.try_get("mismatched")?),
        consecutive_matches: as_u64(row.try_get("consecutive_matches")?),
        dropped: as_u64(row.try_get("dropped")?),
        ready: false,
        readiness_reason: String::new(),
        rollback_reason: row.try_get("rollback_reason")?,
    })
}

pub(crate) fn upstream_failure(error: impl Into<Value>) -> DiffOutcome {
    upstream_failure_on("next", error)
}

pub(crate) fn upstream_failure_on(upstream: &str, error: impl Into<Value>) -> DiffOutcome {
    DiffOutcome {
        matched: false,
        differences: vec![Difference {
            path: format!("upstream:{upstream}"),
            legacy: None,
            next: Some(error.into()),
        }],
        body_kind: BodyKind::Empty,
    }
}

#[cfg(test)]
mod tests {
    use futago_diff::{BodyKind, DiffOutcome};
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    use crate::config::ShadowConfig;

    use super::{ComparisonStore, RequestCoverage};

    fn coverage(
        user_id: Option<u64>,
        representation: &'static str,
        query_shape: &str,
    ) -> RequestCoverage {
        RequestCoverage {
            user_id,
            representation,
            query_shape: query_shape.to_owned(),
        }
    }

    fn outcome(matched: bool) -> DiffOutcome {
        DiffOutcome {
            matched,
            differences: Vec::new(),
            body_kind: BodyKind::Empty,
        }
    }

    #[tokio::test]
    async fn streak_counts_consecutive_matches_and_resets_on_a_mismatch() {
        let store = ComparisonStore::open("sqlite::memory:")
            .await
            .expect("open in-memory store");
        let mut streaks = Vec::new();
        for matched in [true, true, false, true] {
            store
                .record_comparison(
                    "GET /",
                    &outcome(matched),
                    1.0,
                    1.0,
                    &coverage(None, "other", ""),
                )
                .await
                .expect("record comparison");
            let stats = store
                .route_stats("GET /", ShadowConfig::default())
                .await
                .expect("query stats")
                .expect("route has stats");
            streaks.push((stats.consecutive_matches, stats.ready));
        }

        assert_eq!(streaks, [(1, false), (2, false), (0, false), (1, false)]);
        let stats = store
            .route_stats("GET /", ShadowConfig::default())
            .await
            .unwrap()
            .unwrap();
        assert_eq!((stats.total, stats.matched, stats.mismatched), (4, 3, 1));
    }

    #[tokio::test]
    async fn readiness_uses_streak_coverage_and_current_thresholds() {
        let store = ComparisonStore::open("sqlite::memory:")
            .await
            .expect("open in-memory store");
        let config = ShadowConfig {
            ready_threshold: 3,
            ready_min_users: 2,
            ready_min_query_shapes: 2,
            ready_min_window_seconds: 60,
            ..ShadowConfig::default()
        };
        for (timestamp, coverage) in [
            (0, coverage(Some(1), "html", "<none>")),
            (30_000, coverage(Some(2), "html", "filter")),
            (60_000, coverage(Some(2), "inertia", "filter")),
        ] {
            store
                .record_comparison_at("GET /", &outcome(true), 1.0, 1.0, &coverage, timestamp)
                .await
                .expect("record comparison with coverage");
        }

        let stats = store
            .route_stats("GET /", config)
            .await
            .expect("query readiness")
            .expect("route has stats");
        assert!(stats.ready);
        assert_eq!(stats.readiness_reason, "coverage requirements met");

        let stricter = ShadowConfig {
            ready_threshold: 4,
            ..config
        };
        let stats = store
            .route_stats("GET /", stricter)
            .await
            .expect("recompute readiness")
            .expect("route has stats");
        assert!(!stats.ready);
        assert!(stats.readiness_reason.contains("matches 3/4"));
    }

    #[tokio::test]
    async fn rust_error_rate_persists_rollback_until_manually_cleared() {
        let store = ComparisonStore::open("sqlite::memory:")
            .await
            .expect("open in-memory store");
        let config = ShadowConfig {
            rollback_window_requests: 4,
            rollback_min_requests: 3,
            rollback_error_rate_percent: 50,
            ..ShadowConfig::default()
        };

        for status in [Some(200), Some(200), Some(500)] {
            assert!(
                store
                    .record_rust_result("GET /", status, None, config)
                    .await
                    .expect("record Rust health")
                    .is_none()
            );
        }
        let reason = store
            .record_rust_result("GET /", Some(500), None, config)
            .await
            .expect("record error burst")
            .expect("rollback activates at the configured error rate");
        assert!(reason.contains("2/4 (50%)"));
        assert_eq!(
            store.auto_rollback_reason("GET /").await.unwrap(),
            Some(reason)
        );

        store
            .clear_auto_rollback("GET /")
            .await
            .expect("clear rollback state");
        assert!(store.auto_rollback_reason("GET /").await.unwrap().is_none());
        assert!(
            store
                .record_rust_result("GET /", Some(200), None, config)
                .await
                .expect("record fresh health sample")
                .is_none()
        );
    }

    #[tokio::test]
    async fn existing_comparison_databases_are_migrated_for_coverage_and_rollback() {
        let database = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("futago-old-schema-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&database);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .filename(&database)
                    .create_if_missing(true),
            )
            .await
            .expect("create prior-step database");
        sqlx::query(
            "CREATE TABLE comparisons (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                route TEXT NOT NULL,
                recorded_at_ms INTEGER NOT NULL,
                matched INTEGER NOT NULL,
                differences_json TEXT NOT NULL,
                body_kind TEXT NOT NULL,
                legacy_latency_ms REAL NOT NULL,
                next_latency_ms REAL NOT NULL
            )",
        )
        .execute(&pool)
        .await
        .expect("create prior comparisons table");
        sqlx::query(
            "CREATE TABLE route_stats (
                route TEXT PRIMARY KEY,
                total INTEGER NOT NULL DEFAULT 0,
                matched INTEGER NOT NULL DEFAULT 0,
                mismatched INTEGER NOT NULL DEFAULT 0,
                consecutive_matches INTEGER NOT NULL DEFAULT 0,
                dropped INTEGER NOT NULL DEFAULT 0,
                ready INTEGER NOT NULL DEFAULT 0
            )",
        )
        .execute(&pool)
        .await
        .expect("create prior route statistics table");
        sqlx::query(
            "INSERT INTO route_stats (route, total, matched, consecutive_matches)
            VALUES ('GET /', 1, 1, 1)",
        )
        .execute(&pool)
        .await
        .expect("insert prior statistics");
        pool.close().await;

        let store = ComparisonStore::open(&format!("sqlite://{}", database.display()))
            .await
            .expect("migrate prior-step database");
        store
            .record_comparison(
                "GET /",
                &outcome(true),
                1.0,
                1.0,
                &coverage(Some(1), "html", "<none>"),
            )
            .await
            .expect("write comparison with migrated columns");
        let stats = store
            .route_stats("GET /", ShadowConfig::default())
            .await
            .expect("read migrated statistics")
            .expect("prior route statistics remain available");
        assert_eq!(stats.total, 2);
        assert!(!stats.ready);

        drop(store);
        std::fs::remove_file(database).expect("remove migration test database");
    }

    #[tokio::test]
    async fn latency_percentiles_use_nearest_rank_for_each_upstream() {
        let store = ComparisonStore::open("sqlite::memory:")
            .await
            .expect("open in-memory store");
        for (legacy, next) in [(4.0, 40.0), (1.0, 10.0), (3.0, 30.0), (2.0, 20.0)] {
            store
                .record_comparison(
                    "GET /",
                    &outcome(true),
                    legacy,
                    next,
                    &coverage(None, "other", ""),
                )
                .await
                .expect("record comparison");
        }

        let percentiles = store
            .latency_percentiles("GET /")
            .await
            .expect("query percentiles")
            .expect("route has comparisons");

        assert_eq!(percentiles.legacy_p50_ms, 2.0);
        assert_eq!(percentiles.legacy_p95_ms, 4.0);
        assert_eq!(percentiles.next_p50_ms, 20.0);
        assert_eq!(percentiles.next_p95_ms, 40.0);
    }

    #[tokio::test]
    async fn latency_percentiles_are_absent_without_comparisons() {
        let store = ComparisonStore::open("sqlite::memory:")
            .await
            .expect("open in-memory store");

        assert!(
            store
                .latency_percentiles("GET /")
                .await
                .expect("query percentiles")
                .is_none()
        );
    }
}
