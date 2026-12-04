//! PHP application graph reading and migration planning for Futago.

mod analysis;

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

pub use analysis::{RouteAnalysis, plan_routes};

const SUPPORTED_GRAPH_VERSION: u32 = 2;

/// A phpgraph knowledge graph document.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PhpGraph {
    /// The phpgraph output format version.
    pub version: u32,
    /// Generation metadata, including fields not yet interpreted by Futago.
    pub meta: GraphMeta,
    /// Nodes in the application graph.
    pub nodes: Vec<GraphNode>,
    /// Directed relationships between graph nodes.
    pub edges: Vec<GraphEdge>,
}

impl PhpGraph {
    /// Parses a graph JSON document and rejects unsupported format versions.
    pub fn from_json(json: &str) -> Result<Self, GraphError> {
        let graph: Self = serde_json::from_str(json)?;
        if graph.version != SUPPORTED_GRAPH_VERSION {
            return Err(GraphError::UnsupportedVersion(graph.version));
        }

        Ok(graph)
    }

    /// Reads and parses a graph JSON file.
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, GraphError> {
        let path = path.as_ref();
        let json = fs::read_to_string(path).map_err(|source| GraphError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_json(&json)
    }
}

/// Metadata emitted by phpgraph. Unrecognized fields are retained for forward compatibility.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct GraphMeta {
    /// Absolute or relative root used to build the graph, when present.
    #[serde(default)]
    pub root: Option<String>,
    /// Generation timestamp, when present.
    #[serde(default, rename = "generatedAt")]
    pub generated_at: Option<String>,
    /// Source fingerprint, when present.
    #[serde(default)]
    pub fingerprint: Option<String>,
    /// phpgraph builder metadata, when present.
    #[serde(default)]
    pub phpgraph: Option<GraphTool>,
    /// Additional metadata fields not currently interpreted by Futago.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// phpgraph tool version information.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct GraphTool {
    /// The phpgraph version string, when present.
    #[serde(default)]
    pub version: Option<String>,
    /// Additional tool metadata not currently interpreted by Futago.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// A phpgraph node. The `kind` string is kept open to tolerate new node kinds.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct GraphNode {
    /// Stable identifier used by graph edges.
    pub id: String,
    /// Human-readable node label.
    pub label: String,
    /// phpgraph node kind, such as `route`, `method`, `class`, `file`, or `external`.
    pub kind: String,
    /// Source file, absent or null for external nodes.
    #[serde(default)]
    pub file: Option<String>,
    /// One-based source line, absent or null for external nodes.
    #[serde(default)]
    pub line: Option<u64>,
    /// Laravel route alias, present on route nodes when known.
    #[serde(default)]
    pub alias: Option<String>,
    /// Additional node fields not currently interpreted by Futago.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// A directed relationship between two phpgraph nodes.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct GraphEdge {
    /// Source node identifier.
    pub source: String,
    /// Target node identifier.
    pub target: String,
    /// Relationship name, such as `handled_by`, `calls`, or `references`.
    pub relation: String,
    /// Extraction confidence, when emitted by phpgraph.
    #[serde(default)]
    pub confidence: Option<String>,
    /// Additional edge fields, for example Eloquent relation details in `via`.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Errors raised while reading phpgraph output.
#[derive(Debug, Error)]
pub enum GraphError {
    /// The graph file could not be read.
    #[error("could not read phpgraph graph at {path}: {source}")]
    Read {
        /// Path that failed to read.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// The input is not valid JSON matching the graph structure.
    #[error("invalid phpgraph graph JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// The phpgraph output format is newer or older than the supported format.
    #[error("unsupported phpgraph graph format version {0}; expected {SUPPORTED_GRAPH_VERSION}")]
    UnsupportedVersion(u32),
}

#[cfg(test)]
mod tests {
    use super::{GraphError, PhpGraph, Value};

    const FIXTURE: &str = include_str!("../tests/fixtures/pingcrm-minimal-graph.json");

    #[test]
    fn parses_observed_pingcrm_graph_shape() {
        let graph = PhpGraph::from_json(FIXTURE).expect("fixture should parse");

        assert_eq!(graph.version, 2);
        assert_eq!(
            graph
                .meta
                .phpgraph
                .as_ref()
                .and_then(|tool| tool.version.as_deref()),
            Some("2.5.0")
        );
        assert!(graph.meta.extra.contains_key("summary"));

        let route = graph
            .nodes
            .iter()
            .find(|node| node.id == "route:routes/web.php#GET /contacts")
            .expect("contacts route should be present");
        assert_eq!(route.kind, "route");
        assert_eq!(route.alias.as_deref(), Some("contacts"));
        assert_eq!(route.line, Some(104));

        let external = graph
            .nodes
            .iter()
            .find(|node| node.id == "Inertia\\Response")
            .expect("external Inertia node should be present");
        assert_eq!(external.kind, "external");
        assert_eq!(external.file, None);
        assert_eq!(external.line, None);

        let handler = graph
            .edges
            .iter()
            .find(|edge| edge.source == route.id && edge.relation == "handled_by")
            .expect("route handler edge should be present");
        assert_eq!(
            handler.target,
            "App\\Http\\Controllers\\ContactsController::index"
        );
        assert_eq!(handler.confidence.as_deref(), Some("EXTRACTED"));

        let ambiguous_call = graph
            .edges
            .iter()
            .find(|edge| {
                edge.source == "App\\Http\\Controllers\\ContactsController::edit"
                    && edge.relation == "calls"
            })
            .expect("ambiguous method call should be present");
        assert_eq!(ambiguous_call.confidence.as_deref(), Some("AMBIGUOUS"));
        assert_eq!(
            ambiguous_call.extra.get("lines"),
            Some(&Value::String("88".into()))
        );
    }

    #[test]
    fn rejects_malformed_json() {
        assert!(matches!(
            PhpGraph::from_json("{not json}"),
            Err(GraphError::Json(_))
        ));
    }

    #[test]
    fn rejects_unsupported_graph_versions() {
        let json = r#"{"version":3,"meta":{},"nodes":[],"edges":[]}"#;

        assert!(matches!(
            PhpGraph::from_json(json),
            Err(GraphError::UnsupportedVersion(3))
        ));
    }
}
