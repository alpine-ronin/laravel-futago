use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    env, fs,
    path::{Component, Path, PathBuf},
    process::Command,
};

use anyhow::{Context, ensure};
use futago_graph::{GraphNode, PhpGraph};
use serde_json::Value;

const GRAPH_DIRECTORY: &str = "phpgraph-out";
const RUST_LOCK_FILE: &str = "apps/next/Cargo.lock";
const KNOWN_RUNTIME_PACKAGES: &[&str] = &[
    "fakerphp/faker",
    "guzzlehttp/guzzle",
    "inertiajs/inertia-laravel",
    "laravel/framework",
    "laravel/sanctum",
    "laravel/tinker",
    "league/glide-symfony",
];
const RAW_SQL_MARKERS: &[&str] = &[
    "DB::raw(",
    "DB::select(",
    "DB::statement(",
    "DB::unprepared(",
    "selectRaw(",
    "whereRaw(",
    "orderByRaw(",
];
const GRAPH_RELATIONS: &[&str] = &[
    "calls",
    "references",
    "instantiates",
    "reads_state_of",
    "uses_trait",
    "extends",
    "implements",
];

#[derive(Debug)]
struct RouteAssessment {
    label: String,
    alias: Option<String>,
    handler: Option<String>,
    portable: bool,
    reason: String,
}

#[derive(Debug)]
struct Assessment {
    app_path: String,
    phpgraph_version: String,
    laravel_rust_version: String,
    routes: Vec<RouteAssessment>,
    package_blockers: BTreeMap<String, String>,
    dev_dependency_count: usize,
}

pub(crate) fn run_assess(php_path: &Path) -> anyhow::Result<()> {
    let root = env::current_dir().context("could not determine the current directory")?;
    let app_root = if php_path.is_absolute() {
        php_path.to_path_buf()
    } else {
        root.join(php_path)
    };
    ensure!(
        app_root.is_dir(),
        "PHP application directory does not exist: {}",
        app_root.display()
    );

    let composer_path = app_root.join("composer.json");
    let composer: Value = serde_json::from_slice(
        &fs::read(&composer_path)
            .with_context(|| format!("could not read {}", composer_path.display()))?,
    )
    .with_context(|| format!("invalid Composer JSON in {}", composer_path.display()))?;

    let graph_path = app_root.join(GRAPH_DIRECTORY).join("graph.json");
    if crate::graph_is_stale(&app_root, &graph_path)? {
        let output = Command::new("phpgraph")
            .arg("build")
            .arg(&app_root)
            .arg("-o")
            .arg(app_root.join(GRAPH_DIRECTORY))
            .output()
            .context("could not run `phpgraph`; install it and ensure it is in PATH")?;
        ensure!(
            output.status.success(),
            "phpgraph build failed with status {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    let graph = PhpGraph::from_path(&graph_path)
        .with_context(|| format!("could not load phpgraph output at {}", graph_path.display()))?;
    let laravel_rust_version = read_laravel_rust_version(&root.join(RUST_LOCK_FILE))?;
    let assessment = assess_application(
        &app_root,
        php_path.display().to_string(),
        &composer,
        &graph,
        &laravel_rust_version,
    )?;
    print!("{}", format_assessment(&assessment));
    Ok(())
}

fn read_laravel_rust_version(lock_path: &Path) -> anyhow::Result<String> {
    let lock = fs::read_to_string(lock_path).with_context(|| {
        format!(
            "could not read Laravel Rust lockfile at {}",
            lock_path.display()
        )
    })?;
    let lock: toml::Value = toml::from_str(&lock)
        .with_context(|| format!("invalid Cargo lockfile at {}", lock_path.display()))?;
    lock.get("package")
        .and_then(toml::Value::as_array)
        .and_then(|packages| {
            packages.iter().find(|package| {
                package.get("name").and_then(toml::Value::as_str) == Some("laravel-rust")
            })
        })
        .and_then(|package| package.get("version"))
        .and_then(toml::Value::as_str)
        .map(str::to_owned)
        .context("apps/next/Cargo.lock does not resolve the `laravel-rust` package")
}

fn assess_application(
    app_root: &Path,
    app_path: String,
    composer: &Value,
    graph: &PhpGraph,
    laravel_rust_version: &str,
) -> anyhow::Result<Assessment> {
    let require = dependency_names(composer, "require")?;
    let dev_dependency_count = dependency_names(composer, "require-dev")?.len();
    let package_blockers = package_blockers(&require);
    let graph_nodes: HashMap<&str, &GraphNode> = graph
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node))
        .collect();

    let mut routes = Vec::new();
    for node in graph.nodes.iter().filter(|node| node.kind == "route") {
        let handlers: Vec<&str> = graph
            .edges
            .iter()
            .filter(|edge| edge.source == node.id && edge.relation == "handled_by")
            .map(|edge| edge.target.as_str())
            .collect();
        let handler = (handlers.len() == 1).then(|| handlers[0].to_owned());
        let reason = if handlers.is_empty() {
            Some("phpgraph did not resolve a route handler".to_owned())
        } else if handlers.len() > 1 {
            Some(format!(
                "phpgraph resolved multiple handlers: {}",
                handlers.join(", ")
            ))
        } else if !package_blockers.is_empty() {
            Some(format!(
                "project-level Composer blocker(s): {}",
                package_blockers
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        } else if is_image_route(node, handlers[0]) {
            Some(image_route_blocker(&require, laravel_rust_version))
        } else {
            raw_sql_blocker(app_root, handlers[0], graph, &graph_nodes)?
        };

        let (portable, reason) = match reason {
            Some(reason) => (false, reason),
            None => (
                true,
                portable_reason(node, handlers[0], laravel_rust_version),
            ),
        };
        routes.push(RouteAssessment {
            label: node.label.clone(),
            alias: node.alias.clone(),
            handler,
            portable,
            reason,
        });
    }
    routes.sort_by(|left, right| left.label.cmp(&right.label));

    Ok(Assessment {
        app_path,
        phpgraph_version: graph
            .meta
            .phpgraph
            .as_ref()
            .and_then(|tool| tool.version.clone())
            .unwrap_or_else(|| "unknown".to_owned()),
        laravel_rust_version: laravel_rust_version.to_owned(),
        routes,
        package_blockers,
        dev_dependency_count,
    })
}

fn dependency_names(composer: &Value, section: &str) -> anyhow::Result<BTreeSet<String>> {
    let Some(value) = composer.get(section) else {
        return Ok(BTreeSet::new());
    };
    let packages = value
        .as_object()
        .with_context(|| format!("Composer `{section}` must be an object"))?;
    Ok(packages.keys().cloned().collect())
}

fn package_blockers(require: &BTreeSet<String>) -> BTreeMap<String, String> {
    let mut blockers = BTreeMap::new();
    for package in require {
        if package == "php" || package.starts_with("ext-") {
            continue;
        }
        let reason = match package.as_str() {
            "livewire/livewire" => Some(
                "Livewire's server-driven component runtime has no Laravel Rust equivalent in the local bento capability reference.",
            ),
            "filament/filament" => Some(
                "Filament is a PHP admin-panel runtime and is not represented by Laravel Rust routes or components.",
            ),
            "laravel/nova" => Some(
                "Nova is a PHP admin-panel runtime and is not represented by Laravel Rust routes or components.",
            ),
            known if KNOWN_RUNTIME_PACKAGES.contains(&known) => None,
            _ => Some(
                "no versioned Laravel Rust capability mapping is known; route usage cannot be safely inferred from Composer alone.",
            ),
        };
        if let Some(reason) = reason {
            blockers.insert(package.clone(), reason.to_owned());
        }
    }
    blockers
}

fn is_image_route(route: &GraphNode, handler: &str) -> bool {
    route.label.contains("/img/")
        || route.alias.as_deref() == Some("image")
        || handler.contains("ImagesController")
}

fn image_route_blocker(require: &BTreeSet<String>, laravel_rust_version: &str) -> String {
    let mut dependencies = Vec::new();
    for dependency in ["league/glide-symfony", "ext-gd", "ext-exif"] {
        if require.contains(dependency) {
            dependencies.push(dependency);
        }
    }
    let dependency_list = if dependencies.is_empty() {
        "PHP image-processing code".to_owned()
    } else {
        dependencies.join(", ")
    };
    format!(
        "image transformation depends on {dependency_list}; no image-transformation API or Glide equivalent was found in the Laravel Rust {laravel_rust_version} bento reference"
    )
}

fn raw_sql_blocker(
    app_root: &Path,
    handler: &str,
    graph: &PhpGraph,
    graph_nodes: &HashMap<&str, &GraphNode>,
) -> anyhow::Result<Option<String>> {
    for source_file in reachable_source_files(handler, graph, graph_nodes) {
        let Some(path) = php_source_path(app_root, &source_file) else {
            continue;
        };
        let source = match fs::read_to_string(&path) {
            Ok(source) => source,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("could not read PHP source {}", path.display()));
            }
        };
        if let Some(marker) = RAW_SQL_MARKERS
            .iter()
            .find(|marker| source.contains(**marker))
        {
            return Ok(Some(format!(
                "handler dependency uses `{}` in {} and needs manual SQL translation",
                marker.trim_end_matches('('),
                source_file
            )));
        }
    }
    Ok(None)
}

fn reachable_source_files(
    handler: &str,
    graph: &PhpGraph,
    graph_nodes: &HashMap<&str, &GraphNode>,
) -> BTreeSet<String> {
    let mut pending = VecDeque::from([handler.to_owned()]);
    let mut visited = BTreeSet::new();
    let mut files = BTreeSet::new();
    while let Some(node_id) = pending.pop_front() {
        if !visited.insert(node_id.clone()) {
            continue;
        }
        if let Some(node) = graph_nodes.get(node_id.as_str())
            && let Some(file) = &node.file
        {
            files.insert(file.clone());
        }
        for edge in graph.edges.iter().filter(|edge| {
            edge.source == node_id && GRAPH_RELATIONS.contains(&edge.relation.as_str())
        }) {
            pending.push_back(edge.target.clone());
        }
    }
    files
}

fn php_source_path(app_root: &Path, source_file: &str) -> Option<PathBuf> {
    let source = Path::new(source_file);
    if source
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return None;
    }
    let candidate = if source.is_absolute() {
        source
            .strip_prefix(app_root)
            .ok()
            .map(|relative| app_root.join(relative))?
    } else {
        app_root.join(source)
    };
    let root = app_root.canonicalize().ok()?;
    let candidate = candidate.canonicalize().ok()?;
    candidate.starts_with(root).then_some(candidate)
}

fn portable_reason(route: &GraphNode, handler: &str, version: &str) -> String {
    let mut reason = format!(
        "phpgraph resolved `{handler}`; bento documents Laravel Rust {version} routing, Inertia, model queries, validation, and session authentication"
    );
    if let Some(note) = adaptation_note(route) {
        reason.push_str("; ");
        reason.push_str(note);
    }
    if matches!(
        route.alias.as_deref(),
        Some("login" | "login.store" | "logout")
    ) {
        reason.push_str("; cross-language PHP-session compatibility still requires separate parity verification");
    }
    reason
}

fn adaptation_note(route: &GraphNode) -> Option<&'static str> {
    let alias = route.alias.as_deref()?;
    let resource = ["contacts", "organizations", "users"]
        .into_iter()
        .find(|resource| alias == *resource || alias.starts_with(&format!("{resource}.")))?;
    let path = route.label.split_once(' ').map_or("", |(_, path)| path);
    if alias == resource || alias.ends_with(".destroy") || alias.ends_with(".restore") {
        Some(
            "soft-delete filters and updates need explicit `deleted_at` handling (schema columns are supported; no model-level SoftDeletes/withTrashed API was found)",
        )
    } else if path.contains('{') {
        Some("custom PHP model-binding behavior must be reproduced and parity-tested")
    } else {
        None
    }
}

fn format_assessment(assessment: &Assessment) -> String {
    let portable = assessment
        .routes
        .iter()
        .filter(|route| route.portable)
        .count();
    let blocked = assessment.routes.len() - portable;
    let share = if assessment.routes.is_empty() {
        0.0
    } else {
        portable as f64 * 100.0 / assessment.routes.len() as f64
    };
    let mut output = format!(
        "Feasibility assessment: {}\nphpgraph: {} | Laravel Rust: {} (apps/next/Cargo.lock; bento)\nRoutes: {} | portable: {portable} ({share:.1}%) | blocked: {blocked}\n",
        assessment.app_path,
        assessment.phpgraph_version,
        assessment.laravel_rust_version,
        assessment.routes.len(),
    );
    if assessment.dev_dependency_count > 0 {
        output.push_str(&format!(
            "Composer require-dev packages excluded from runtime route scoring: {}\n",
            assessment.dev_dependency_count
        ));
    }
    if !assessment.package_blockers.is_empty() {
        output.push_str("Project-level Composer blockers:\n");
        for (package, reason) in &assessment.package_blockers {
            output.push_str(&format!("  - {package}: {reason}\n"));
        }
    }
    output.push_str("Route assessment (portable is an estimate, not proven parity):\n");
    for route in &assessment.routes {
        let status = if route.portable {
            "PORTABLE"
        } else {
            "BLOCKED"
        };
        let alias = route
            .alias
            .as_deref()
            .map_or_else(String::new, |alias| format!(" [{alias}]"));
        let handler = route.handler.as_deref().unwrap_or("unresolved handler");
        output.push_str(&format!(
            "  {status} {}{alias} -> {handler}: {}\n",
            route.label, route.reason
        ));
    }
    output.push_str(
        "\nStatic estimate only: phpgraph can miss dynamic calls and this report does not prove HTTP or data parity.\n",
    );
    output
}

#[cfg(test)]
mod tests {
    use std::{
        collections::{BTreeMap, HashMap},
        fs,
        path::Path,
        time::{SystemTime, UNIX_EPOCH},
    };

    use futago_graph::{GraphEdge, GraphMeta, GraphNode, PhpGraph};
    use serde_json::{Value, json};

    use super::{RouteAssessment, assess_application, format_assessment, raw_sql_blocker};

    fn graph(routes: &[(&str, &str, Option<&str>)]) -> PhpGraph {
        let mut nodes = Vec::new();
        let mut edges = Vec::new();
        for (label, alias, handler) in routes {
            let route_id = format!("route:{label}");
            nodes.push(GraphNode {
                id: route_id.clone(),
                label: (*label).to_owned(),
                kind: "route".to_owned(),
                file: Some("routes/web.php".to_owned()),
                line: Some(1),
                alias: Some((*alias).to_owned()),
                extra: BTreeMap::new(),
            });
            if let Some(handler) = handler {
                nodes.push(GraphNode {
                    id: (*handler).to_owned(),
                    label: (*handler).to_owned(),
                    kind: "method".to_owned(),
                    file: None,
                    line: None,
                    alias: None,
                    extra: BTreeMap::new(),
                });
                edges.push(GraphEdge {
                    source: route_id,
                    target: (*handler).to_owned(),
                    relation: "handled_by".to_owned(),
                    confidence: Some("EXTRACTED".to_owned()),
                    extra: BTreeMap::new(),
                });
            }
        }
        PhpGraph {
            version: 2,
            meta: GraphMeta::default(),
            nodes,
            edges,
        }
    }

    fn analyze(composer: Value, graph: &PhpGraph) -> super::Assessment {
        assess_application(
            Path::new("/nonexistent/php-app"),
            "fixture".to_owned(),
            &composer,
            graph,
            "0.2.0",
        )
        .expect("assessment should succeed")
    }

    fn route<'a>(assessment: &'a super::Assessment, label: &str) -> &'a RouteAssessment {
        assessment
            .routes
            .iter()
            .find(|route| route.label == label)
            .expect("route should be included")
    }

    #[test]
    fn lists_every_route_and_blocks_glide_image_processing() {
        let graph = graph(&[
            (
                "GET /",
                "dashboard",
                Some("App\\Http\\Controllers\\DashboardController::index"),
            ),
            (
                "GET /img/{path}",
                "image",
                Some("App\\Http\\Controllers\\ImagesController::show"),
            ),
        ]);
        let composer = json!({
            "require": {
                "php": "^8.2",
                "laravel/framework": "^11.0",
                "inertiajs/inertia-laravel": "^1.0",
                "league/glide-symfony": "^2.0",
                "ext-gd": "*",
                "ext-exif": "*"
            },
            "require-dev": {"phpunit/phpunit": "^11.0"}
        });

        let assessment = analyze(composer, &graph);

        assert_eq!(assessment.routes.len(), 2);
        assert!(route(&assessment, "GET /").portable);
        let image = route(&assessment, "GET /img/{path}");
        assert!(!image.portable);
        assert!(image.reason.contains("league/glide-symfony"));
        assert!(image.reason.contains("ext-gd"));
        assert!(format_assessment(&assessment).contains("portable: 1 (50.0%)"));
    }

    #[test]
    fn flags_an_unmapped_required_package_as_a_project_blocker() {
        let graph = graph(&[("GET /", "dashboard", Some("Dashboard::index"))]);
        let assessment = analyze(
            json!({
                "require": {
                    "php": "^8.2",
                    "laravel/framework": "^11.0",
                    "livewire/livewire": "^3.0",
                    "vendor/unsupported-package": "^1.0"
                }
            }),
            &graph,
        );

        assert!(!route(&assessment, "GET /").portable);
        assert!(
            assessment
                .package_blockers
                .contains_key("livewire/livewire")
        );
        assert!(
            assessment
                .package_blockers
                .contains_key("vendor/unsupported-package")
        );
        let report = format_assessment(&assessment);
        assert!(report.contains("livewire/livewire"));
        assert!(report.contains("vendor/unsupported-package"));
    }

    #[test]
    fn ignores_development_only_packages_for_route_portability() {
        let graph = graph(&[("GET /", "dashboard", Some("Dashboard::index"))]);
        let assessment = analyze(
            json!({
                "require": {"php": "^8.2", "laravel/framework": "^11.0"},
                "require-dev": {"vendor/test-helper": "^1.0"}
            }),
            &graph,
        );

        assert!(route(&assessment, "GET /").portable);
        assert!(assessment.package_blockers.is_empty());
        assert_eq!(assessment.dev_dependency_count, 1);
    }

    #[test]
    fn blocks_routes_without_one_resolved_handler() {
        let graph = graph(&[("GET /unresolved", "unresolved", None)]);
        let assessment = analyze(json!({"require": {"laravel/framework": "^11.0"}}), &graph);

        let route = route(&assessment, "GET /unresolved");
        assert!(!route.portable);
        assert!(route.reason.contains("did not resolve"));
    }

    #[test]
    fn blocks_a_handler_reaching_raw_sql_in_php_source() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should be after the Unix epoch")
            .as_nanos();
        let app_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!(
                "futago-assess-raw-sql-{}-{unique}",
                std::process::id()
            ));
        let source_path = app_root.join("app/Http/Controllers/RawController.php");
        fs::create_dir_all(source_path.parent().expect("source has a parent"))
            .expect("create PHP fixture directory");
        fs::write(
            &source_path,
            "<?php DB::table('users')->whereRaw('id > 1');",
        )
        .expect("write PHP fixture");
        let mut graph = graph(&[("GET /raw", "raw", Some("RawController::index"))]);
        graph
            .nodes
            .iter_mut()
            .find(|node| node.id == "RawController::index")
            .expect("handler node")
            .file = Some("app/Http/Controllers/RawController.php".to_owned());
        let graph_nodes = graph
            .nodes
            .iter()
            .map(|node| (node.id.as_str(), node))
            .collect::<HashMap<_, _>>();

        let result = raw_sql_blocker(&app_root, "RawController::index", &graph, &graph_nodes);
        fs::remove_dir_all(&app_root).expect("remove PHP fixture directory");
        let blocker = result
            .expect("source scan should succeed")
            .expect("raw SQL should block portability");
        assert!(blocker.contains("whereRaw"));
    }
}
