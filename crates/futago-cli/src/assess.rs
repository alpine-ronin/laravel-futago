use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    env, fs,
    path::{Component, Path, PathBuf},
    process::Command,
};

use anyhow::{Context, bail, ensure};
use futago_graph::{GraphNode, PhpGraph};

use crate::inline_route::InlineRoute;
use serde::Deserialize;
use serde_json::Value;

const GRAPH_DIRECTORY: &str = "phpgraph-out";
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

/// A Composer package with no Laravel Rust equivalent, and how to find the routes it reaches.
struct NonPortablePackage {
    name: &'static str,
    reason: &'static str,
    /// Blocks every route until a decision is recorded, because its effect is not route-local.
    project_wide: bool,
    /// Path prefixes of routes the package registers itself (absent from phpgraph).
    path_prefixes: &'static [&'static str],
    /// Namespace searched in the PHP files reachable from a route handler.
    source_marker: Option<&'static str>,
}

const NON_PORTABLE_PACKAGES: &[NonPortablePackage] = &[
    NonPortablePackage {
        name: "league/glide-symfony",
        reason: "Glide's on-the-fly image transformation has no Laravel Rust equivalent in the bento reference",
        project_wide: false,
        path_prefixes: &[],
        source_marker: Some("League\\Glide\\"),
    },
    NonPortablePackage {
        name: "spatie/laravel-ignition",
        reason: "Ignition's debug error pages and solution runner are a PHP development tool, not application behaviour",
        project_wide: false,
        path_prefixes: &["/_ignition/"],
        source_marker: None,
    },
    NonPortablePackage {
        name: "darkaonline/l5-swagger",
        reason: "L5-Swagger generates OpenAPI documentation from PHP annotations and serves Swagger UI; Laravel Rust has no equivalent",
        project_wide: false,
        path_prefixes: &["/api/documentation", "/api/oauth2-callback", "/docs/"],
        source_marker: None,
    },
    NonPortablePackage {
        name: "livewire/livewire",
        reason: "Livewire's server-driven component runtime has no Laravel Rust equivalent in the local bento capability reference.",
        project_wide: true,
        path_prefixes: &["/livewire/"],
        source_marker: Some("Livewire\\"),
    },
    NonPortablePackage {
        name: "filament/filament",
        reason: "Filament is a PHP admin-panel runtime and is not represented by Laravel Rust routes or components.",
        project_wide: true,
        path_prefixes: &["/filament/"],
        source_marker: Some("Filament\\"),
    },
    NonPortablePackage {
        name: "laravel/nova",
        reason: "Nova is a PHP admin-panel runtime and is not represented by Laravel Rust routes or components.",
        project_wide: true,
        path_prefixes: &["/nova/", "/nova-api/"],
        source_marker: Some("Laravel\\Nova\\"),
    },
];

/// The decision recorded in `futago.toml` for a non-portable package.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PackageDecision {
    /// The routes are ported by hand; the package no longer blocks them.
    Port,
    /// The routes stay served by PHP (`keep_legacy = true` on each route).
    KeepLegacy,
    /// The routes are dropped from the migration and never ported.
    Exclude,
}

impl PackageDecision {
    fn label(self) -> &'static str {
        match self {
            Self::Port => "port",
            Self::KeepLegacy => "keep_legacy",
            Self::Exclude => "exclude",
        }
    }
}

/// The parts of `futago.toml` the assessment reads; other tables are ignored here.
#[derive(Debug, Default, Deserialize)]
struct MigrationConfig {
    #[serde(default)]
    packages: Vec<PackageEntry>,
    #[serde(default)]
    routes: Vec<ConfigRoute>,
}

#[derive(Debug, Deserialize)]
struct PackageEntry {
    name: String,
    decision: PackageDecision,
}

#[derive(Debug, Deserialize)]
struct ConfigRoute {
    pattern: String,
    #[serde(default)]
    keep_legacy: bool,
}

impl MigrationConfig {
    fn decision(&self, package: &str) -> Option<PackageDecision> {
        self.packages
            .iter()
            .find(|entry| entry.name == package)
            .map(|entry| entry.decision)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RouteStatus {
    Portable,
    Blocked,
    KeptOnPhp,
    Excluded,
}

#[derive(Debug)]
struct RouteAssessment {
    label: String,
    alias: Option<String>,
    handler: Option<String>,
    status: RouteStatus,
    reason: String,
}

#[derive(Debug)]
struct PackageFinding {
    name: String,
    dev: bool,
    reason: String,
    decision: Option<PackageDecision>,
    routes: BTreeSet<String>,
    warnings: Vec<String>,
}

#[derive(Debug)]
struct Assessment {
    app_path: String,
    phpgraph_version: String,
    laravel_rust_version: String,
    routes: Vec<RouteAssessment>,
    package_blockers: BTreeMap<String, String>,
    packages: Vec<PackageFinding>,
    dev_dependency_count: usize,
}

impl Assessment {
    fn undecided_packages(&self) -> Vec<&str> {
        self.packages
            .iter()
            .filter(|package| package.decision.is_none())
            .map(|package| package.name.as_str())
            .collect()
    }
}

pub(crate) fn run_assess(php_path: &Path) -> anyhow::Result<()> {
    let root = env::current_dir().context("could not determine the current directory")?;
    let app_root = if php_path.is_absolute() {
        php_path.to_path_buf()
    } else {
        root.join(php_path)
    };
    let assessment = assess_path(&root, &app_root, php_path.display().to_string())?;
    print!("{}", format_assessment(&assessment));
    Ok(())
}

/// Refuses to port a route before every non-portable package has a decision, or when a
/// decision keeps the route on PHP or excludes it.
pub(crate) fn ensure_route_decided(root: &Path, route_label: &str) -> anyhow::Result<()> {
    let app = crate::app::AppConfig::load()?;
    let app_root = root.join(&app.legacy);
    let assessment = assess_path(root, &app_root, app.legacy.display().to_string())?;
    let undecided = assessment.undecided_packages();
    ensure!(
        undecided.is_empty(),
        "non-portable package(s) without a decision: {}; run `futago assess {}` and record `port`, `keep_legacy` or `exclude` for each in a [[packages]] entry of {} before porting",
        undecided.join(", "),
        app.legacy.display(),
        crate::commands::config_path().display()
    );
    if let Some(route) = assessment
        .routes
        .iter()
        .find(|route| route.label == route_label)
        && matches!(route.status, RouteStatus::KeptOnPhp | RouteStatus::Excluded)
    {
        bail!("route `{route_label}` is not ported: {}", route.reason);
    }
    Ok(())
}

fn assess_path(root: &Path, app_root: &Path, app_path: String) -> anyhow::Result<Assessment> {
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
    if crate::graph_is_stale(app_root, &graph_path)? {
        let output = Command::new("phpgraph")
            .arg("build")
            .arg(app_root)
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
    let next = crate::app::AppConfig::load()?.next;
    let laravel_rust_version = read_laravel_rust_version(&root.join(next).join("Cargo.lock"))?;
    let config = read_migration_config(&root.join(crate::commands::config_path()))?;
    assess_application(
        app_root,
        app_path,
        &composer,
        &graph,
        &laravel_rust_version,
        &config,
    )
}

fn read_migration_config(path: &Path) -> anyhow::Result<MigrationConfig> {
    let source = match fs::read_to_string(path) {
        Ok(source) => source,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(MigrationConfig::default());
        }
        Err(error) => {
            return Err(error).with_context(|| format!("could not read {}", path.display()));
        }
    };
    let config: MigrationConfig = toml::from_str(&source)
        .with_context(|| format!("invalid package decisions in {}", path.display()))?;
    let mut names = BTreeSet::new();
    for entry in &config.packages {
        ensure!(
            names.insert(entry.name.as_str()),
            "duplicate [[packages]] entry `{}` in {}",
            entry.name,
            path.display()
        );
    }
    Ok(config)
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
        .with_context(|| {
            format!(
                "{} does not resolve the `laravel-rust` package",
                lock_path.display()
            )
        })
}

fn assess_application(
    app_root: &Path,
    app_path: String,
    composer: &Value,
    graph: &PhpGraph,
    laravel_rust_version: &str,
    config: &MigrationConfig,
) -> anyhow::Result<Assessment> {
    let require = dependency_names(composer, "require")?;
    let require_dev = dependency_names(composer, "require-dev")?;
    let package_blockers = package_blockers(&require, config);
    let present_packages: Vec<&NonPortablePackage> = NON_PORTABLE_PACKAGES
        .iter()
        .filter(|package| require.contains(package.name) || require_dev.contains(package.name))
        .collect();
    let mut packages: Vec<PackageFinding> = present_packages
        .iter()
        .map(|package| PackageFinding {
            name: package.name.to_owned(),
            dev: !require.contains(package.name),
            reason: package.reason.to_owned(),
            decision: config.decision(package.name),
            routes: BTreeSet::new(),
            warnings: Vec::new(),
        })
        .collect();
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
        let inline = if handlers.is_empty() {
            InlineRoute::read(app_root, node)
        } else {
            None
        };
        let handler = match (&handlers[..], &inline) {
            ([handler], _) => Some((*handler).to_owned()),
            ([], Some(inline)) => Some(inline.label()),
            _ => None,
        };
        let sources = match (&handlers[..], &inline) {
            ([handler], _) => read_reachable_sources(app_root, handler, graph, &graph_nodes)?,
            ([], Some(inline)) => vec![(inline.location.clone(), inline.source.clone())],
            _ => Vec::new(),
        };
        let path = route_path(&node.label);
        let reaching: Vec<usize> = present_packages
            .iter()
            .enumerate()
            .filter(|(_, package)| {
                package
                    .path_prefixes
                    .iter()
                    .any(|prefix| path.starts_with(prefix))
                    || (package.name == "league/glide-symfony"
                        && handler
                            .as_deref()
                            .is_some_and(|handler| is_image_route(node, handler)))
                    || package.source_marker.is_some_and(|marker| {
                        sources.iter().any(|(_, source)| source.contains(marker))
                    })
            })
            .map(|(index, _)| index)
            .collect();
        for index in &reaching {
            packages[*index].routes.insert(node.label.clone());
        }

        let decided = |wanted: PackageDecision| {
            reaching
                .iter()
                .map(|index| &packages[*index])
                .find(|package| package.decision == Some(wanted))
                .map(|package| package.name.clone())
        };
        let undecided: Vec<&str> = reaching
            .iter()
            .map(|index| &packages[*index])
            .filter(|package| package.decision.is_none())
            .map(|package| package.name.as_str())
            .collect();
        let ported: Vec<&str> = reaching
            .iter()
            .map(|index| &packages[*index])
            .filter(|package| package.decision == Some(PackageDecision::Port))
            .map(|package| package.name.as_str())
            .collect();

        let (status, reason) = if let Some(package) = decided(PackageDecision::KeepLegacy) {
            (
                RouteStatus::KeptOnPhp,
                format!("kept on PHP by the `keep_legacy` decision for {package}"),
            )
        } else if let Some(package) = decided(PackageDecision::Exclude) {
            (
                RouteStatus::Excluded,
                format!("excluded from the migration by the decision for {package}"),
            )
        } else {
            let handler_name = handler.as_deref().unwrap_or_default();
            let blocker = if handler.is_none() && handlers.is_empty() {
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
            } else if !undecided.is_empty() {
                Some(format!(
                    "reached by non-portable package(s) {} without a decision (port, keep_legacy or exclude){}",
                    undecided.join(", "),
                    if is_image_route(node, handler_name) {
                        format!("; {}", image_route_blocker(&require, laravel_rust_version))
                    } else {
                        String::new()
                    }
                ))
            } else if ported.is_empty() && is_image_route(node, handler_name) {
                Some(image_route_blocker(&require, laravel_rust_version))
            } else {
                raw_sql_in(&sources)
            };
            match blocker {
                Some(reason) => (RouteStatus::Blocked, reason),
                None => {
                    let mut reason = match &inline {
                        Some(_) => format!(
                            "handled in the route file, no controller; bento documents Laravel Rust {laravel_rust_version} routing and responses"
                        ),
                        None => portable_reason(node, handlers[0], laravel_rust_version),
                    };
                    if !ported.is_empty() {
                        reason
                            .push_str(&format!("; manual port decided for {}", ported.join(", ")));
                    }
                    (RouteStatus::Portable, reason)
                }
            }
        };
        routes.push(RouteAssessment {
            label: node.label.clone(),
            alias: node.alias.clone(),
            handler,
            status,
            reason,
        });
    }
    routes.sort_by(|left, right| left.label.cmp(&right.label));

    let graph_paths: BTreeSet<&str> = routes
        .iter()
        .map(|route| route_path(&route.label))
        .collect();
    for (package, finding) in present_packages.iter().zip(packages.iter_mut()) {
        for route in config.routes.iter().filter(|route| {
            let path = route_path(&route.pattern);
            !graph_paths.contains(path)
                && package
                    .path_prefixes
                    .iter()
                    .any(|prefix| path.starts_with(prefix))
        }) {
            finding.routes.insert(route.pattern.clone());
        }
        if finding.decision == Some(PackageDecision::KeepLegacy) {
            let reached_paths: BTreeSet<&str> = finding
                .routes
                .iter()
                .map(|route| route_path(route))
                .collect();
            for route in config.routes.iter().filter(|route| {
                !route.keep_legacy && reached_paths.contains(route_path(&route.pattern))
            }) {
                finding.warnings.push(format!(
                    "route `{}` in futago.toml should carry keep_legacy = true",
                    route.pattern
                ));
            }
        }
    }

    for package in &require {
        let uncatalogued = !(package == "php"
            || package.starts_with("ext-")
            || KNOWN_RUNTIME_PACKAGES.contains(&package.as_str())
            || NON_PORTABLE_PACKAGES
                .iter()
                .any(|candidate| candidate.name == package));
        if uncatalogued {
            packages.push(PackageFinding {
                name: package.clone(),
                dev: false,
                reason: "no versioned Laravel Rust capability mapping is known; the routes it reaches cannot be inferred".to_owned(),
                decision: config.decision(package),
                routes: BTreeSet::new(),
                warnings: Vec::new(),
            });
        }
    }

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
        packages,
        dev_dependency_count: require_dev.len(),
    })
}

fn route_path(label: &str) -> &str {
    label.split_once(' ').map_or(label, |(_, path)| path)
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

fn package_blockers(
    require: &BTreeSet<String>,
    config: &MigrationConfig,
) -> BTreeMap<String, String> {
    let mut blockers = BTreeMap::new();
    for package in require {
        if package == "php" || package.starts_with("ext-") || config.decision(package).is_some() {
            continue;
        }
        let catalogued = NON_PORTABLE_PACKAGES
            .iter()
            .find(|candidate| candidate.name == package);
        let reason = match catalogued {
            Some(candidate) if candidate.project_wide => Some(candidate.reason),
            Some(_) => None,
            None if KNOWN_RUNTIME_PACKAGES.contains(&package.as_str()) => None,
            None => Some(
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

/// Reads the PHP files reachable from a handler through phpgraph relations, as (file, source).
fn read_reachable_sources(
    app_root: &Path,
    handler: &str,
    graph: &PhpGraph,
    graph_nodes: &HashMap<&str, &GraphNode>,
) -> anyhow::Result<Vec<(String, String)>> {
    let mut sources = Vec::new();
    for source_file in reachable_source_files(handler, graph, graph_nodes) {
        let Some(path) = php_source_path(app_root, &source_file) else {
            continue;
        };
        match fs::read_to_string(&path) {
            Ok(source) => sources.push((source_file, source)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("could not read PHP source {}", path.display()));
            }
        }
    }
    Ok(sources)
}

fn raw_sql_in(sources: &[(String, String)]) -> Option<String> {
    sources.iter().find_map(|(source_file, source)| {
        RAW_SQL_MARKERS
            .iter()
            .find(|marker| source.contains(**marker))
            .map(|marker| {
                format!(
                    "handler dependency uses `{}` in {} and needs manual SQL translation",
                    marker.trim_end_matches('('),
                    source_file
                )
            })
    })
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
    let count = |status: RouteStatus| {
        assessment
            .routes
            .iter()
            .filter(|route| route.status == status)
            .count()
    };
    let portable = count(RouteStatus::Portable);
    let blocked = count(RouteStatus::Blocked);
    let kept = count(RouteStatus::KeptOnPhp);
    let excluded = count(RouteStatus::Excluded);
    let to_migrate = portable + blocked;
    let share = if to_migrate == 0 {
        0.0
    } else {
        portable as f64 * 100.0 / to_migrate as f64
    };
    let mut output = format!(
        "Feasibility assessment: {}\nphpgraph: {} | Laravel Rust: {} (Cargo.lock; bento)\nRoutes: {} | to migrate: {to_migrate} | portable: {portable} ({share:.1}%) | blocked: {blocked} | kept on PHP: {kept} | excluded: {excluded}\n",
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
    if !assessment.packages.is_empty() {
        output.push_str(
            "Non-portable packages (decision per package in futago.toml [[packages]]: port, keep_legacy or exclude):\n",
        );
        for package in &assessment.packages {
            let decision = package
                .decision
                .map_or("DECISION NEEDED", PackageDecision::label);
            let dev = if package.dev { " (require-dev)" } else { "" };
            let routes = if package.routes.is_empty() {
                "no route found".to_owned()
            } else {
                package
                    .routes
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            output.push_str(&format!(
                "  - {}{dev}: {decision} | routes: {routes}\n    {}\n",
                package.name, package.reason
            ));
            for warning in &package.warnings {
                output.push_str(&format!("    warning: {warning}\n"));
            }
        }
        let undecided = assessment.undecided_packages();
        if !undecided.is_empty() {
            output.push_str(&format!(
                "Decision needed before `futago port`: {}\n",
                undecided.join(", ")
            ));
        }
    }
    output.push_str("Route assessment (portable is an estimate, not proven parity):\n");
    for route in &assessment.routes {
        let status = match route.status {
            RouteStatus::Portable => "PORTABLE",
            RouteStatus::Blocked => "BLOCKED",
            RouteStatus::KeptOnPhp => "KEPT_ON_PHP",
            RouteStatus::Excluded => "EXCLUDED",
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

    use super::{
        MigrationConfig, RouteAssessment, RouteStatus, assess_application, format_assessment,
        raw_sql_in, read_migration_config, read_reachable_sources,
    };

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
        analyze_with(composer, graph, "")
    }

    fn analyze_with(composer: Value, graph: &PhpGraph, config: &str) -> super::Assessment {
        let config: MigrationConfig = toml::from_str(config).expect("valid decisions");
        assess_application(
            Path::new("/nonexistent/php-app"),
            "fixture".to_owned(),
            &composer,
            graph,
            "0.2.0",
            &config,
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
        assert_eq!(route(&assessment, "GET /").status, RouteStatus::Portable);
        let image = route(&assessment, "GET /img/{path}");
        assert_eq!(image.status, RouteStatus::Blocked);
        assert!(image.reason.contains("league/glide-symfony"));
        assert!(image.reason.contains("ext-gd"));
        let report = format_assessment(&assessment);
        assert!(report.contains("portable: 1 (50.0%)"));
        assert!(report.contains("league/glide-symfony: DECISION NEEDED | routes: GET /img/{path}"));
        assert_eq!(assessment.undecided_packages(), ["league/glide-symfony"]);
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

        assert_eq!(route(&assessment, "GET /").status, RouteStatus::Blocked);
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

        assert_eq!(route(&assessment, "GET /").status, RouteStatus::Portable);
        assert!(assessment.package_blockers.is_empty());
        assert_eq!(assessment.dev_dependency_count, 1);
    }

    #[test]
    fn blocks_routes_without_one_resolved_handler() {
        let graph = graph(&[("GET /unresolved", "unresolved", None)]);
        let assessment = analyze(json!({"require": {"laravel/framework": "^11.0"}}), &graph);

        let route = route(&assessment, "GET /unresolved");
        assert_eq!(route.status, RouteStatus::Blocked);
        assert!(route.reason.contains("did not resolve"));
    }

    #[test]
    fn a_closure_route_is_portable_and_a_raw_query_in_it_blocks() {
        let root =
            std::env::temp_dir().join(format!("futago-assess-closure-{}", std::process::id()));
        fs::create_dir_all(root.join("routes")).expect("routes directory");
        fs::write(
            root.join("routes/web.php"),
            "Route::get('/', function () {\n    return view('welcome');\n});\n",
        )
        .expect("route file");
        let graph = graph(&[("GET /", "home", None)]);
        let assessment = assess_application(
            &root,
            "fixture".to_owned(),
            &json!({"require": {"laravel/framework": "^12.0"}}),
            &graph,
            "0.2.0",
            &MigrationConfig::default(),
        )
        .expect("assessment");
        let home = route(&assessment, "GET /");
        assert_eq!(home.status, RouteStatus::Portable);
        assert_eq!(home.handler.as_deref(), Some("closure at routes/web.php:1"));

        fs::write(
            root.join("routes/web.php"),
            "Route::get('/', function () {\n    return DB::select('select 1');\n});\n",
        )
        .expect("route file");
        let assessment = assess_application(
            &root,
            "fixture".to_owned(),
            &json!({"require": {"laravel/framework": "^12.0"}}),
            &graph,
            "0.2.0",
            &MigrationConfig::default(),
        )
        .expect("assessment");
        assert_eq!(route(&assessment, "GET /").status, RouteStatus::Blocked);
        fs::remove_dir_all(root).expect("cleanup");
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

        let result =
            read_reachable_sources(&app_root, "RawController::index", &graph, &graph_nodes);
        fs::remove_dir_all(&app_root).expect("remove PHP fixture directory");
        let sources = result.expect("source scan should succeed");
        let blocker = raw_sql_in(&sources).expect("raw SQL should block portability");
        assert!(blocker.contains("whereRaw"));
    }

    fn glide_fixture() -> (PhpGraph, Value) {
        (
            graph(&[
                ("GET /", "dashboard", Some("DashboardController::index")),
                ("GET /img/{path}", "image", Some("ImagesController::show")),
            ]),
            json!({
                "require": {"laravel/framework": "^11.0", "league/glide-symfony": "^2.0"},
                "require-dev": {"spatie/laravel-ignition": "^2.4"}
            }),
        )
    }

    #[test]
    fn keep_legacy_decision_keeps_the_package_routes_on_php() {
        let (graph, composer) = glide_fixture();
        let assessment = analyze_with(
            composer,
            &graph,
            r#"
[[packages]]
name = "league/glide-symfony"
decision = "keep_legacy"

[[packages]]
name = "spatie/laravel-ignition"
decision = "keep_legacy"

[[routes]]
pattern = "GET|HEAD /img/{path}"
mode = "legacy"

[[routes]]
pattern = "GET|HEAD /_ignition/health-check"
mode = "legacy"
keep_legacy = true
"#,
        );

        let image = route(&assessment, "GET /img/{path}");
        assert_eq!(image.status, RouteStatus::KeptOnPhp);
        assert!(image.reason.contains("league/glide-symfony"));
        assert!(assessment.undecided_packages().is_empty());
        let report = format_assessment(&assessment);
        assert!(
            report.contains("to migrate: 1 | portable: 1 (100.0%) | blocked: 0 | kept on PHP: 1")
        );
        assert!(report.contains(
            "spatie/laravel-ignition (require-dev): keep_legacy | routes: GET|HEAD /_ignition/health-check"
        ));
        assert!(report.contains(
            "warning: route `GET|HEAD /img/{path}` in futago.toml should carry keep_legacy = true"
        ));
    }

    #[test]
    fn l5_swagger_routes_are_found_by_path_and_need_a_decision() {
        let graph = graph(&[("GET /api/tags", "tags", Some("TagsController::list"))]);
        let composer = json!({
            "require": {"laravel/framework": "^9.11", "darkaonline/l5-swagger": "^8.3"}
        });
        let routes = r#"
[[routes]]
pattern = "GET|HEAD /api/documentation"
mode = "legacy"

[[routes]]
pattern = "GET|HEAD /docs/{jsonFile?}"
mode = "legacy"
"#;

        let undecided = analyze_with(composer.clone(), &graph, routes);
        assert_eq!(
            undecided.undecided_packages(),
            vec!["darkaonline/l5-swagger"]
        );
        assert_eq!(
            route(&undecided, "GET /api/tags").status,
            RouteStatus::Portable
        );
        assert!(format_assessment(&undecided).contains(
            "darkaonline/l5-swagger: DECISION NEEDED | routes: GET|HEAD /api/documentation, GET|HEAD /docs/{jsonFile?}"
        ));

        let decided = analyze_with(
            composer,
            &graph,
            &format!(
                "[[packages]]\nname = \"darkaonline/l5-swagger\"\ndecision = \"keep_legacy\"\n{routes}"
            ),
        );
        assert!(decided.undecided_packages().is_empty());
        assert!(!format_assessment(&decided).contains("Project-level Composer blockers"));
    }

    #[test]
    fn port_and_exclude_decisions_change_the_route_status() {
        let (graph, composer) = glide_fixture();
        let ported = analyze_with(
            composer.clone(),
            &graph,
            "[[packages]]\nname = \"league/glide-symfony\"\ndecision = \"port\"\n",
        );
        let image = route(&ported, "GET /img/{path}");
        assert_eq!(image.status, RouteStatus::Portable);
        assert!(
            image
                .reason
                .contains("manual port decided for league/glide-symfony")
        );
        assert_eq!(ported.undecided_packages(), ["spatie/laravel-ignition"]);

        let excluded = analyze_with(
            composer,
            &graph,
            "[[packages]]\nname = \"league/glide-symfony\"\ndecision = \"exclude\"\n",
        );
        assert_eq!(
            route(&excluded, "GET /img/{path}").status,
            RouteStatus::Excluded
        );
    }

    #[test]
    fn a_decision_lifts_a_project_wide_package_blocker() {
        let graph = graph(&[("GET /", "dashboard", Some("Dashboard::index"))]);
        let composer = json!({
            "require": {"laravel/framework": "^11.0", "livewire/livewire": "^3.0", "vendor/unknown": "^1.0"}
        });
        let undecided = analyze(composer.clone(), &graph);
        assert_eq!(
            undecided.undecided_packages(),
            ["livewire/livewire", "vendor/unknown"]
        );

        let decided = analyze_with(
            composer,
            &graph,
            "[[packages]]\nname = \"livewire/livewire\"\ndecision = \"keep_legacy\"\n\n[[packages]]\nname = \"vendor/unknown\"\ndecision = \"port\"\n",
        );
        assert!(decided.package_blockers.is_empty());
        assert_eq!(route(&decided, "GET /").status, RouteStatus::Portable);
    }

    #[test]
    fn decisions_file_rejects_duplicates_and_unknown_decisions() {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("futago-assess-decisions-{}", std::process::id()));
        fs::create_dir_all(&directory).expect("create fixture directory");
        let path = directory.join("futago.toml");
        let entry = "[[packages]]\nname = \"league/glide-symfony\"\ndecision = \"keep_legacy\"\n";
        fs::write(&path, format!("{entry}{entry}")).expect("write fixture");
        let duplicate = read_migration_config(&path);
        fs::write(&path, entry.replace("keep_legacy", "maybe")).expect("write fixture");
        let unknown = read_migration_config(&path);
        let missing = read_migration_config(&directory.join("absent.toml"));
        fs::remove_dir_all(&directory).expect("remove fixture directory");

        assert!(duplicate.is_err());
        assert!(unknown.is_err());
        assert!(
            missing
                .expect("missing file means no decision")
                .packages
                .is_empty()
        );
    }
}
