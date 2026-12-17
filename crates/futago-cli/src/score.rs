use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    env, fs,
    path::Path,
};

use anyhow::{Context, ensure};
use futago_graph::PhpGraph;
use serde::Deserialize;

use crate::{app::Frontend, corpus::RouteFacts};

const CORPUS_FILE: &str = "held-out.jsonl";
const RESULTS_FILE: &str = "held-out-results.jsonl";

#[derive(Debug, Deserialize)]
struct CorpusRecord {
    id: String,
    route: String,
    target: String,
    body: Option<String>,
    user_id: Option<u64>,
    sources: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ReplayResult {
    id: String,
    route: String,
    split: String,
    matched: Option<bool>,
    legacy_status: Option<u16>,
    next_status: Option<u16>,
    difference_paths: Vec<String>,
    skipped: Option<String>,
}

#[derive(Debug)]
struct PhpRoute {
    pattern: String,
    path: String,
    alias: Option<String>,
    handler: Option<String>,
}

#[derive(Debug)]
struct Behavior {
    description: String,
    probe: Probe,
}

#[derive(Debug, Clone, Copy)]
enum Probe {
    RequestReplayed,
    AuthenticatedRequest,
    AnonymousRequestDenied,
    GuestRequestAllowed,
    AuthenticatedGuestRedirect,
    ValidationRejected,
    LoginAuthorized,
    InvalidCredentials,
    LoginRateLimited,
    QueryKey(&'static str),
    ExistingBinding,
    MissingBinding404,
    SoftDeletedBinding,
    MutatingBinding,
    DemoUserGuard,
    MissingImage404,
    PolicyAllowsOwner,
    PolicyDenied403,
    RepeatedWrite,
}

#[derive(Debug)]
struct RouteScore {
    pattern: String,
    phpgraph_route: bool,
    keep_legacy: bool,
    compared: usize,
    matched: usize,
    skipped: usize,
    covered_behaviors: usize,
    behavior_count: usize,
    uncovered_behaviors: Vec<String>,
    mismatch_categories: BTreeMap<String, usize>,
}

#[derive(Debug)]
struct ScoreSummary {
    routes: Vec<RouteScore>,
    held_out_records: usize,
    phpgraph_routes: usize,
    held_out_matched: usize,
    held_out_compared: usize,
    held_out_skipped: usize,
    app_matched: usize,
    app_compared: usize,
    app_skipped: usize,
    app_behaviors_covered: usize,
    app_behavior_count: usize,
    framework_compared: usize,
    framework_skipped: usize,
    kept_legacy_matched: usize,
    kept_legacy_compared: usize,
    mismatch_categories: BTreeMap<String, usize>,
    policy_nodes: usize,
    /// Routes whose handler calls `authorize`, when the behaviours come from the PHP code.
    authorized_routes: Option<usize>,
}

pub(crate) fn run_score() -> anyhow::Result<()> {
    let root = env::current_dir().context("could not determine the current directory")?;
    let app = crate::app::AppConfig::load()?;
    let graph_path = root.join(app.graph_file());
    let graph = PhpGraph::from_path(&graph_path)
        .with_context(|| format!("could not load phpgraph output at {}", graph_path.display()))?;
    let corpus_directory = root.join(&app.corpus);
    let corpus = read_jsonl::<CorpusRecord>(&corpus_directory.join(CORPUS_FILE))?;
    let results = read_jsonl::<ReplayResult>(&corpus_directory.join(RESULTS_FILE)).with_context(
        || {
            format!(
                "could not load held-out replay results; run `futago replay --split held-out` first ({})",
                corpus_directory.join(RESULTS_FILE).display()
            )
        },
    )?;
    let config_path = crate::commands::config_path();
    let config = futago_proxy::ProxyConfig::from_path(&config_path)
        .with_context(|| format!("could not load {}", config_path.display()))?;
    let kept_legacy: BTreeSet<String> = config
        .routes
        .into_iter()
        .filter(|route| route.keep_legacy)
        .map(|route| route.pattern)
        .collect();
    // Behaviours come from the PHP code; Ping CRM's Inertia inventory was verified by hand.
    let facts = if app.frontend == Frontend::Inertia {
        None
    } else {
        Some(crate::corpus::route_facts(&root.join(&app.legacy), &graph)?)
    };
    let summary = calculate_score(&graph, &corpus, &results, &kept_legacy, facts.as_ref())?;
    print!("{}", format_score(&summary, &app.name));
    Ok(())
}

fn read_jsonl<T: for<'de> Deserialize<'de>>(path: &Path) -> anyhow::Result<Vec<T>> {
    let input =
        fs::read_to_string(path).with_context(|| format!("could not read {}", path.display()))?;
    input
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, line)| {
            serde_json::from_str(line)
                .with_context(|| format!("invalid JSON at {}:{}", path.display(), index + 1))
        })
        .collect()
}

fn calculate_score(
    graph: &PhpGraph,
    corpus: &[CorpusRecord],
    results: &[ReplayResult],
    kept_legacy: &BTreeSet<String>,
    facts: Option<&BTreeMap<String, RouteFacts>>,
) -> anyhow::Result<ScoreSummary> {
    ensure!(!corpus.is_empty(), "the held-out corpus is empty");
    let mut result_by_id = HashMap::with_capacity(results.len());
    for result in results {
        ensure!(
            result.split == "held-out",
            "result `{}` belongs to split `{}`, expected `held-out`",
            result.id,
            result.split
        );
        ensure!(
            result_by_id.insert(result.id.as_str(), result).is_none(),
            "duplicate replay result for corpus record `{}`",
            result.id
        );
    }
    ensure!(
        corpus.len() == results.len(),
        "held-out corpus has {} records but replay results have {}; rerun `futago replay --split held-out`",
        corpus.len(),
        results.len()
    );

    let mut records_by_route: BTreeMap<&str, Vec<(&CorpusRecord, &ReplayResult)>> = BTreeMap::new();
    for record in corpus {
        let result = result_by_id
            .get(record.id.as_str())
            .with_context(|| format!("no held-out replay result for record `{}`", record.id))?;
        ensure!(
            result.route == record.route,
            "replay result for `{}` names route `{}`, expected `{}`",
            record.id,
            result.route,
            record.route
        );
        records_by_route
            .entry(&record.route)
            .or_default()
            .push((record, result));
    }
    ensure!(
        result_by_id
            .keys()
            .all(|id| corpus.iter().any(|record| record.id == **id)),
        "held-out replay results contain IDs not present in the current corpus; rerun the replay"
    );

    let php_routes = phpgraph_routes(graph);
    let php_route_by_pattern: BTreeMap<&str, &PhpRoute> = php_routes
        .iter()
        .map(|route| (route.pattern.as_str(), route))
        .collect();
    let mut patterns: BTreeSet<String> = php_routes
        .iter()
        .map(|route| route.pattern.clone())
        .collect();
    patterns.extend(records_by_route.keys().map(|route| (*route).to_owned()));

    let mut route_scores = Vec::with_capacity(patterns.len());
    for pattern in patterns {
        let route = php_route_by_pattern.get(pattern.as_str()).copied();
        let route_records = records_by_route.get(pattern.as_str());
        let route_records = route_records.map_or(&[][..], Vec::as_slice);
        let mut score = RouteScore {
            keep_legacy: kept_legacy.contains(&pattern),
            pattern,
            phpgraph_route: route.is_some(),
            compared: 0,
            matched: 0,
            skipped: 0,
            covered_behaviors: 0,
            behavior_count: 0,
            uncovered_behaviors: Vec::new(),
            mismatch_categories: BTreeMap::new(),
        };
        for (_, result) in route_records {
            match result.matched {
                Some(matched) => {
                    score.compared += 1;
                    score.matched += usize::from(matched);
                    if !matched {
                        for category in mismatch_categories(result) {
                            *score.mismatch_categories.entry(category).or_default() += 1;
                        }
                    }
                }
                None => score.skipped += 1,
            }
        }
        if let Some(route) = route {
            let behaviors = match facts {
                Some(facts) => facts
                    .get(&route.pattern)
                    .map(|facts| derived_behaviors(route, facts))
                    .unwrap_or_default(),
                None => behaviors_for_route(route, graph),
            };
            for behavior in behaviors {
                score.behavior_count += 1;
                if route_records
                    .iter()
                    .any(|(record, result)| behavior_is_covered(&behavior, record, result))
                {
                    score.covered_behaviors += 1;
                } else {
                    score.uncovered_behaviors.push(behavior.description);
                }
            }
        }
        route_scores.push(score);
    }

    let mut summary = ScoreSummary {
        held_out_records: corpus.len(),
        phpgraph_routes: php_routes.len(),
        app_matched: 0,
        app_compared: 0,
        app_skipped: 0,
        app_behaviors_covered: 0,
        app_behavior_count: 0,
        framework_compared: 0,
        framework_skipped: 0,
        kept_legacy_matched: 0,
        kept_legacy_compared: 0,
        mismatch_categories: BTreeMap::new(),
        routes: route_scores,
        policy_nodes: graph
            .nodes
            .iter()
            .filter(|node| {
                node.kind == "class"
                    && (node.label.ends_with("Policy") || node.id.ends_with("Policy"))
            })
            .count(),
        authorized_routes: facts
            .map(|facts| facts.values().filter(|facts| facts.authorized).count()),
        held_out_matched: 0,
        held_out_compared: 0,
        held_out_skipped: 0,
    };
    for route in &summary.routes {
        if route.phpgraph_route {
            summary.app_behaviors_covered += route.covered_behaviors;
            summary.app_behavior_count += route.behavior_count;
        }
        if route.keep_legacy {
            summary.kept_legacy_matched += route.matched;
            summary.kept_legacy_compared += route.compared;
            continue;
        }
        summary.held_out_matched += route.matched;
        summary.held_out_compared += route.compared;
        summary.held_out_skipped += route.skipped;
        if route.phpgraph_route {
            summary.app_matched += route.matched;
            summary.app_compared += route.compared;
            summary.app_skipped += route.skipped;
            for (category, count) in &route.mismatch_categories {
                *summary
                    .mismatch_categories
                    .entry(category.clone())
                    .or_default() += count;
            }
        } else {
            summary.framework_compared += route.compared;
            summary.framework_skipped += route.skipped;
        }
    }
    Ok(summary)
}

fn phpgraph_routes(graph: &PhpGraph) -> Vec<PhpRoute> {
    let mut routes = BTreeMap::new();
    for node in graph.nodes.iter().filter(|node| node.kind == "route") {
        let Some((pattern, path)) = normalize_route_label(&node.label) else {
            continue;
        };
        let handler = graph
            .edges
            .iter()
            .find(|edge| edge.source == node.id && edge.relation == "handled_by")
            .map(|edge| edge.target.clone());
        routes.entry(pattern.clone()).or_insert(PhpRoute {
            pattern,
            path,
            alias: node.alias.clone(),
            handler,
        });
    }
    routes.into_values().collect()
}

fn normalize_route_label(label: &str) -> Option<(String, String)> {
    let (methods, path) = label.split_once(' ')?;
    if !path.starts_with('/') {
        return None;
    }
    let mut methods: BTreeSet<&str> = methods.split('|').collect();
    if methods.contains("GET") {
        methods.insert("HEAD");
    }
    let ordered_methods: Vec<&str> = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"]
        .into_iter()
        .filter(|method| methods.contains(method))
        .collect();
    (!ordered_methods.is_empty()).then(|| {
        (
            format!("{} {path}", ordered_methods.join("|")),
            path.to_owned(),
        )
    })
}

fn behaviors_for_route(route: &PhpRoute, graph: &PhpGraph) -> Vec<Behavior> {
    let alias = route.alias.as_deref().unwrap_or_default();
    let mut behaviors = vec![Behavior {
        description: format!(
            "route handler {}",
            route
                .handler
                .as_deref()
                .unwrap_or("not resolved by phpgraph")
        ),
        probe: Probe::RequestReplayed,
    }];

    if is_authenticated_route(alias) {
        behaviors.push(Behavior {
            description: "auth middleware permits a signed user".to_owned(),
            probe: Probe::AuthenticatedRequest,
        });
        behaviors.push(Behavior {
            description: "auth middleware redirects or rejects an anonymous request".to_owned(),
            probe: Probe::AnonymousRequestDenied,
        });
    } else if matches!(alias, "login" | "login.store") {
        behaviors.push(Behavior {
            description: "guest middleware permits an anonymous request".to_owned(),
            probe: Probe::GuestRequestAllowed,
        });
        behaviors.push(Behavior {
            description: "guest middleware redirects an authenticated user".to_owned(),
            probe: Probe::AuthenticatedGuestRedirect,
        });
    }

    if let Some(description) = validation_description(alias) {
        behaviors.push(Behavior {
            description: description.to_owned(),
            probe: Probe::ValidationRejected,
        });
    }
    if alias == "login.store" {
        behaviors.push(Behavior {
            description: "LoginRequest::authorize allows the request (no denied 403 branch)"
                .to_owned(),
            probe: Probe::LoginAuthorized,
        });
        behaviors.push(Behavior {
            description: "valid-shaped but incorrect credentials return an auth error".to_owned(),
            probe: Probe::InvalidCredentials,
        });
        behaviors.push(Behavior {
            description: "the fifth failed login attempt triggers the rate limiter".to_owned(),
            probe: Probe::LoginRateLimited,
        });
    }

    match alias {
        "contacts" | "organizations" => {
            behaviors.push(query_behavior("search"));
            behaviors.push(query_behavior("trashed"));
        }
        "users" => {
            behaviors.push(query_behavior("search"));
            behaviors.push(query_behavior("role"));
            behaviors.push(query_behavior("trashed"));
        }
        _ => {}
    }

    if let Some(model) = bound_model(&route.path)
        && graph_has_binding_method(graph, model)
    {
        behaviors.push(Behavior {
            description: format!("implicit {model} binding resolves an existing identifier"),
            probe: Probe::ExistingBinding,
        });
        behaviors.push(Behavior {
            description: format!("implicit {model} binding includes soft-deleted records"),
            probe: Probe::SoftDeletedBinding,
        });
        behaviors.push(Behavior {
            description: format!("implicit {model} binding returns 404 for an unknown identifier"),
            probe: Probe::MissingBinding404,
        });
        if alias.ends_with(".destroy") || alias.ends_with(".restore") {
            behaviors.push(Behavior {
                description: format!("{} operates on an existing {model}", action_name(alias)),
                probe: Probe::MutatingBinding,
            });
        }
    }

    if matches!(alias, "users.update" | "users.destroy") {
        behaviors.push(Behavior {
            description: "demo environment prevents changing or deleting the demo user".to_owned(),
            probe: Probe::DemoUserGuard,
        });
    }
    if alias == "image" {
        behaviors.push(Behavior {
            description: "a missing image source produces a 404 response".to_owned(),
            probe: Probe::MissingImage404,
        });
    }
    behaviors
}

/// Behaviours of a route from what its PHP code shows: middleware, validation, `authorize`,
/// `firstOrFail` lookups and writes that only add a missing row.
fn derived_behaviors(route: &PhpRoute, facts: &RouteFacts) -> Vec<Behavior> {
    let behavior = |description: &str, probe| Behavior {
        description: description.to_owned(),
        probe,
    };
    let mut behaviors = vec![Behavior {
        description: format!(
            "route handler {}",
            route
                .handler
                .as_deref()
                .unwrap_or("not resolved by phpgraph")
        ),
        probe: Probe::RequestReplayed,
    }];
    if facts.auth {
        behaviors.push(behavior(
            "auth middleware permits a signed user",
            Probe::AuthenticatedRequest,
        ));
        behaviors.push(behavior(
            "auth middleware rejects an anonymous request",
            Probe::AnonymousRequestDenied,
        ));
    }
    if facts.guest {
        behaviors.push(behavior(
            "guest middleware permits an anonymous request",
            Probe::GuestRequestAllowed,
        ));
        behaviors.push(behavior(
            "guest middleware redirects an authenticated user",
            Probe::AuthenticatedGuestRedirect,
        ));
    }
    if facts.validated {
        behaviors.push(behavior(
            "validation rejects an invalid body",
            Probe::ValidationRejected,
        ));
    }
    if facts.authorized {
        behaviors.push(behavior(
            "authorize permits the record's owner",
            Probe::PolicyAllowsOwner,
        ));
        behaviors.push(behavior(
            "authorize answers 403 to another user",
            Probe::PolicyDenied403,
        ));
    }
    if facts.finds_or_fails {
        behaviors.push(behavior(
            "the lookup resolves an existing record",
            Probe::ExistingBinding,
        ));
        behaviors.push(behavior(
            "the lookup returns 404 for an unknown key",
            Probe::MissingBinding404,
        ));
    }
    if facts.idempotent {
        behaviors.push(behavior(
            "the same write sent twice still succeeds",
            Probe::RepeatedWrite,
        ));
    }
    behaviors
}

fn is_authenticated_route(alias: &str) -> bool {
    matches!(alias, "dashboard" | "reports")
        || ["contacts", "organizations", "users"]
            .iter()
            .any(|prefix| alias == *prefix || alias.starts_with(&format!("{prefix}.")))
}

fn validation_description(alias: &str) -> Option<&'static str> {
    match alias {
        "login.store" => Some("validation: required string email/password; email format"),
        "contacts.store" | "contacts.update" => Some(
            "validation: required first/last name; account-scoped organization; optional valid email and bounded fields",
        ),
        "organizations.store" | "organizations.update" => Some(
            "validation: required name; optional valid email and bounded contact/address fields",
        ),
        "users.store" | "users.update" => Some(
            "validation: required names/email/owner; unique email; optional password and image photo",
        ),
        _ => None,
    }
}

fn query_behavior(key: &'static str) -> Behavior {
    Behavior {
        description: format!("list filter branch for `{key}`"),
        probe: Probe::QueryKey(key),
    }
}

fn bound_model(path: &str) -> Option<&'static str> {
    [
        ("contact", "Contact"),
        ("organization", "Organization"),
        ("user", "User"),
    ]
    .into_iter()
    .find_map(|(parameter, model)| path.contains(&format!("{{{parameter}}}")).then_some(model))
}

fn graph_has_binding_method(graph: &PhpGraph, model: &str) -> bool {
    graph.nodes.iter().any(|node| {
        node.kind == "method"
            && node
                .id
                .ends_with(&format!("\\Models\\{model}::resolveRouteBinding"))
    })
}

fn action_name(alias: &str) -> &'static str {
    if alias.ends_with(".destroy") {
        "soft-deletion"
    } else {
        "restoration"
    }
}

fn behavior_is_covered(behavior: &Behavior, record: &CorpusRecord, result: &ReplayResult) -> bool {
    if result.skipped.is_some() {
        return false;
    }
    let Some(status) = result.legacy_status else {
        return false;
    };
    let is_success = (200..400).contains(&status);
    match behavior.probe {
        Probe::RequestReplayed => status != 599,
        Probe::AuthenticatedRequest => {
            record.user_id.is_some() && status < 500 && !matches!(status, 401 | 403)
        }
        Probe::AnonymousRequestDenied => {
            record.user_id.is_none()
                && (status == 403 || status == 401 || (300..400).contains(&status))
        }
        Probe::GuestRequestAllowed => record.user_id.is_none() && is_allowed(record, status),
        Probe::AuthenticatedGuestRedirect => {
            record.user_id.is_some() && (300..400).contains(&status)
        }
        Probe::ValidationRejected => {
            record.sources.iter().any(|source| {
                source.starts_with("form-request-rules:") || source.starts_with("validation-case:")
            }) && matches!(status, 302 | 422)
        }
        Probe::LoginAuthorized => status != 403 && status < 500,
        Probe::InvalidCredentials => {
            record
                .sources
                .iter()
                .any(|source| source.starts_with("invalid-credentials:"))
                && has_nonempty_form_field(record.body.as_deref(), "email")
                && has_nonempty_form_field(record.body.as_deref(), "password")
                && matches!(status, 302 | 422)
        }
        Probe::LoginRateLimited => {
            record
                .sources
                .iter()
                .any(|source| source.starts_with("login-lockout:"))
                && (status == 429 || (300..400).contains(&status))
        }
        Probe::QueryKey(key) => query_has_key(&record.target, key) && (200..300).contains(&status),
        Probe::ExistingBinding => {
            !record.target.contains("99999999") && is_success && record.target.contains('/')
        }
        Probe::MissingBinding404 => record.target.contains("99999999") && status == 404,
        Probe::SoftDeletedBinding => {
            record
                .sources
                .iter()
                .any(|source| source.starts_with("soft-deleted-binding:"))
                && is_success
        }
        Probe::MutatingBinding => {
            !record.target.contains("99999999") && (200..400).contains(&status)
        }
        Probe::DemoUserGuard => {
            record
                .sources
                .iter()
                .any(|source| source.starts_with("demo-user-guard:"))
                && (300..400).contains(&status)
        }
        Probe::MissingImage404 => record.target.starts_with("/img/") && status == 404,
        Probe::PolicyAllowsOwner => {
            has_real_id_kind(record, &["valid", "plain"]) && is_allowed(record, status)
        }
        Probe::PolicyDenied403 => has_real_id_kind(record, &["forbidden"]) && status == 403,
        Probe::RepeatedWrite => has_real_id_kind(record, &["repeat"]) && is_success,
    }
}

/// Whether the route answered as when it lets the request through: a page `2xx`; a write `2xx`, or
/// the redirect a form post answers whether it succeeds or fails validation.
fn is_allowed(record: &CorpusRecord, status: u16) -> bool {
    if record.route.starts_with("GET") {
        (200..300).contains(&status)
    } else {
        (200..400).contains(&status)
    }
}

/// Whether a real-id write probe of one of these kinds (`real-id-write:<split>:<kind>`) generated
/// the record.
fn has_real_id_kind(record: &CorpusRecord, kinds: &[&str]) -> bool {
    record.sources.iter().any(|source| {
        source
            .strip_prefix("real-id-write:")
            .and_then(|rest| rest.split_once(':'))
            .is_some_and(|(_, kind)| kinds.contains(&kind))
    })
}

fn query_has_key(target: &str, expected: &str) -> bool {
    target
        .split_once('?')
        .map(|(_, query)| {
            query.split('&').any(|pair| {
                pair.split_once('=')
                    .map_or(pair, |(key, _)| key)
                    .replace('+', " ")
                    == expected
            })
        })
        .unwrap_or(false)
}

fn has_nonempty_form_field(body: Option<&str>, expected: &str) -> bool {
    body.is_some_and(|body| {
        body.split('&').any(|pair| {
            pair.split_once('=')
                .is_some_and(|(key, value)| key == expected && !value.is_empty())
        })
    })
}

fn mismatch_categories(result: &ReplayResult) -> BTreeSet<String> {
    let mut categories = BTreeSet::new();
    for path in &result.difference_paths {
        let path = path.to_ascii_lowercase();
        let category = if path.contains("upstream")
            || result.legacy_status == Some(599)
            || result.next_status == Some(599)
        {
            "upstream failure"
        } else if path.contains("status") {
            "HTTP status"
        } else if path.contains("header") {
            "headers"
        } else if path.contains("body") || path.contains("props") || path.contains("component") {
            "body/props"
        } else {
            "response data"
        };
        categories.insert(category.to_owned());
    }
    if categories.is_empty() {
        categories.insert(
            if result.legacy_status == Some(599) || result.next_status == Some(599) {
                "upstream failure".to_owned()
            } else {
                "unclassified".to_owned()
            },
        );
    }
    categories
}

fn format_score(summary: &ScoreSummary, app_name: &str) -> String {
    let mut output = String::new();
    output.push_str(&format!(
        "Held-out corpus: {} records; {} phpgraph routes\n",
        summary.held_out_records, summary.phpgraph_routes
    ));
    output.push_str(&format!(
        "Held-out PHP/Rust parity: {}/{} = {} ({} skipped)\n",
        summary.held_out_matched,
        summary.held_out_compared,
        percent(summary.held_out_matched, summary.held_out_compared),
        summary.held_out_skipped
    ));
    output.push_str(&format!(
        "{app_name} PHP/Rust parity: {}/{} = {} ({} skipped)\n",
        summary.app_matched,
        summary.app_compared,
        percent(summary.app_matched, summary.app_compared),
        summary.app_skipped
    ));
    output.push_str(&format!(
        "Behavior coverage: {}/{} = {} (probe-based; independent of parity)\n",
        summary.app_behaviors_covered,
        summary.app_behavior_count,
        percent(summary.app_behaviors_covered, summary.app_behavior_count)
    ));
    output.push_str(&format!(
        "Non-phpgraph/framework routes: {} comparisons, {} skipped (excluded from behavior denominator)\n",
        summary.framework_compared, summary.framework_skipped
    ));
    output.push_str(&format!(
        "Kept on PHP (keep_legacy; excluded from parity, not from coverage): {}/{} matched\n",
        summary.kept_legacy_matched, summary.kept_legacy_compared
    ));
    match summary.authorized_routes {
        Some(routes) => output.push_str(&format!(
            "Behaviors derived from the PHP code; routes calling authorize: {routes} (owner and 403 counted)\n"
        )),
        None => output.push_str(&format!(
            "phpgraph policy classes: {}; no explicit policy 403 path is inferred\n",
            summary.policy_nodes
        )),
    }
    let proposed = proposed_keep_legacy(summary);
    if !proposed.is_empty() {
        output.push_str(&format!(
            "Proposed keep_legacy (framework routes outside the app's code, counted in parity): {}; set `keep_legacy = true` on their [[routes]] entries\n",
            proposed.join(", ")
        ));
    }
    output.push_str("\nPer-route scores:\n");
    for route in &summary.routes {
        if route.phpgraph_route {
            output.push_str(&format!(
                "{}{}: parity {}/{} ({}), behavior {}/{} ({})\n",
                route.pattern,
                if route.keep_legacy {
                    " [kept on PHP]"
                } else {
                    ""
                },
                route.matched,
                route.compared,
                percent(route.matched, route.compared),
                route.covered_behaviors,
                route.behavior_count,
                percent(route.covered_behaviors, route.behavior_count)
            ));
            if route.uncovered_behaviors.is_empty() {
                output.push_str("  uncovered behaviors: none\n");
            } else {
                output.push_str(&format!(
                    "  uncovered behaviors: {}\n",
                    route.uncovered_behaviors.join("; ")
                ));
            }
            if !route.mismatch_categories.is_empty() {
                output.push_str(&format!(
                    "  mismatch categories: {}\n",
                    format_categories(&route.mismatch_categories)
                ));
            }
        } else {
            output.push_str(&format!(
                "{}: parity {}/{} ({}); behavior n/a (no phpgraph route node)\n",
                route.pattern,
                route.matched,
                route.compared,
                percent(route.matched, route.compared)
            ));
        }
    }
    if !summary.mismatch_categories.is_empty() {
        output.push_str(&format!(
            "\nMismatch classification (PHP routes; categories may overlap): {}\n",
            format_categories(&summary.mismatch_categories)
        ));
    }
    output
}

/// Framework routes (no phpgraph route node: the package's, not the app's) that Rust does not
/// match yet: keeping them on PHP is the alternative to porting framework code.
fn proposed_keep_legacy(summary: &ScoreSummary) -> Vec<&str> {
    summary
        .routes
        .iter()
        .filter(|route| {
            !route.phpgraph_route && !route.keep_legacy && route.matched < route.compared
        })
        .map(|route| route.pattern.as_str())
        .collect()
}

fn format_categories(categories: &BTreeMap<String, usize>) -> String {
    categories
        .iter()
        .map(|(category, count)| format!("{category}={count}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn percent(numerator: usize, denominator: usize) -> String {
    if denominator == 0 {
        "n/a".to_owned()
    } else {
        format!("{:.1}%", numerator as f64 * 100.0 / denominator as f64)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use futago_graph::{GraphEdge, GraphMeta, GraphNode};

    use super::{CorpusRecord, PhpGraph, ReplayResult, RouteFacts, calculate_score, format_score};

    fn graph(route: &str, alias: &str, binding: bool) -> PhpGraph {
        let mut nodes = vec![GraphNode {
            id: format!("route:{route}"),
            label: route.to_owned(),
            kind: "route".to_owned(),
            file: Some("routes/web.php".to_owned()),
            line: Some(1),
            alias: Some(alias.to_owned()),
            extra: BTreeMap::new(),
        }];
        if binding {
            nodes.push(GraphNode {
                id: "App\\Models\\Contact::resolveRouteBinding".to_owned(),
                label: "Contact::resolveRouteBinding()".to_owned(),
                kind: "method".to_owned(),
                file: Some("app/Models/Contact.php".to_owned()),
                line: Some(15),
                alias: None,
                extra: BTreeMap::new(),
            });
        }
        PhpGraph {
            version: 2,
            meta: GraphMeta::default(),
            nodes,
            edges: vec![GraphEdge {
                source: format!("route:{route}"),
                target: "App\\Http\\Controllers\\ContactsController::index".to_owned(),
                relation: "handled_by".to_owned(),
                confidence: Some("EXTRACTED".to_owned()),
                extra: BTreeMap::new(),
            }],
        }
    }

    fn corpus_record(id: &str, route: &str, target: &str, user_id: Option<u64>) -> CorpusRecord {
        CorpusRecord {
            id: id.to_owned(),
            route: route.to_owned(),
            target: target.to_owned(),
            body: None,
            user_id,
            sources: vec!["php-feature-test:fixture".to_owned()],
        }
    }

    fn replay_result(
        id: &str,
        route: &str,
        matched: Option<bool>,
        status: Option<u16>,
        skipped: Option<&str>,
    ) -> ReplayResult {
        ReplayResult {
            id: id.to_owned(),
            route: route.to_owned(),
            split: "held-out".to_owned(),
            matched,
            legacy_status: status,
            next_status: status,
            difference_paths: if matched == Some(false) {
                vec!["$.props.contacts".to_owned()]
            } else {
                Vec::new()
            },
            skipped: skipped.map(str::to_owned),
        }
    }

    #[test]
    fn kept_legacy_routes_are_excluded_from_parity_but_not_coverage() {
        let graph = graph("GET /contacts", "contacts", false);
        let corpus = vec![
            corpus_record("one", "GET|HEAD /contacts", "/contacts", Some(1)),
            corpus_record("two", "GET|HEAD /up", "/up", None),
        ];
        let results = vec![
            replay_result("one", "GET|HEAD /contacts", Some(false), Some(200), None),
            replay_result("two", "GET|HEAD /up", Some(true), Some(200), None),
        ];
        let kept = BTreeSet::from(["GET|HEAD /contacts".to_owned()]);

        let score =
            calculate_score(&graph, &corpus, &results, &kept, None).expect("score is valid");

        assert_eq!((score.held_out_matched, score.held_out_compared), (1, 1));
        assert_eq!((score.app_matched, score.app_compared), (0, 0));
        assert_eq!(
            (score.kept_legacy_matched, score.kept_legacy_compared),
            (0, 1)
        );
        assert!(score.app_behavior_count > 0);
        assert!(score.mismatch_categories.is_empty());
        let output = format_score(&score, "RealWorld");
        assert!(output.contains("GET|HEAD /contacts [kept on PHP]: parity 0/1"));
        assert!(output.contains("RealWorld PHP/Rust parity: 0/0"));
        assert!(!output.contains("Ping CRM"));
        assert!(
            !output.contains("Proposed keep_legacy"),
            "/up already matches"
        );
    }

    #[test]
    fn mismatched_framework_routes_are_proposed_for_keep_legacy() {
        let graph = graph("GET /contacts", "contacts", false);
        let corpus = vec![corpus_record(
            "csrf",
            "GET|HEAD /sanctum/csrf-cookie",
            "/sanctum/csrf-cookie",
            None,
        )];
        let results = vec![replay_result(
            "csrf",
            "GET|HEAD /sanctum/csrf-cookie",
            Some(false),
            Some(204),
            None,
        )];

        let score = calculate_score(&graph, &corpus, &results, &BTreeSet::new(), None)
            .expect("score is valid");

        assert!(format_score(&score, "RealWorld").contains(
            "Proposed keep_legacy (framework routes outside the app's code, counted in parity): GET|HEAD /sanctum/csrf-cookie;"
        ));
    }

    #[test]
    fn json_api_behaviors_come_from_route_facts() {
        let route = "PUT /api/articles/{slug}";
        let graph = graph(route, "articles.update", false);
        let facts = BTreeMap::from([(
            route.to_owned(),
            RouteFacts {
                auth: true,
                validated: true,
                authorized: true,
                finds_or_fails: true,
                idempotent: true,
                ..RouteFacts::default()
            },
        )]);
        let record = |id: &str, source: &str, user_id: Option<u64>| CorpusRecord {
            sources: vec![source.to_owned()],
            ..corpus_record(id, route, "/api/articles/second", user_id)
        };
        let corpus = vec![
            record("valid", "real-id-write:held-out:valid", Some(2)),
            record("forbidden", "real-id-write:held-out:forbidden", Some(1)),
            record("invalid", "validation-case:held-out", Some(2)),
            record("anonymous", "behavior-probe:held-out:anonymous", None),
        ];
        let results = vec![
            replay_result("valid", route, Some(true), Some(200), None),
            replay_result("forbidden", route, Some(true), Some(403), None),
            replay_result("invalid", route, Some(true), Some(422), None),
            replay_result("anonymous", route, Some(true), Some(401), None),
        ];

        let score = calculate_score(&graph, &corpus, &results, &BTreeSet::new(), Some(&facts))
            .expect("score is valid");

        let route = score.routes.first().expect("route score exists");
        assert_eq!(route.behavior_count, 9);
        assert_eq!(
            route.uncovered_behaviors,
            [
                "the lookup returns 404 for an unknown key",
                "the same write sent twice still succeeds"
            ]
        );
        let output = format_score(&score, "RealWorld");
        assert!(output.contains("routes calling authorize: 1 (owner and 403 counted)"));
    }

    #[test]
    fn held_out_parity_is_separate_from_probe_coverage_and_skips() {
        let graph = graph("GET /contacts", "contacts", false);
        let corpus = vec![
            corpus_record(
                "one",
                "GET|HEAD /contacts",
                "/contacts?search=Martin",
                Some(1),
            ),
            corpus_record("two", "GET|HEAD /contacts", "/contacts", Some(1)),
            corpus_record("three", "GET|HEAD /up", "/up", None),
        ];
        let results = vec![
            replay_result("one", "GET|HEAD /contacts", Some(false), Some(200), None),
            replay_result("two", "GET|HEAD /contacts", None, None, Some("blocked")),
            replay_result("three", "GET|HEAD /up", Some(true), Some(200), None),
        ];

        let score = calculate_score(&graph, &corpus, &results, &BTreeSet::new(), None)
            .expect("score is valid");
        let route = score
            .routes
            .iter()
            .find(|route| route.pattern == "GET|HEAD /contacts")
            .expect("route score exists");
        assert_eq!((route.matched, route.compared, route.skipped), (0, 1, 1));
        assert!(route.covered_behaviors >= 2);
        assert!(
            route
                .uncovered_behaviors
                .iter()
                .any(|behavior| behavior.contains("trashed"))
        );
        assert_eq!(score.app_compared, 1);
        assert_eq!(score.framework_skipped, 0);
        assert_eq!((score.held_out_matched, score.held_out_compared), (1, 2));
        assert_eq!(score.held_out_skipped, 1);
        assert_eq!(score.framework_compared, 1);
        assert_eq!(score.mismatch_categories.get("body/props"), Some(&1));
    }

    #[test]
    fn unknown_model_id_counts_as_binding_404_only_when_php_returns_404() {
        let graph = graph("PUT /contacts/{contact}", "contacts.update", true);
        assert_eq!(super::bound_model("/contacts/{contact}"), Some("Contact"));
        assert!(super::graph_has_binding_method(&graph, "Contact"));
        let record = corpus_record(
            "missing-contact",
            "PUT /contacts/{contact}",
            "/contacts/99999999",
            Some(1),
        );
        let result = replay_result(
            "missing-contact",
            "PUT /contacts/{contact}",
            Some(false),
            Some(404),
            None,
        );
        let score = calculate_score(&graph, &[record], &[result], &BTreeSet::new(), None)
            .expect("score is valid");
        let route = score.routes.first().expect("route score exists");
        assert!(
            !route
                .uncovered_behaviors
                .iter()
                .any(|behavior| behavior.contains("unknown identifier"))
        );

        let result = replay_result(
            "missing-contact",
            "PUT /contacts/{contact}",
            Some(false),
            Some(302),
            None,
        );
        let route_info = super::phpgraph_routes(&graph);
        let behaviors = super::behaviors_for_route(&route_info[0], &graph);
        let missing_binding = behaviors
            .iter()
            .find(|behavior| behavior.description.contains("unknown identifier"))
            .expect("missing binding behavior is inventoried");
        assert!(!super::behavior_is_covered(
            missing_binding,
            &corpus_record(
                "missing-contact",
                "PUT /contacts/{contact}",
                "/contacts/99999999",
                Some(1),
            ),
            &result
        ));
        let score = calculate_score(
            &graph,
            &[corpus_record(
                "missing-contact",
                "PUT /contacts/{contact}",
                "/contacts/99999999",
                Some(1),
            )],
            &[result],
            &BTreeSet::new(),
            None,
        )
        .expect("score is valid");
        let route = score.routes.first().expect("route score exists");
        assert!(
            route
                .uncovered_behaviors
                .iter()
                .any(|behavior| behavior.contains("unknown identifier")),
            "uncovered behaviors: {:?}",
            route.uncovered_behaviors
        );
    }

    #[test]
    fn a_guest_form_post_is_allowed_on_a_redirect_and_a_guest_page_only_on_2xx() {
        let allowed = super::Behavior {
            description: "guest middleware permits an anonymous request".to_owned(),
            probe: super::Probe::GuestRequestAllowed,
        };
        let covered = |route: &str, user_id: Option<u64>, status: u16| {
            super::behavior_is_covered(
                &allowed,
                &corpus_record("guest", route, "/register", user_id),
                &replay_result("guest", route, Some(true), Some(status), None),
            )
        };
        assert!(covered("POST /register", None, 302));
        assert!(covered("GET|HEAD /register", None, 200));
        assert!(!covered("GET|HEAD /register", None, 302));
        assert!(!covered("POST /register", Some(1), 302));
        assert!(!covered("POST /register", None, 419));
    }

    #[test]
    fn requires_a_one_to_one_current_held_out_result_set() {
        let graph = graph("GET /contacts", "contacts", false);
        let record = corpus_record("record", "GET|HEAD /contacts", "/contacts", Some(1));
        let wrong_result =
            replay_result("other", "GET|HEAD /contacts", Some(true), Some(200), None);

        assert!(
            calculate_score(&graph, &[record], &[wrong_result], &BTreeSet::new(), None).is_err()
        );
    }
}
