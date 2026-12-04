use std::collections::{BTreeSet, HashMap, VecDeque};

use super::{GraphEdge, GraphNode, PhpGraph};

const DEPENDENCY_RELATIONS: [&str; 6] = [
    "calls",
    "references",
    "instantiates",
    "reads_state_of",
    "uses_trait",
    "extends",
];

const MUTATING_CALLS: [&str; 16] = [
    "attach",
    "create",
    "decrement",
    "delete",
    "destroy",
    "detach",
    "forceDelete",
    "increment",
    "insert",
    "push",
    "restore",
    "save",
    "sync",
    "truncate",
    "update",
    "upsert",
];

const MUTATING_HANDLERS: [&str; 9] = [
    "delete",
    "destroy",
    "forceDelete",
    "insert",
    "restore",
    "save",
    "store",
    "truncate",
    "update",
];

/// Route details and a deterministic migration-coupling estimate.
#[derive(Debug, Clone)]
pub struct RouteAnalysis {
    /// The route node from phpgraph.
    pub route: GraphNode,
    /// Controller class inferred from the first handler identifier, when present.
    pub controller: Option<String>,
    /// First `handled_by` target, when present.
    pub handler: Option<String>,
    /// Handler and local methods reachable by following `calls` edges.
    pub methods: Vec<String>,
    /// Model classes referenced directly or through model relation calls.
    pub models: Vec<String>,
    /// Distinct non-model dependency targets reached from those methods.
    pub dependencies: Vec<String>,
    /// Whether the write heuristics classify this route as writing.
    pub has_writes: bool,
    /// Graph evidence that caused the route to be classified as writing.
    pub write_reasons: Vec<String>,
    /// `dependencies.len() + 2 * models.len()`.
    pub coupling_score: usize,
}

/// Analyzes routes and sorts lower-coupling, read-only routes first.
///
/// The score is intentionally simple: each distinct non-model dependency is one point, and each
/// touched model is two points. Write routes are placed after every read-only route, regardless
/// of score; ties are broken by the route label.
pub fn plan_routes(graph: &PhpGraph) -> Vec<RouteAnalysis> {
    let node_index: HashMap<&str, &GraphNode> = graph
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node))
        .collect();
    let mut edges_by_source: HashMap<&str, Vec<&GraphEdge>> = HashMap::new();
    for edge in &graph.edges {
        edges_by_source
            .entry(edge.source.as_str())
            .or_default()
            .push(edge);
    }
    let model_ids: BTreeSet<String> = graph
        .nodes
        .iter()
        .filter(|node| is_model_class(node))
        .map(|node| node.id.clone())
        .collect();

    let mut routes: Vec<RouteAnalysis> = graph
        .nodes
        .iter()
        .filter(|node| node.kind == "route")
        .map(|route| analyze_route(route, &node_index, &edges_by_source, &model_ids))
        .collect();

    routes.sort_by(|left, right| {
        left.has_writes
            .cmp(&right.has_writes)
            .then_with(|| left.coupling_score.cmp(&right.coupling_score))
            .then_with(|| left.route.label.cmp(&right.route.label))
    });
    routes
}

fn analyze_route(
    route: &GraphNode,
    node_index: &HashMap<&str, &GraphNode>,
    edges_by_source: &HashMap<&str, Vec<&GraphEdge>>,
    model_ids: &BTreeSet<String>,
) -> RouteAnalysis {
    let handlers: BTreeSet<String> = edges_by_source
        .get(route.id.as_str())
        .into_iter()
        .flatten()
        .filter(|edge| edge.relation == "handled_by")
        .map(|edge| edge.target.clone())
        .collect();
    let handler = handlers.first().cloned();
    let controller = handler
        .as_deref()
        .and_then(|id| id.rsplit_once("::").map(|(class, _)| class.to_owned()));

    let mut methods = handlers.clone();
    let mut pending_methods: VecDeque<String> = handlers.into_iter().collect();
    while let Some(method_id) = pending_methods.pop_front() {
        for edge in edges_by_source
            .get(method_id.as_str())
            .into_iter()
            .flatten()
            .filter(|edge| edge.relation == "calls")
        {
            if node_index
                .get(edge.target.as_str())
                .is_some_and(|node| node.kind == "method")
                && methods.insert(edge.target.clone())
            {
                pending_methods.push_back(edge.target.clone());
            }
        }
    }

    let mut models = BTreeSet::new();
    let mut dependencies = BTreeSet::new();
    for method_id in &methods {
        for edge in edges_by_source
            .get(method_id.as_str())
            .into_iter()
            .flatten()
            .filter(|edge| DEPENDENCY_RELATIONS.contains(&edge.relation.as_str()))
        {
            if let Some(model_id) = model_for_target(&edge.target, model_ids) {
                models.insert(model_id.to_owned());
            } else if !node_index
                .get(edge.target.as_str())
                .is_some_and(|node| node.kind == "route")
            {
                dependencies.insert(edge.target.clone());
            }
        }
    }

    let write_reasons = find_write_reasons(route, &methods, edges_by_source);
    let coupling_score = dependencies.len() + models.len().saturating_mul(2);

    RouteAnalysis {
        route: route.clone(),
        controller,
        handler,
        methods: methods.into_iter().collect(),
        models: models.into_iter().collect(),
        dependencies: dependencies.into_iter().collect(),
        has_writes: !write_reasons.is_empty(),
        write_reasons,
        coupling_score,
    }
}

fn is_model_class(node: &GraphNode) -> bool {
    if node.kind != "class" {
        return false;
    }

    node.id.contains("\\Models\\")
        || node
            .file
            .as_deref()
            .is_some_and(|file| file.to_ascii_lowercase().contains("/models/"))
}

fn model_for_target<'a>(target: &str, model_ids: &'a BTreeSet<String>) -> Option<&'a str> {
    model_ids.iter().find_map(|model_id| {
        (target == model_id
            || target
                .strip_prefix(model_id.as_str())
                .is_some_and(|suffix| suffix.starts_with("::")))
        .then_some(model_id.as_str())
    })
}

fn find_write_reasons(
    route: &GraphNode,
    methods: &BTreeSet<String>,
    edges_by_source: &HashMap<&str, Vec<&GraphEdge>>,
) -> Vec<String> {
    let mut reasons = BTreeSet::new();
    let http_method = route
        .label
        .split_whitespace()
        .next()
        .unwrap_or("unknown")
        .to_ascii_uppercase();
    if !matches!(http_method.as_str(), "GET" | "HEAD") {
        reasons.insert(format!("HTTP method {http_method} is not GET/HEAD"));
    }

    for method_id in methods {
        let name = method_name(method_id);
        if MUTATING_HANDLERS
            .iter()
            .any(|mutating_name| name.eq_ignore_ascii_case(mutating_name))
        {
            reasons.insert(format!(
                "handler or reachable method {method_id} is write-like"
            ));
        }

        for edge in edges_by_source
            .get(method_id.as_str())
            .into_iter()
            .flatten()
            .filter(|edge| edge.relation == "calls")
        {
            let called_name = method_name(&edge.target);
            if MUTATING_CALLS
                .iter()
                .any(|mutating_name| called_name.eq_ignore_ascii_case(mutating_name))
            {
                reasons.insert(format!("calls write-like operation {}", edge.target));
            }
        }
    }

    reasons.into_iter().collect()
}

fn method_name(identifier: &str) -> &str {
    identifier
        .rsplit_once("::")
        .map_or(identifier, |(_, name)| name)
}

#[cfg(test)]
mod tests {
    use super::plan_routes;
    use crate::PhpGraph;

    const FIXTURE: &str = include_str!("../tests/fixtures/pingcrm-minimal-graph.json");

    fn fixture_plan() -> Vec<super::RouteAnalysis> {
        let graph = PhpGraph::from_json(FIXTURE).expect("fixture should parse");
        plan_routes(&graph)
    }

    #[test]
    fn resolves_controller_and_transitive_method_calls() {
        let plans = fixture_plan();
        let login = plans
            .iter()
            .find(|plan| plan.route.label == "POST /login")
            .expect("login route should be present");

        assert_eq!(
            login.controller.as_deref(),
            Some("App\\Http\\Controllers\\Auth\\AuthenticatedSessionController")
        );
        assert!(
            login
                .methods
                .contains(&"App\\Http\\Requests\\Auth\\LoginRequest::authenticate".to_owned())
        );
        assert!(login.methods.contains(
            &"App\\Http\\Requests\\Auth\\LoginRequest::ensureIsNotRateLimited".to_owned()
        ));
        assert!(
            login
                .methods
                .contains(&"App\\Http\\Requests\\Auth\\LoginRequest::throttleKey".to_owned())
        );
        assert!(
            login
                .dependencies
                .contains(&"Illuminate\\Support\\Facades\\RateLimiter".to_owned())
        );
        assert!(login.has_writes);
        assert!(
            login
                .write_reasons
                .iter()
                .any(|reason| reason.contains("POST"))
        );
    }

    #[test]
    fn identifies_models_from_classes_and_relation_targets() {
        let plans = fixture_plan();
        let edit = plans
            .iter()
            .find(|plan| plan.route.label == "GET /contacts/{contact}/edit")
            .expect("edit route should be present");

        assert!(edit.models.contains(&"App\\Models\\Account".to_owned()));
        assert!(edit.models.contains(&"App\\Models\\Contact".to_owned()));
        assert!(edit.dependencies.contains(&"Inertia\\Response".to_owned()));
        assert_eq!(
            edit.coupling_score,
            edit.dependencies.len() + 2 * edit.models.len()
        );
    }

    #[test]
    fn orders_by_score_and_places_writes_last_without_marking_get_create_as_write() {
        let plans = fixture_plan();
        let labels: Vec<&str> = plans.iter().map(|plan| plan.route.label.as_str()).collect();
        let first_write = plans
            .iter()
            .position(|plan| plan.has_writes)
            .expect("fixture should contain writes");

        assert_eq!(labels[0], "GET /contacts");
        assert!(plans[..first_write].iter().all(|plan| !plan.has_writes));
        assert!(plans[first_write..].iter().all(|plan| plan.has_writes));
        assert!(
            plans[first_write..]
                .windows(2)
                .all(|pair| pair[0].coupling_score <= pair[1].coupling_score)
        );

        let create = plans
            .iter()
            .find(|plan| plan.route.label == "GET /contacts/create")
            .expect("create form route should be present");
        assert!(!create.has_writes);
    }
}
