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

/// One route's persisted comparison counters and readiness streak.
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
    /// Whether the current streak meets the configured ready threshold.
    pub ready: bool,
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
                ready INTEGER NOT NULL DEFAULT 0
            )",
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

    pub(crate) async fn record_comparison(
        &self,
        route: &str,
        outcome: &DiffOutcome,
        legacy_latency_ms: f64,
        next_latency_ms: f64,
        ready_threshold: u64,
    ) -> Result<(), StoreError> {
        let differences = serde_json::to_string(&outcome.differences)?;
        let body_kind = serde_json::to_string(&outcome.body_kind)?;
        let recorded_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .try_into()
            .unwrap_or(i64::MAX);
        let threshold = i64::try_from(ready_threshold).unwrap_or(i64::MAX);
        let mut transaction = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO comparisons (
                route, recorded_at_ms, matched, differences_json, body_kind,
                legacy_latency_ms, next_latency_ms
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )
        .bind(route)
        .bind(recorded_at_ms)
        .bind(i64::from(outcome.matched))
        .bind(differences)
        .bind(body_kind)
        .bind(legacy_latency_ms)
        .bind(next_latency_ms)
        .execute(&mut *transaction)
        .await?;
        // The streak is computed from the stored row in the same statement, so concurrent
        // comparisons cannot overwrite each other's increments.
        sqlx::query(
            "INSERT INTO route_stats (
                route, total, matched, mismatched, consecutive_matches, ready
            ) VALUES (?1, 1, ?2, 1 - ?2, ?2, ?2 >= ?3)
            ON CONFLICT(route) DO UPDATE SET
                total = total + 1,
                matched = matched + excluded.matched,
                mismatched = mismatched + excluded.mismatched,
                consecutive_matches = CASE WHEN excluded.matched = 1
                    THEN consecutive_matches + 1 ELSE 0 END,
                ready = (CASE WHEN excluded.matched = 1
                    THEN consecutive_matches + 1 ELSE 0 END) >= ?3",
        )
        .bind(route)
        .bind(i64::from(outcome.matched))
        .bind(threshold)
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

    /// Reads persisted statistics for a route.
    pub async fn route_stats(&self, route: &str) -> Result<Option<RouteStats>, StoreError> {
        let row = sqlx::query(
            "SELECT route, total, matched, mismatched, consecutive_matches, dropped, ready
            FROM route_stats WHERE route = ?1",
        )
        .bind(route)
        .fetch_optional(&self.pool)
        .await?;
        row.map(route_stats_from_row).transpose()
    }

    /// Reads persisted statistics for all routes.
    pub async fn all_route_stats(&self) -> Result<Vec<RouteStats>, StoreError> {
        let rows = sqlx::query(
            "SELECT route, total, matched, mismatched, consecutive_matches, dropped, ready
            FROM route_stats ORDER BY route",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(route_stats_from_row).collect()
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
        ready: row.try_get::<i64, _>("ready")? != 0,
    })
}

pub(crate) fn upstream_failure(error: impl Into<Value>) -> DiffOutcome {
    DiffOutcome {
        matched: false,
        differences: vec![Difference {
            path: "upstream:next".to_owned(),
            legacy: None,
            next: Some(error.into()),
        }],
        body_kind: BodyKind::Empty,
    }
}

#[cfg(test)]
mod tests {
    use futago_diff::{BodyKind, DiffOutcome};

    use super::ComparisonStore;

    #[tokio::test]
    async fn streak_counts_consecutive_matches_and_resets_on_a_mismatch() {
        let store = ComparisonStore::open("sqlite::memory:")
            .await
            .expect("open in-memory store");
        let mut streaks = Vec::new();
        for matched in [true, true, false, true] {
            let outcome = DiffOutcome {
                matched,
                differences: Vec::new(),
                body_kind: BodyKind::Empty,
            };
            store
                .record_comparison("GET /", &outcome, 1.0, 1.0, 2)
                .await
                .expect("record comparison");
            let stats = store
                .route_stats("GET /")
                .await
                .expect("query stats")
                .expect("route has stats");
            streaks.push((stats.consecutive_matches, stats.ready));
        }

        assert_eq!(streaks, [(1, false), (2, true), (0, false), (1, false)]);
        let stats = store.route_stats("GET /").await.unwrap().unwrap();
        assert_eq!((stats.total, stats.matched, stats.mismatched), (4, 3, 1));
    }

    #[tokio::test]
    async fn latency_percentiles_use_nearest_rank_for_each_upstream() {
        let store = ComparisonStore::open("sqlite::memory:")
            .await
            .expect("open in-memory store");
        let outcome = DiffOutcome {
            matched: true,
            differences: Vec::new(),
            body_kind: BodyKind::Empty,
        };
        for (legacy, next) in [(4.0, 40.0), (1.0, 10.0), (3.0, 30.0), (2.0, 20.0)] {
            store
                .record_comparison("GET /", &outcome, legacy, next, 10)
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
