use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, ensure};
use futago_diff::{CapturedResponse, DiffConfig, DiffOutcome, Differ, Difference};
use futago_graph::{GraphNode, PhpGraph};
use futago_proxy::{
    ComparisonStore, IDENTITY_HEADER, IdentitySigner, ProxyConfig, RequestCoverage,
};
use hmac::{Hmac, KeyInit, Mac};
use reqwest::{
    Client, Method, Url,
    header::{HeaderMap, HeaderName, HeaderValue, SET_COOKIE},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha1::{Digest, Sha1};
use sha2::Sha256;

use crate::app::{AppConfig, AuthMode, Frontend};

const COMPARISON_DATABASE: &str = ".futago/comparisons.sqlite";
const CORPUS_FORMAT_VERSION: u32 = 1;
const MAX_HAR_BODY_BYTES: usize = 64 * 1024;
const MAX_RESPONSE_BODY_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct CorpusOptions {
    pub har_files: Vec<PathBuf>,
    pub output_directory: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReplaySplit {
    Train,
    HeldOut,
    All,
}

#[derive(Debug, Clone)]
pub(crate) struct ReplayOptions {
    pub corpus_directory: Option<PathBuf>,
    pub split: ReplaySplit,
    pub legacy_url: Option<String>,
    pub next_url: Option<String>,
    pub allow_writes: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum StoredSplit {
    Train,
    HeldOut,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CorpusRecord {
    id: String,
    route: String,
    method: String,
    target: String,
    headers: BTreeMap<String, String>,
    body: Option<String>,
    user_id: Option<u64>,
    sources: Vec<String>,
    split: StoredSplit,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ReplayResult {
    id: String,
    route: String,
    split: StoredSplit,
    matched: Option<bool>,
    legacy_status: Option<u16>,
    next_status: Option<u16>,
    difference_paths: Vec<String>,
    skipped: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CorpusManifest {
    format_version: u32,
    routes: Vec<String>,
    train_records: usize,
    held_out_records: usize,
    source_counts: BTreeMap<String, usize>,
}

#[derive(Debug, Clone)]
struct RequestDraft {
    key: String,
    route: String,
    method: String,
    target: String,
    headers: BTreeMap<String, String>,
    body: Option<String>,
    user_id: Option<u64>,
    sources: BTreeSet<String>,
}

struct RequestMetadata {
    headers: BTreeMap<String, String>,
    body: Option<String>,
    user_id: Option<u64>,
    source: String,
}

#[derive(Debug, Default)]
struct CorpusBuilder {
    requests: BTreeMap<String, RequestDraft>,
}

#[derive(Debug, Clone)]
struct RouteSpec {
    pattern: String,
    path: String,
    methods: Vec<String>,
    handlers: BTreeSet<String>,
    inventory_source: &'static str,
}

impl CorpusBuilder {
    fn add(&mut self, route: &str, method: &str, target: &str, metadata: RequestMetadata) {
        let RequestMetadata {
            headers,
            body,
            user_id,
            source,
        } = metadata;
        let key = serde_json::to_string(&(route, method, target, &headers, &body, user_id))
            .expect("a request key is serializable");
        let request = self
            .requests
            .entry(key.clone())
            .or_insert_with(|| RequestDraft {
                key,
                route: route.to_owned(),
                method: method.to_owned(),
                target: target.to_owned(),
                headers,
                body,
                user_id,
                sources: BTreeSet::new(),
            });
        request.sources.insert(source);
    }
}

pub(crate) fn run_corpus(options: CorpusOptions) -> anyhow::Result<()> {
    let root = env::current_dir().context("could not determine the current directory")?;
    let app = AppConfig::load()?;
    let graph_path = root.join(app.graph_file());
    let graph = PhpGraph::from_path(&graph_path)
        .with_context(|| format!("could not load phpgraph output at {}", graph_path.display()))?;
    let mut routes = route_specs(&graph);
    let config_path = crate::commands::config_path();
    let proxy_config = ProxyConfig::from_path(&config_path)
        .with_context(|| format!("could not load route config at {}", config_path.display()))?;
    add_configured_routes(&mut routes, &proxy_config);
    ensure!(!routes.is_empty(), "phpgraph contains no route nodes");

    let mut builder = CorpusBuilder::default();
    add_route_probes(&mut builder, &routes);
    let legacy = root.join(&app.legacy);
    add_feature_test_requests(&mut builder, &legacy, &routes)?;
    add_traffic_harness_requests(&mut builder, &root, &routes)?;
    add_form_request_cases(&mut builder, &legacy, &graph, &routes)?;
    let seeds = Seeds {
        root: &root,
        app: &app,
    };
    add_real_id_write_probes(&mut builder, &legacy, &graph, &routes, &seeds)?;
    add_authorized_read_probes(&mut builder, &legacy, &graph, &routes, &seeds)?;
    add_behavior_probes(&mut builder, &legacy, &graph, &routes, &seeds)?;
    for har_file in &options.har_files {
        let path = resolve_path(&root, har_file);
        add_har_requests(&mut builder, &path, &routes)?;
    }
    if app.frontend == Frontend::Json {
        let wrap_keys = json_wrap_keys(&legacy, &graph, &routes)?;
        let route_values = route_key_values(&root, &app)?;
        builder = as_json_api(builder, &wrap_keys, &route_values);
    }

    let records = split_requests(builder, &routes)?;
    let output_directory = resolve_path(
        &root,
        options.output_directory.as_deref().unwrap_or(&app.corpus),
    );
    let manifest = write_corpus(&output_directory, &routes, &records)?;

    println!(
        "Corpus: {} routes, {} train requests, {} held-out requests ({})",
        manifest.routes.len(),
        manifest.train_records,
        manifest.held_out_records,
        output_directory.display()
    );
    for (source, count) in manifest.source_counts {
        println!("  {source}: {count}");
    }
    Ok(())
}

pub(crate) async fn run_replay(options: ReplayOptions) -> anyhow::Result<()> {
    let root = env::current_dir().context("could not determine the current directory")?;
    let app = AppConfig::load()?;
    let corpus_directory = resolve_path(
        &root,
        options.corpus_directory.as_deref().unwrap_or(&app.corpus),
    );
    let manifest_path = corpus_directory.join("manifest.json");
    let manifest: CorpusManifest = serde_json::from_slice(
        &fs::read(&manifest_path)
            .with_context(|| format!("could not read {}", manifest_path.display()))?,
    )
    .with_context(|| format!("could not parse {}", manifest_path.display()))?;
    ensure!(
        manifest.format_version == CORPUS_FORMAT_VERSION,
        "unsupported corpus format {}; expected {}",
        manifest.format_version,
        CORPUS_FORMAT_VERSION
    );

    let mut records = Vec::new();
    match options.split {
        ReplaySplit::Train => records.extend(read_records(
            &corpus_directory.join("train.jsonl"),
            StoredSplit::Train,
        )?),
        ReplaySplit::HeldOut => records.extend(read_records(
            &corpus_directory.join("held-out.jsonl"),
            StoredSplit::HeldOut,
        )?),
        ReplaySplit::All => {
            records.extend(read_records(
                &corpus_directory.join("train.jsonl"),
                StoredSplit::Train,
            )?);
            records.extend(read_records(
                &corpus_directory.join("held-out.jsonl"),
                StoredSplit::HeldOut,
            )?);
        }
    }
    ensure!(!records.is_empty(), "the selected corpus split is empty");
    let mut skipped_results = Vec::new();
    let mut replay_records = Vec::new();
    for record in records {
        let skip_reason = if is_blocked_route(&record.route) {
            Some("blocked mutation route")
        } else if !options.allow_writes && !safe_to_replay(&record) {
            Some("potentially mutating request requires --allow-writes")
        } else {
            None
        };
        if let Some(reason) = skip_reason {
            skipped_results.push(ReplayResult {
                id: record.id,
                route: record.route,
                split: record.split,
                matched: None,
                legacy_status: None,
                next_status: None,
                difference_paths: Vec::new(),
                skipped: Some(reason.to_owned()),
            });
        } else {
            replay_records.push(record);
        }
    }
    let skipped_requests = skipped_results.len();
    let mut records = replay_records;
    // Writes run last, each on fresh copies, so reads see the seeded data.
    records.sort_by_key(|record| !is_read(&record.method));
    let environment_ports = if options.allow_writes {
        Some(crate::environment::running_ports(&root).context(
            "`--allow-writes` resets the disposable databases before each write; run `futago env up` first",
        )?)
    } else {
        None
    };
    ensure!(
        !records.is_empty(),
        "the selected split has no safe requests; pass `--allow-writes` only when using isolated databases"
    );

    let config_path = crate::commands::config_path();
    let config_text = fs::read_to_string(&config_path)
        .with_context(|| format!("could not read config at {}", config_path.display()))?;
    let config: ReplayConfig = toml::from_str(&config_text)
        .with_context(|| format!("invalid replay config at {}", config_path.display()))?;
    let environment_urls = environment_ports.map(|(legacy_port, next_port)| {
        (
            format!("http://127.0.0.1:{legacy_port}"),
            format!("http://127.0.0.1:{next_port}"),
        )
    });
    let legacy_url = options
        .legacy_url
        .as_deref()
        .or(environment_urls.as_ref().map(|urls| urls.0.as_str()))
        .unwrap_or(&config.upstreams.legacy);
    let next_url = options
        .next_url
        .as_deref()
        .or(environment_urls.as_ref().map(|urls| urls.1.as_str()))
        .unwrap_or(&config.upstreams.next);
    validate_base_url(legacy_url, "legacy")?;
    validate_base_url(next_url, "next")?;
    // Both apps build absolute URLs (pagination, redirects) from `Host`: give them the same one.
    let public_host = public_host(legacy_url)?;

    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .context("could not create replay HTTP client")?;
    let mut legacy_cookies = prime_cookies(&client, legacy_url, &public_host).await;
    let mut next_cookies = prime_cookies(&client, next_url, &public_host).await;
    let authenticator = authenticator(&root, &app, &records)?;
    let signed = |record: &CorpusRecord| {
        record
            .sources
            .iter()
            .any(|source| source.starts_with(SIGNED_URL_SOURCE))
    };
    let app_key = if records.iter().any(signed) {
        Some(legacy_app_key(&root.join(&app.legacy))?)
    } else {
        None
    };
    let host = public_host
        .to_str()
        .context("the legacy upstream host is not text")?
        .to_owned();
    let differ = Differ::new(config.diff).context("invalid diff configuration")?;

    fs::create_dir_all(root.join(".futago")).context("could not create .futago data directory")?;
    let store = ComparisonStore::open(&format!("sqlite://{COMPARISON_DATABASE}"))
        .await
        .context("could not open proxy comparison database")?;

    let mut replay_results = skipped_results;
    let mut matched = 0usize;
    let mut mismatched = 0usize;
    let mut failed_requests = 0usize;
    let mut writes_replayed = 0usize;
    for record in &records {
        let signed_record;
        let record = match &app_key {
            Some(key) if signed(record) => {
                signed_record = CorpusRecord {
                    target: signed_target(&record.target, &host, key),
                    ..record.clone()
                };
                &signed_record
            }
            _ => record,
        };
        let checks_rows = environment_ports.is_some() && !is_read(&record.method);
        if checks_rows {
            crate::environment::reset_for_replay(&root)
                .context("could not reset the disposable databases before a write")?;
            // The restarted apps have no sessions: take fresh CSRF cookies.
            legacy_cookies = prime_cookies(&client, legacy_url, &public_host).await;
            next_cookies = prime_cookies(&client, next_url, &public_host).await;
            writes_replayed += 1;
        }
        if is_repeated_write(&record.target) {
            for (url, cookies) in [
                (legacy_url, &mut legacy_cookies),
                (next_url, &mut next_cookies),
            ] {
                let first =
                    capture_request(&client, url, &public_host, record, &authenticator, cookies)
                        .await;
                failed_requests += usize::from(first.failed);
            }
        }
        let legacy = capture_request(
            &client,
            legacy_url,
            &public_host,
            record,
            &authenticator,
            &mut legacy_cookies,
        )
        .await;
        let next = capture_request(
            &client,
            next_url,
            &public_host,
            record,
            &authenticator,
            &mut next_cookies,
        )
        .await;
        failed_requests += usize::from(legacy.failed) + usize::from(next.failed);
        let mut outcome = differ.compare(&legacy.response, &next.response);
        if checks_rows {
            let (template, legacy_rows, next_rows) = crate::environment::snapshot_databases(&root)
                .context("could not read the database copies after a write")?;
            add_row_differences(
                &mut outcome,
                crate::rows::compare(&template, &legacy_rows, &next_rows),
            );
        }
        if outcome.matched {
            matched += 1;
        } else {
            mismatched += 1;
        }
        let difference_paths = outcome
            .differences
            .iter()
            .map(|difference| difference.path.clone())
            .collect();
        let coverage = RequestCoverage {
            user_id: record.user_id,
            representation: request_representation(record),
            query_shape: query_shape(&record.target),
        };
        store
            .record_comparison(
                &record.route,
                &outcome,
                legacy.response.latency.as_secs_f64() * 1_000.0,
                next.response.latency.as_secs_f64() * 1_000.0,
                &coverage,
            )
            .await
            .with_context(|| {
                format!(
                    "could not store comparison for {} {}",
                    record.method, record.target
                )
            })?;
        replay_results.push(ReplayResult {
            id: record.id.clone(),
            route: record.route.clone(),
            split: record.split,
            matched: Some(outcome.matched),
            legacy_status: Some(legacy.response.status),
            next_status: Some(next.response.status),
            difference_paths,
            skipped: None,
        });
    }

    if writes_replayed > 0 {
        crate::environment::reset_for_replay(&root)
            .context("could not reset the disposable databases after the writes")?;
    }

    let result_paths = write_replay_results(&corpus_directory, options.split, &replay_results)?;

    println!(
        "Replay: split={}, requests={}, skipped unsafe={}, matched={}, mismatched={}, upstream failures={}",
        split_name(options.split),
        records.len(),
        skipped_requests,
        matched,
        mismatched,
        failed_requests
    );
    if environment_ports.is_some() {
        println!("Writes replayed on fresh copies with row diff: {writes_replayed}");
    }
    println!("Comparison results saved in {COMPARISON_DATABASE}");
    for path in result_paths {
        println!("Record-correlated results saved in {}", path.display());
    }
    Ok(())
}

fn write_replay_results(
    corpus_directory: &Path,
    selected_split: ReplaySplit,
    results: &[ReplayResult],
) -> anyhow::Result<Vec<PathBuf>> {
    fs::create_dir_all(corpus_directory).with_context(|| {
        format!(
            "could not create corpus directory {}",
            corpus_directory.display()
        )
    })?;
    let splits: &[StoredSplit] = match selected_split {
        ReplaySplit::Train => &[StoredSplit::Train],
        ReplaySplit::HeldOut => &[StoredSplit::HeldOut],
        ReplaySplit::All => &[StoredSplit::Train, StoredSplit::HeldOut],
    };
    let mut paths = Vec::with_capacity(splits.len());
    for split in splits {
        let mut output = String::new();
        for result in results.iter().filter(|result| result.split == *split) {
            output.push_str(
                &serde_json::to_string(result).context("could not encode replay result")?,
            );
            output.push('\n');
        }
        let name = match split {
            StoredSplit::Train => "train-results.jsonl",
            StoredSplit::HeldOut => "held-out-results.jsonl",
        };
        let path = corpus_directory.join(name);
        crate::commands::write_config_atomically(&path, output.as_bytes())?;
        paths.push(path);
    }
    Ok(paths)
}

#[derive(Debug, Deserialize)]
struct ReplayConfig {
    upstreams: ReplayUpstreams,
    #[serde(default)]
    diff: DiffConfig,
}

#[derive(Debug, Deserialize)]
struct ReplayUpstreams {
    legacy: String,
    next: String,
}

fn route_specs(graph: &PhpGraph) -> Vec<RouteSpec> {
    let mut specs: BTreeMap<String, RouteSpec> = BTreeMap::new();
    for node in graph.nodes.iter().filter(|node| node.kind == "route") {
        let Some((methods, path)) = route_method_path(node) else {
            continue;
        };
        let mut methods: BTreeSet<String> = methods
            .split('|')
            .map(|method| method.trim().to_ascii_uppercase())
            .filter(|method| !method.is_empty())
            .collect();
        if methods.contains("GET") {
            methods.insert("HEAD".to_owned());
        }
        let ordered_methods = ordered_methods(methods);
        if ordered_methods.is_empty() || !path.starts_with('/') {
            continue;
        }
        let pattern = format!("{} {path}", ordered_methods.join("|"));
        let handlers = graph
            .edges
            .iter()
            .filter(|edge| edge.source == node.id && edge.relation == "handled_by")
            .map(|edge| normalize_handler(&edge.target))
            .collect::<BTreeSet<_>>();
        let spec = specs.entry(pattern.clone()).or_insert_with(|| RouteSpec {
            pattern,
            path: path.to_owned(),
            methods: ordered_methods,
            handlers: BTreeSet::new(),
            inventory_source: "phpgraph-route",
        });
        spec.handlers.extend(handlers);
    }
    let mut specs: Vec<RouteSpec> = specs.into_values().collect();
    specs.sort_by(|left, right| {
        dynamic_segment_count(&left.path)
            .cmp(&dynamic_segment_count(&right.path))
            .then_with(|| left.pattern.cmp(&right.pattern))
    });
    specs
}

fn add_configured_routes(routes: &mut Vec<RouteSpec>, config: &ProxyConfig) {
    let mut known_patterns: BTreeSet<String> =
        routes.iter().map(|route| route.pattern.clone()).collect();
    for configured in &config.routes {
        let Some((methods, path)) = configured.pattern.split_once(' ') else {
            continue;
        };
        let mut methods: BTreeSet<String> = methods
            .split('|')
            .map(|method| method.trim().to_ascii_uppercase())
            .filter(|method| !method.is_empty())
            .collect();
        if methods.contains("GET") {
            methods.insert("HEAD".to_owned());
        }
        let methods = ordered_methods(methods);
        if methods.is_empty() || !path.starts_with('/') {
            continue;
        }
        let pattern = format!("{} {path}", methods.join("|"));
        if known_patterns.insert(pattern.clone()) {
            routes.push(RouteSpec {
                pattern,
                path: path.to_owned(),
                methods,
                handlers: BTreeSet::new(),
                inventory_source: "configured-route",
            });
        }
    }
    routes.sort_by(|left, right| {
        dynamic_segment_count(&left.path)
            .cmp(&dynamic_segment_count(&right.path))
            .then_with(|| left.pattern.cmp(&right.pattern))
    });
}

fn route_method_path(node: &GraphNode) -> Option<(&str, &str)> {
    let identifier = node
        .id
        .rsplit_once('#')
        .map_or(node.label.as_str(), |(_, route)| route);
    identifier.split_once(' ')
}

fn ordered_methods(methods: BTreeSet<String>) -> Vec<String> {
    let mut methods: Vec<String> = methods.into_iter().collect();
    methods.sort_by_key(|method| match method.as_str() {
        "GET" => 0,
        "HEAD" => 1,
        "POST" => 2,
        "PUT" => 3,
        "PATCH" => 4,
        "DELETE" => 5,
        _ => 6,
    });
    methods
}

fn dynamic_segment_count(path: &str) -> usize {
    path.split('/').filter(|part| part.starts_with('{')).count()
}

fn add_route_probes(builder: &mut CorpusBuilder, routes: &[RouteSpec]) {
    for route in routes {
        let method = route
            .methods
            .iter()
            .find(|method| method.as_str() != "HEAD")
            .map_or("HEAD", String::as_str);
        let write_route = !matches!(method, "GET" | "HEAD");
        let path = concrete_path(&route.path, write_route);
        let user_id = if route.path == "/login" {
            None
        } else {
            Some(1)
        };
        let headers = BTreeMap::from([("accept".to_owned(), "text/html".to_owned())]);

        builder.add(
            &route.pattern,
            method,
            &path,
            RequestMetadata {
                headers: headers.clone(),
                body: None,
                user_id,
                source: route.inventory_source.to_owned(),
            },
        );
        if method == "GET" && route.methods.iter().any(|candidate| candidate == "HEAD") {
            builder.add(
                &route.pattern,
                "HEAD",
                &path,
                RequestMetadata {
                    headers,
                    body: None,
                    user_id,
                    source: format!("{}-head", route.inventory_source),
                },
            );
        } else {
            let target = append_query(&path, "futago_corpus_variant=1");
            let (variant_headers, body) = if write_route {
                (
                    BTreeMap::from([
                        ("accept".to_owned(), "text/html".to_owned()),
                        (
                            "content-type".to_owned(),
                            "application/x-www-form-urlencoded".to_owned(),
                        ),
                    ]),
                    Some("futago_probe=invalid".to_owned()),
                )
            } else {
                (headers, None)
            };
            builder.add(
                &route.pattern,
                method,
                &target,
                RequestMetadata {
                    headers: variant_headers,
                    body,
                    user_id,
                    source: format!("{}-variant", route.inventory_source),
                },
            );
        }
    }
}

/// Seed rows the corpus reads from the source database, only for the `[app]` keys that need them.
struct Seeds<'a> {
    root: &'a Path,
    app: &'a AppConfig,
}

impl Seeds<'_> {
    /// Id of the user owning the record bound by `param`, when `owner_keys` names its column.
    fn owner(&self, param: &str, record_id: u64) -> anyhow::Result<Option<u64>> {
        let Some((table, column)) = self
            .app
            .owner_keys
            .get(param)
            .and_then(|key| key.split_once('.'))
        else {
            return Ok(None);
        };
        let rows =
            crate::environment::seeded_column(self.root, self.app, table, column, &[record_id])
                .with_context(|| format!("could not read the owner of {table} {record_id}"))?;
        let owner = rows.get(&record_id).with_context(|| {
            format!("owner key `{param}` needs a seeded {table} row {record_id}")
        })?;
        owner
            .parse()
            .with_context(|| format!("owner of {table} {record_id} is not a user id: `{owner}`"))
            .map(Some)
    }

    /// Id of a `param` record that belongs to the seeded parent, when `parent_keys` names it.
    fn child(&self, param: &str, parent_id: u64) -> anyhow::Result<Option<u64>> {
        let Some((table, column)) = self
            .app
            .parent_keys
            .get(param)
            .and_then(|key| key.split_once('.'))
        else {
            return Ok(None);
        };
        crate::environment::first_child(self.root, self.app, table, column, parent_id)?
            .with_context(|| {
                format!("parent key `{param}` needs a {table} row of {column} {parent_id}")
            })
            .map(Some)
    }

    /// The seeded user's credentials, field by field, from `seeded_login`.
    fn login(&self, user_id: u64) -> anyhow::Result<Vec<(String, String)>> {
        self.app
            .seeded_login
            .iter()
            .map(|(field, value)| {
                if !crate::app::is_table_column(value) {
                    return Ok((field.clone(), value.clone()));
                }
                let (table, column) = value.split_once('.').context("checked table.column")?;
                let rows = crate::environment::seeded_column(
                    self.root,
                    self.app,
                    table,
                    column,
                    &[user_id],
                )?;
                let value = rows
                    .get(&user_id)
                    .with_context(|| format!("seeded_login needs a {table} row {user_id}"))?;
                Ok((field.clone(), value.clone()))
            })
            .collect()
    }
}

/// Writes on seeded records: the generator learns from id 1, held-out probes id 2. A write whose
/// handler validates a FormRequest also gets an invalid and a valid body from its `rules()`; one
/// guarded by a policy ([`authorizes`]) runs as the record's owner, and as another user (`403`).
fn add_real_id_write_probes(
    builder: &mut CorpusBuilder,
    legacy: &Path,
    graph: &PhpGraph,
    routes: &[RouteSpec],
    seeds: &Seeds<'_>,
) -> anyhow::Result<()> {
    for route in routes {
        let Some(method) = route
            .methods
            .iter()
            .find(|method| !matches!(method.as_str(), "GET" | "HEAD" | "OPTIONS"))
        else {
            continue;
        };
        if is_blocked_route(&route.pattern) {
            continue;
        }
        let dynamic = dynamic_segment_count(&route.path) > 0;
        let inline = inline_validation_fields(legacy, graph, route)?;
        let fields = if inline.is_empty() {
            form_request_fields(legacy, graph, route)?
        } else {
            Vec::new()
        };
        let handlers = handler_method_sources(legacy, graph, route)?;
        let middleware = match graph_route_node(graph, route) {
            Some(node) => route_middleware(legacy, node)?,
            None => BTreeSet::new(),
        };
        let authorized = authorizes(legacy, graph, route, &middleware, &handlers)?;
        if fields.is_empty() && !authorized {
            if dynamic {
                add_inline_write_probes(builder, route, method, &inline);
            }
        } else {
            add_form_request_write_probes(
                builder, legacy, graph, route, method, &fields, authorized, seeds,
            )?;
        }
        if handlers.iter().any(|source| is_idempotent_write(source)) {
            add_repeated_writes(builder, route);
        }
    }
    Ok(())
}

/// What a route's PHP code shows about its behaviours, read the way the corpus reads it to build
/// probes; `futago score` counts a JSON API's behaviours from these facts.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct RouteFacts {
    pub(crate) auth: bool,
    pub(crate) guest: bool,
    pub(crate) validated: bool,
    pub(crate) authorized: bool,
    pub(crate) finds_or_fails: bool,
    pub(crate) idempotent: bool,
}

/// [`RouteFacts`] of every phpgraph route, keyed by its `METHOD|… /path` pattern.
pub(crate) fn route_facts(
    legacy: &Path,
    graph: &PhpGraph,
) -> anyhow::Result<BTreeMap<String, RouteFacts>> {
    let routes = route_specs(graph);
    let mut facts = BTreeMap::new();
    for route in &routes {
        let middleware = match graph_route_node(graph, route) {
            Some(node) => route_middleware(legacy, node)?,
            None => BTreeSet::new(),
        };
        let write = route.methods.iter().any(|method| !is_read(method));
        let handlers = handler_method_sources(legacy, graph, route)?;
        let calls = |call: &str| handlers.iter().any(|source| source.contains(call));
        let validated = write
            && (!inline_validation_fields(legacy, graph, route)?.is_empty()
                || !form_request_fields(legacy, graph, route)?.is_empty());
        facts.insert(
            route.pattern.clone(),
            RouteFacts {
                auth: middleware.contains("auth"),
                guest: middleware.contains("guest"),
                validated,
                authorized: authorizes(legacy, graph, route, &middleware, &handlers)?,
                finds_or_fails: dynamic_segment_count(&route.path) > 0
                    && (calls("firstOrFail(") || calls("findOrFail(")),
                idempotent: write && handlers.iter().any(|source| is_idempotent_write(source)),
            },
        );
    }
    Ok(facts)
}

/// Whether a policy guards the route: `$this->authorize(...)` or `Gate::authorize(...)` in its
/// handler, the `can:` middleware, or `$this->authorizeResource(...)` in its controller's
/// constructor for a resource method that takes the record (`show`, `edit`, `update`, `destroy`;
/// `index`, `create` and `store` check an ability without one).
fn authorizes(
    legacy: &Path,
    graph: &PhpGraph,
    route: &RouteSpec,
    middleware: &BTreeSet<String>,
    handlers: &[String],
) -> anyhow::Result<bool> {
    if middleware.contains("can")
        || handlers.iter().any(|source| {
            source.contains("$this->authorize(") || source.contains("Gate::authorize(")
        })
    {
        return Ok(true);
    }
    for handler in &route.handlers {
        let Some((_, method)) = handler.rsplit_once("::") else {
            continue;
        };
        if !matches!(method, "show" | "edit" | "update" | "destroy") {
            continue;
        }
        let Some(file) = graph
            .nodes
            .iter()
            .find(|node| node.kind == "method" && normalize_handler(&node.id) == *handler)
            .and_then(|node| node.file.as_deref())
        else {
            continue;
        };
        let path = legacy.join(file);
        let source = fs::read_to_string(&path)
            .with_context(|| format!("could not read handler {}", path.display()))?;
        if constructor_source(&source).is_some_and(|body| body.contains("authorizeResource(")) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The class's `__construct`, up to where the next method starts.
fn constructor_source(source: &str) -> Option<&str> {
    let start = source.find("function __construct(")?;
    let constructor = &source[start + "function ".len()..];
    Some(
        constructor
            .find("function ")
            .map_or(constructor, |end| &constructor[..end]),
    )
}

/// Reads of a record behind a policy, such as an edit form: as the record's owner (`plain`) and
/// as another user (`forbidden`), train on seeded record 1, held-out on 2.
fn add_authorized_read_probes(
    builder: &mut CorpusBuilder,
    legacy: &Path,
    graph: &PhpGraph,
    routes: &[RouteSpec],
    seeds: &Seeds<'_>,
) -> anyhow::Result<()> {
    for route in routes {
        let Some(param) = route_params(&route.path).last().copied() else {
            continue;
        };
        if !route.methods.iter().any(|method| method == "GET") || is_blocked_route(&route.pattern) {
            continue;
        }
        let middleware = match graph_route_node(graph, route) {
            Some(node) => route_middleware(legacy, node)?,
            None => BTreeSet::new(),
        };
        let handlers = handler_method_sources(legacy, graph, route)?;
        if !authorizes(legacy, graph, route, &middleware, &handlers)? {
            continue;
        }
        for (split, seeded_id) in [
            (StoredSplit::Train, TRAIN_SEEDED_ID),
            (StoredSplit::HeldOut, HELD_OUT_SEEDED_ID),
        ] {
            let record_id = seeded_id
                .parse::<u64>()
                .context("seeded ids are integers")?;
            let Some(owner) = seeds.owner(param, record_id)? else {
                continue;
            };
            let target = seeded_path(&route.path, seeded_id);
            let label = split_label(split);
            let other = if owner == record_id {
                other_seeded_user(record_id)
            } else {
                record_id
            };
            for (kind, user) in [("plain", owner), ("forbidden", other)] {
                add_real_id_probe(
                    builder,
                    route,
                    "GET",
                    &target,
                    label,
                    kind,
                    None,
                    Some(user),
                );
            }
        }
    }
    Ok(())
}

/// A handler that only adds a row when it is missing: sent twice, it must still store one.
fn is_idempotent_write(handler: &str) -> bool {
    ["syncWithoutDetaching(", "firstOrCreate(", "updateOrCreate("]
        .iter()
        .any(|call| handler.contains(call))
}

/// Repeats each successful-shaped real-id write of `route` (`plain` or `valid`) on the same fresh
/// copy, so the row diff shows a duplicate row the single write cannot.
fn add_repeated_writes(builder: &mut CorpusBuilder, route: &RouteSpec) {
    let repeats = builder
        .requests
        .values()
        .filter(|draft| draft.route == route.pattern)
        .filter_map(|draft| {
            let split = draft.sources.iter().find_map(|source| {
                let (split, kind) = source.strip_prefix(REAL_ID_SOURCE)?.split_once(':')?;
                matches!(kind, "plain" | "valid").then(|| split.to_owned())
            })?;
            Some((draft.clone(), split))
        })
        .collect::<Vec<_>>();
    for (draft, split) in repeats {
        builder.add(
            &draft.route,
            &draft.method,
            &append_query(&draft.target, REPEAT_QUERY),
            RequestMetadata {
                headers: draft.headers,
                body: draft.body,
                user_id: draft.user_id,
                source: format!("{REAL_ID_SOURCE}{split}:repeat"),
            },
        );
    }
}

/// Marks a write the replay sends twice in a row, comparing the second answer and the rows.
const REPEAT_QUERY: &str = "futago_repeat=2";

fn is_repeated_write(target: &str) -> bool {
    target
        .split_once('?')
        .is_some_and(|(_, query)| query.split('&').any(|pair| pair == REPEAT_QUERY))
}

/// Real-id writes of a handler with inline `validate([...])` rules, or none, as user 1.
fn add_inline_write_probes(
    builder: &mut CorpusBuilder,
    route: &RouteSpec,
    method: &str,
    fields: &[(String, String)],
) {
    for (split, seeded_id) in [
        (StoredSplit::Train, TRAIN_SEEDED_ID),
        (StoredSplit::HeldOut, HELD_OUT_SEEDED_ID),
    ] {
        let target = seeded_path(&route.path, seeded_id);
        let split = split_label(split);
        let mut add = |kind: &str, body: Option<String>| {
            add_real_id_probe(builder, route, method, &target, split, kind, body, Some(1));
        };
        if fields.is_empty() {
            add("plain", None);
            continue;
        }
        let invalid = invalid_form(fields);
        let valid = fields
            .iter()
            .filter(|(_, rules)| contains_required_rule(rules))
            .map(|(field, rules)| (field.as_str(), valid_value(field, rules, seeded_id)))
            .collect::<Vec<_>>();
        add("invalid", Some(encode_owned_form(&invalid)));
        add("valid", Some(encode_owned_form(&valid)));
    }
}

#[allow(clippy::too_many_arguments)]
fn add_real_id_probe(
    builder: &mut CorpusBuilder,
    route: &RouteSpec,
    method: &str,
    target: &str,
    split: &str,
    kind: &str,
    body: Option<String>,
    user_id: Option<u64>,
) {
    let headers = request_headers(body.is_some());
    let mut sources = vec![format!("{REAL_ID_SOURCE}{split}:{kind}")];
    if kind == "invalid" {
        sources.push(format!("{VALIDATION_CASE_SOURCE}{split}"));
    }
    for source in sources {
        builder.add(
            &route.pattern,
            method,
            target,
            RequestMetadata {
                headers: headers.clone(),
                body: body.clone(),
                user_id,
                source,
            },
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn add_form_request_write_probes(
    builder: &mut CorpusBuilder,
    legacy: &Path,
    graph: &PhpGraph,
    route: &RouteSpec,
    method: &str,
    fields: &[(String, String)],
    authorized: bool,
    seeds: &Seeds<'_>,
) -> anyhow::Result<()> {
    let authenticated = graph_route_node(graph, route)
        .map(|node| route_middleware(legacy, node))
        .transpose()?
        .is_some_and(|middleware| middleware.contains("auth"));
    let required = fields
        .iter()
        .filter(|(_, rules)| contains_required_rule(rules))
        .map(|(field, _)| field.as_str())
        .collect::<BTreeSet<_>>();
    let login_route = !required.is_empty()
        && required
            == seeds
                .app
                .seeded_login
                .keys()
                .map(String::as_str)
                .collect::<BTreeSet<_>>();
    if required == BTreeSet::from(["email", "password"]) && !login_route {
        // A login form: without the seeded credentials there is no valid body to send.
        return Ok(());
    }
    let params = route_params(&route.path);

    for (split, seeded_id) in [
        (StoredSplit::Train, TRAIN_SEEDED_ID),
        (StoredSplit::HeldOut, HELD_OUT_SEEDED_ID),
    ] {
        let label = split_label(split);
        let seeded = seeded_id
            .parse::<u64>()
            .context("seeded ids are integers")?;
        let mut target = seeded_path(&route.path, seeded_id);
        let mut record_id = seeded;
        if let [.., parent, last] = params.as_slice()
            && let Some(child) = seeds.child(last, seeded)?
        {
            target = nested_path(&route.path, parent, seeded, last, child);
            record_id = child;
        }
        if params.is_empty() && split == StoredSplit::HeldOut {
            // A static path has no id to tell the splits apart.
            target = append_query(&target, "futago_probe=held-out");
        }
        let owner = match params.last() {
            Some(param) if authorized => seeds.owner(param, record_id)?,
            _ => None,
        };
        let user = owner.or(authenticated.then_some(seeded));

        let valid = if login_route {
            seeds.login(seeded)?
        } else {
            valid_form_request_body(fields, seeded_id)
        };
        let body = |fields: &[(String, String)]| {
            let pairs = fields
                .iter()
                .map(|(field, value)| (field.as_str(), value.clone()))
                .collect::<Vec<_>>();
            encode_owned_form(&pairs)
        };
        if fields.is_empty() {
            add_real_id_probe(builder, route, method, &target, label, "plain", None, user);
        } else {
            let invalid = invalid_form_request_body(fields, seeded_id);
            if !invalid.is_empty() {
                add_real_id_probe(
                    builder,
                    route,
                    method,
                    &target,
                    label,
                    "invalid",
                    Some(body(&invalid)),
                    user,
                );
            }
            add_real_id_probe(
                builder,
                route,
                method,
                &target,
                label,
                "valid",
                Some(body(&valid)),
                user,
            );
        }
        if let Some(owner) = owner {
            let other = if owner == seeded {
                other_seeded_user(seeded)
            } else {
                seeded
            };
            let valid = (!fields.is_empty()).then(|| body(&valid));
            add_real_id_probe(
                builder,
                route,
                method,
                &target,
                label,
                "forbidden",
                valid,
                Some(other),
            );
        }
    }
    Ok(())
}

fn other_seeded_user(user: u64) -> u64 {
    let train = TRAIN_SEEDED_ID.parse().expect("seeded ids are integers");
    let held_out = HELD_OUT_SEEDED_ID.parse().expect("seeded ids are integers");
    if user == train { held_out } else { train }
}

fn graph_route_node<'a>(graph: &'a PhpGraph, route: &RouteSpec) -> Option<&'a GraphNode> {
    graph
        .nodes
        .iter()
        .filter(|node| node.kind == "route")
        .find(|node| {
            route_method_path(node).is_some_and(|(methods, path)| {
                path == route.path
                    && methods
                        .split('|')
                        .any(|method| route.methods.contains(&method.trim().to_ascii_uppercase()))
            })
        })
}

fn route_params(pattern: &str) -> Vec<&str> {
    pattern
        .split('/')
        .filter_map(|part| part.strip_prefix('{')?.strip_suffix('}'))
        .map(|name| name.trim_end_matches('?'))
        .collect()
}

/// The pattern with `parent` on the seeded id and `child` on a record of that parent.
fn nested_path(pattern: &str, parent: &str, parent_id: u64, child: &str, child_id: u64) -> String {
    pattern
        .split('/')
        .map(|part| {
            match part
                .strip_prefix('{')
                .and_then(|part| part.strip_suffix('}'))
            {
                Some(name) if name == child => child_id.to_string(),
                Some(name) if name == parent => parent_id.to_string(),
                Some(_) => parent_id.to_string(),
                None => part.to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Values that pass the FormRequest's rules, distinct per split: its required fields, or every
/// scalar field when none is required (an update where each field is `sometimes`).
fn valid_form_request_body(fields: &[(String, String)], seeded_id: &str) -> Vec<(String, String)> {
    let any_required = fields
        .iter()
        .any(|(_, rules)| contains_required_rule(rules));
    fields
        .iter()
        .filter(|(_, rules)| !any_required || contains_required_rule(rules))
        .filter_map(|(field, rules)| {
            form_request_value(field, rules, seeded_id).map(|value| (field.clone(), value))
        })
        .collect()
}

fn form_request_value(field: &str, rules: &str, seeded_id: &str) -> Option<String> {
    let rule_names = rules
        .split(|character: char| !character.is_ascii_alphanumeric() && character != '_')
        .collect::<BTreeSet<_>>();
    if field.contains(['.', '*']) || rule_names.contains("array") {
        return None;
    }
    Some(if rule_names.contains("email") {
        format!("futago-{seeded_id}@example.com")
    } else if rule_names.contains("url") {
        format!("https://example.com/futago-{seeded_id}.png")
    } else if rule_names.contains("integer") || rule_names.contains("numeric") {
        seeded_id.to_owned()
    } else if rule_names.contains("boolean") {
        "0".to_owned()
    } else if field.to_ascii_lowercase().contains("password") {
        format!("futago-secret-{seeded_id}")
    } else {
        format!("futago-{seeded_id}")
    })
}

/// Required fields emptied (a malformed email for email fields); with no required field, the
/// email or url fields malformed.
fn invalid_form_request_body(
    fields: &[(String, String)],
    seeded_id: &str,
) -> Vec<(String, String)> {
    let scalar = fields
        .iter()
        .filter(|(field, _)| !field.contains(['.', '*']))
        .cloned()
        .collect::<Vec<_>>();
    let required = invalid_form(&scalar);
    if !required.is_empty() {
        return required
            .into_iter()
            .map(|(field, value)| (field.to_owned(), value))
            .collect();
    }
    fields
        .iter()
        .filter_map(|(field, rules)| {
            let rule_names = rules
                .split(|character: char| !character.is_ascii_alphanumeric() && character != '_')
                .collect::<BTreeSet<_>>();
            if rule_names.contains("email") {
                Some((field.clone(), format!("not-an-email-{seeded_id}")))
            } else if rule_names.contains("url") {
                Some((field.clone(), format!("not-a-url-{seeded_id}")))
            } else {
                None
            }
        })
        .collect()
}

/// Probes for the behaviours `futago score` counts, one pair per route and kind: train runs as
/// seeded user or id 1, held-out as 2, so the generator never sees a held-out request.
fn add_behavior_probes(
    builder: &mut CorpusBuilder,
    legacy: &Path,
    graph: &PhpGraph,
    routes: &[RouteSpec],
    seeds: &Seeds<'_>,
) -> anyhow::Result<()> {
    for node in graph.nodes.iter().filter(|node| node.kind == "route") {
        let Some((methods, path)) = route_method_path(node) else {
            continue;
        };
        let Some(method) = methods
            .split('|')
            .map(|method| method.trim().to_ascii_uppercase())
            .find(|method| !method.is_empty() && method != "HEAD")
        else {
            continue;
        };
        let Some(route) = routes
            .iter()
            .find(|route| route.path == path && route.methods.contains(&method))
        else {
            continue;
        };
        if is_blocked_route(&route.pattern) {
            continue;
        }
        let middleware = route_middleware(legacy, node)?;
        let read = is_read(&method);
        let dynamic = dynamic_segment_count(&route.path) > 0;
        let validation = if read || dynamic {
            Vec::new()
        } else {
            inline_validation_fields(legacy, graph, route)?
        };
        let filters = if read && !dynamic {
            list_filter_keys(legacy, graph, route)?
        } else {
            Vec::new()
        };

        for (split, seeded_id) in [
            (StoredSplit::Train, TRAIN_SEEDED_ID),
            (StoredSplit::HeldOut, HELD_OUT_SEEDED_ID),
        ] {
            let label = split_label(split);
            let user = seeded_id
                .parse::<u64>()
                .context("seeded ids are integers")?;
            let seeded_target = seeded_path(&route.path, seeded_id);
            let mut add = |kind: &str,
                           target: &str,
                           user_id: Option<u64>,
                           body: Option<String>,
                           tag: Option<&str>| {
                let headers = request_headers(body.is_some());
                let sources = [
                    Some(format!("{BEHAVIOR_SOURCE}{label}:{kind}")),
                    tag.map(|tag| format!("{tag}{label}")),
                ];
                for source in sources.into_iter().flatten() {
                    builder.add(
                        &route.pattern,
                        &method,
                        target,
                        RequestMetadata {
                            headers: headers.clone(),
                            body: body.clone(),
                            user_id,
                            source,
                        },
                    );
                }
            };

            // A static path has no id to tell the splits apart.
            let anonymous_target = if dynamic || split == StoredSplit::Train {
                seeded_target.clone()
            } else {
                append_query(&seeded_target, "futago_probe=anonymous")
            };
            if middleware.contains("auth") {
                add("anonymous", &anonymous_target, None, None, None);
            }
            if middleware.contains("guest") {
                if read {
                    add("anonymous", &anonymous_target, None, None, None);
                }
                add("authenticated", &seeded_target, Some(user), None, None);
                if !read {
                    let body = encode_owned_form(&[
                        ("email", format!("futago-unknown-{seeded_id}@example.com")),
                        ("password", "futago-wrong-password".to_owned()),
                    ]);
                    add(
                        "invalid-credentials",
                        &seeded_target,
                        None,
                        Some(body),
                        Some(INVALID_CREDENTIALS_SOURCE),
                    );
                }
            }
            if read && middleware.contains("signed") {
                let target = signed_route_target(&route.path, user, seeds)?;
                add("signed", &target, Some(user), None, Some(SIGNED_URL_SOURCE));
            }
            if read && dynamic {
                add(
                    "missing",
                    &concrete_path(&route.path, true),
                    Some(user),
                    None,
                    None,
                );
            }
            for key in &filters {
                let query = format!("{key}={}", filter_value(key, split));
                add(
                    &format!("filter-{key}"),
                    &append_query(&route.path, &query),
                    Some(user),
                    None,
                    None,
                );
            }
            let invalid = invalid_form(&validation);
            if !invalid.is_empty() {
                add(
                    "invalid",
                    &route.path,
                    Some(user),
                    Some(encode_owned_form(&invalid)),
                    Some(VALIDATION_CASE_SOURCE),
                );
            }
        }
    }
    Ok(())
}

const BEHAVIOR_SOURCE: &str = "behavior-probe:";
const VALIDATION_CASE_SOURCE: &str = "validation-case:";
const INVALID_CREDENTIALS_SOURCE: &str = "invalid-credentials:";
/// A request replay signs as the PHP app's `URL::signedRoute` does, for the `signed` middleware.
const SIGNED_URL_SOURCE: &str = "signed-url:";
/// Expiry of every signed probe (2100-01-01), so the corpus stays valid and stable.
const SIGNED_URL_EXPIRES: u64 = 4_102_444_800;

/// The path of a `signed` route for `user`, with its `expires`: a `{hash}` segment is the sha1 of
/// the user's email (Laravel's email verification link), any other segment the user's id. Replay
/// adds the `signature`, which covers the host it sends.
fn signed_route_target(pattern: &str, user: u64, seeds: &Seeds<'_>) -> anyhow::Result<String> {
    let mut segments = Vec::new();
    for segment in pattern.split('/') {
        let segment = match segment
            .strip_prefix('{')
            .and_then(|rest| rest.strip_suffix('}'))
        {
            Some("hash") => {
                let emails = crate::environment::seeded_column(
                    seeds.root,
                    seeds.app,
                    "users",
                    "email",
                    &[user],
                )
                .context("a signed `{hash}` route needs the seeded users' emails")?;
                let email = emails.get(&user).with_context(|| {
                    format!("a signed `{{hash}}` route needs a users row {user}")
                })?;
                hex::encode(Sha1::digest(email.as_bytes()))
            }
            Some(_) => user.to_string(),
            None => segment.to_owned(),
        };
        segments.push(segment);
    }
    Ok(format!(
        "{}?expires={SIGNED_URL_EXPIRES}",
        segments.join("/")
    ))
}

/// `UrlGenerator::signedRoute`'s signature of `http://{host}{target}`: HMAC-SHA256 of the absolute
/// URL with the PHP app's `APP_KEY` string, as config holds it (a `base64:` prefix included).
fn signed_target(target: &str, host: &str, app_key: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(app_key.as_bytes()).expect("HMAC accepts any key");
    mac.update(format!("http://{host}{target}").as_bytes());
    format!(
        "{target}&signature={}",
        hex::encode(mac.finalize().into_bytes())
    )
}

/// The PHP app's `APP_KEY` from its `.env`, which signs its URLs.
fn legacy_app_key(legacy: &Path) -> anyhow::Result<String> {
    let path = legacy.join(".env");
    let env = fs::read_to_string(&path)
        .with_context(|| format!("signed probes need the PHP app's key in {}", path.display()))?;
    env.lines()
        .find_map(|line| {
            let value = line.trim().strip_prefix("APP_KEY=")?;
            let value = value.trim().trim_matches('"');
            (!value.is_empty()).then(|| value.to_owned())
        })
        .with_context(|| format!("{} has no APP_KEY", path.display()))
}

fn request_headers(form_body: bool) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::from([("accept".to_owned(), "text/html".to_owned())]);
    if form_body {
        headers.insert(
            "content-type".to_owned(),
            "application/x-www-form-urlencoded".to_owned(),
        );
    }
    headers
}

/// Required fields emptied, or given a malformed email, so validation rejects the request.
fn invalid_form(fields: &[(String, String)]) -> Vec<(&str, String)> {
    fields
        .iter()
        .filter(|(_, rules)| contains_required_rule(rules))
        .map(|(field, rules)| {
            let value = if rules.contains("email") {
                "not-an-email"
            } else {
                ""
            };
            (field.as_str(), value.to_owned())
        })
        .collect()
}

/// A value per split that takes the filter branch; train and held-out differ.
fn filter_value(key: &str, split: StoredSplit) -> &'static str {
    match (key, split) {
        ("trashed", StoredSplit::Train) => "with",
        ("trashed", StoredSplit::HeldOut) => "only",
        ("role", StoredSplit::Train) => "user",
        ("role", StoredSplit::HeldOut) => "owner",
        (_, StoredSplit::Train) => "an",
        (_, StoredSplit::HeldOut) => "er",
    }
}

/// Middleware names chained on the route definition, such as `auth` or `guest`.
fn route_middleware(legacy: &Path, node: &GraphNode) -> anyhow::Result<BTreeSet<String>> {
    let (Some(file), Some(line)) = (node.file.as_deref(), node.line) else {
        return Ok(BTreeSet::new());
    };
    let path = legacy.join(file);
    let source = fs::read_to_string(&path)
        .with_context(|| format!("could not read route file {}", path.display()))?;
    Ok(middleware_in_definition(&source, line))
}

/// Middleware chained on the definition at `line` or on a `Route::middleware(...)->group(...)` that
/// encloses it; a guard suffix such as `auth:api` also counts as `auth`.
fn middleware_in_definition(source: &str, line: u64) -> BTreeSet<String> {
    let mut names = chained_middleware(source, line);
    names.extend(group_middleware(source, line_offset(source, line)));
    let guarded = names
        .iter()
        .filter_map(|name| name.split_once(':').map(|(base, _)| base.to_owned()))
        .collect::<Vec<_>>();
    names.extend(guarded);
    names
}

fn group_middleware(source: &str, offset: usize) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for (start, _) in source[..offset].match_indices("middleware(") {
        let arguments_start = start + "middleware(".len();
        let Some(arguments_end) = source[arguments_start..]
            .find(')')
            .map(|end| arguments_start + end)
        else {
            continue;
        };
        let after = source[arguments_end + 1..].trim_start();
        if !after.starts_with("->group(") {
            continue;
        }
        let Some(open) = source[arguments_end..]
            .find('{')
            .map(|open| arguments_end + open)
        else {
            continue;
        };
        if open < offset && closing_brace(source, open).is_none_or(|close| offset < close) {
            names.extend(quoted_strings(&source[arguments_start..arguments_end]));
        }
    }
    names
}

/// Index of the `}` that closes the `{` at `open`.
fn closing_brace(source: &str, open: usize) -> Option<usize> {
    let mut depth = 0_usize;
    for (index, character) in source[open..].char_indices() {
        match character {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + index);
                }
            }
            _ => {}
        }
    }
    None
}

fn chained_middleware(source: &str, line: u64) -> BTreeSet<String> {
    let definition = &source[line_offset(source, line)..];
    let definition = definition
        .find(';')
        .map_or(definition, |end| &definition[..end]);
    let Some(start) = definition.find("middleware(") else {
        return BTreeSet::new();
    };
    let arguments = &definition[start + "middleware(".len()..];
    let arguments = arguments
        .find(')')
        .map_or(arguments, |end| &arguments[..end]);
    quoted_strings(arguments).into_iter().collect()
}

/// Keys of the handler's `filter(Request::only(...))` list filters.
fn list_filter_keys(
    legacy: &Path,
    graph: &PhpGraph,
    route: &RouteSpec,
) -> anyhow::Result<Vec<String>> {
    for method in handler_method_sources(legacy, graph, route)? {
        if let Some(start) = method.find("filter(Request::only(") {
            let arguments = &method[start + "filter(Request::only(".len()..];
            let arguments = arguments
                .find(')')
                .map_or(arguments, |end| &arguments[..end]);
            return Ok(quoted_strings(arguments));
        }
    }
    Ok(Vec::new())
}

fn quoted_strings(source: &str) -> Vec<String> {
    source
        .split(['\'', '"'])
        .skip(1)
        .step_by(2)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .collect()
}

const TRAIN_SEEDED_ID: &str = "1";
const HELD_OUT_SEEDED_ID: &str = "2";
const REAL_ID_SOURCE: &str = "real-id-write:";

fn split_label(split: StoredSplit) -> &'static str {
    match split {
        StoredSplit::Train => "train",
        StoredSplit::HeldOut => "held-out",
    }
}

/// The split a real-id write or behaviour probe was generated for, from its source. A behaviour
/// probe that repeats a request another source generated keeps that request's assignment.
fn seeded_split(sources: &BTreeSet<String>) -> Option<StoredSplit> {
    let behavior_only = sources.iter().all(|source| {
        [
            BEHAVIOR_SOURCE,
            VALIDATION_CASE_SOURCE,
            INVALID_CREDENTIALS_SOURCE,
            SIGNED_URL_SOURCE,
        ]
        .iter()
        .any(|prefix| source.starts_with(prefix))
    });
    sources.iter().find_map(|source| {
        let split = source
            .strip_prefix(REAL_ID_SOURCE)
            .or_else(|| {
                behavior_only
                    .then(|| source.strip_prefix(BEHAVIOR_SOURCE))
                    .flatten()
            })?
            .split(':')
            .next()?;
        match split {
            "train" => Some(StoredSplit::Train),
            "held-out" => Some(StoredSplit::HeldOut),
            _ => None,
        }
    })
}

/// Root key each route's FormRequest validates under (`validationData()` returning
/// `$this->input('user')`), looked up in the request class or the classes it extends.
fn json_wrap_keys(
    legacy: &Path,
    graph: &PhpGraph,
    routes: &[RouteSpec],
) -> anyhow::Result<BTreeMap<String, String>> {
    let mut keys = BTreeMap::new();
    for request in graph.nodes.iter().filter(|node| {
        node.kind == "class"
            && node
                .file
                .as_deref()
                .is_some_and(|file| file.contains("/Requests/"))
    }) {
        let Some(key) = inherited_wrap_key(legacy, graph, request)? else {
            continue;
        };
        let handlers: BTreeSet<String> = graph
            .edges
            .iter()
            .filter(|edge| {
                edge.target == request.id
                    && matches!(edge.relation.as_str(), "references" | "instantiates")
            })
            .map(|edge| normalize_handler(&edge.source))
            .collect();
        for route in routes.iter().filter(|route| {
            route
                .handlers
                .iter()
                .any(|handler| handlers.contains(handler))
        }) {
            keys.insert(route.pattern.clone(), key.clone());
        }
    }
    Ok(keys)
}

fn inherited_wrap_key(
    legacy: &Path,
    graph: &PhpGraph,
    request: &GraphNode,
) -> anyhow::Result<Option<String>> {
    let mut class = request;
    // A FormRequest chain is short; the bound stops a cycle in a malformed graph.
    for _ in 0..8 {
        let Some(file) = class.file.as_deref() else {
            return Ok(None);
        };
        let path = legacy.join(file);
        if path.is_file() {
            let source = fs::read_to_string(&path)
                .with_context(|| format!("could not read FormRequest {}", path.display()))?;
            if let Some(key) = validation_data_key(&source) {
                return Ok(Some(key));
            }
        }
        let Some(parent) = graph
            .edges
            .iter()
            .find(|edge| edge.source == class.id && edge.relation == "extends")
            .and_then(|edge| graph.nodes.iter().find(|node| node.id == edge.target))
        else {
            return Ok(None);
        };
        class = parent;
    }
    Ok(None)
}

fn validation_data_key(source: &str) -> Option<String> {
    let body = &source[source.find("function validationData")?..];
    let body = &body[..body.find('}').unwrap_or(body.len())];
    let call = &body[body.find("input(")? + "input(".len()..];
    let quote = call
        .chars()
        .next()
        .filter(|first| matches!(first, '\'' | '"'))?;
    let key = &call[1..];
    let key = &key[..key.find(quote)?];
    (!key.is_empty()
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'))
    .then(|| key.to_owned())
}

/// Seeded values of `[app] route_keys`, keyed by parameter name then by the id a probe would use.
fn route_key_values(
    root: &Path,
    app: &AppConfig,
) -> anyhow::Result<BTreeMap<String, BTreeMap<String, String>>> {
    let ids = [TRAIN_SEEDED_ID, HELD_OUT_SEEDED_ID]
        .map(|id| id.parse::<u64>().expect("seeded ids are numbers"));
    let mut values = BTreeMap::new();
    for (name, column) in &app.route_keys {
        let (table, column) = column
            .split_once('.')
            .context("route key must name `table.column`")?;
        let rows = crate::environment::seeded_column(root, app, table, column, &ids)
            .with_context(|| format!("could not read route key `{name}` from `{table}`"))?;
        ensure!(
            rows.len() == ids.len(),
            "route key `{name}` needs seeded {table} rows with ids {ids:?}"
        );
        values.insert(
            name.clone(),
            rows.into_iter()
                .map(|(id, value)| (id.to_string(), value))
                .collect(),
        );
    }
    Ok(values)
}

/// Rewrites the corpus for a JSON API: JSON `accept`, form bodies sent as JSON under the route's
/// FormRequest root key, and seeded ids replaced by the column the route binds.
fn as_json_api(
    builder: CorpusBuilder,
    wrap_keys: &BTreeMap<String, String>,
    route_values: &BTreeMap<String, BTreeMap<String, String>>,
) -> CorpusBuilder {
    let mut adapted = CorpusBuilder::default();
    for draft in builder.requests.into_values() {
        let mut headers = draft.headers;
        if headers.contains_key("accept") {
            headers.insert("accept".to_owned(), "application/json".to_owned());
        }
        let mut body = draft.body;
        if headers.get("content-type").map(String::as_str)
            == Some("application/x-www-form-urlencoded")
        {
            let fields = body.as_deref().map(form_to_json).unwrap_or_default();
            let json = match wrap_keys.get(&draft.route) {
                Some(key) => serde_json::json!({ key: fields }),
                None => Value::Object(fields),
            };
            body = Some(json.to_string());
            headers.insert("content-type".to_owned(), "application/json".to_owned());
        }
        let target = bind_route_keys(&draft.route, &draft.target, route_values);
        for source in draft.sources {
            adapted.add(
                &draft.route,
                &draft.method,
                &target,
                RequestMetadata {
                    headers: headers.clone(),
                    body: body.clone(),
                    user_id: draft.user_id,
                    source,
                },
            );
        }
    }
    adapted
}

fn form_to_json(body: &str) -> serde_json::Map<String, Value> {
    body.split('&')
        .filter(|pair| !pair.is_empty())
        .filter_map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            let decode = |part: &str| percent_decode(&part.replace('+', " "));
            Some((decode(key)?, Value::String(decode(value)?)))
        })
        .collect()
}

fn bind_route_keys(
    route: &str,
    target: &str,
    route_values: &BTreeMap<String, BTreeMap<String, String>>,
) -> String {
    let Some((_, pattern)) = route.split_once(' ') else {
        return target.to_owned();
    };
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (target, None),
    };
    if path.split('/').count() != pattern.split('/').count() {
        return target.to_owned();
    }
    let path = path
        .split('/')
        .zip(pattern.split('/'))
        .map(|(segment, part)| {
            part.strip_prefix('{')
                .and_then(|name| name.strip_suffix('}'))
                .map(|name| name.trim_end_matches('?'))
                .and_then(|name| route_values.get(name))
                .and_then(|values| values.get(segment))
                .map_or_else(
                    || segment.to_owned(),
                    |value| form_encode_component(value).replace('+', "%20"),
                )
        })
        .collect::<Vec<_>>()
        .join("/");
    query.map_or_else(|| path.clone(), |query| format!("{path}?{query}"))
}

fn seeded_path(pattern: &str, seeded_id: &str) -> String {
    pattern
        .split('/')
        .map(|part| {
            if part.starts_with('{') && part.ends_with('}') {
                seeded_id
            } else {
                part
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// A value that passes the common Laravel rules of a required field.
fn valid_value(field: &str, rules: &str, seeded_id: &str) -> String {
    if rules.contains("email") {
        format!("futago{seeded_id}@example.com")
    } else if rules.contains("boolean") {
        "0".to_owned()
    } else if field.to_ascii_lowercase().contains("password") {
        "futago-secret".to_owned()
    } else {
        "Futago".to_owned()
    }
}

fn encode_owned_form(fields: &[(&str, String)]) -> String {
    let borrowed = fields
        .iter()
        .map(|(field, value)| (*field, value.as_str()))
        .collect::<Vec<_>>();
    encode_form(&borrowed)
}

/// Fields of the first `validate([...])` call in the route's handler methods.
fn inline_validation_fields(
    legacy: &Path,
    graph: &PhpGraph,
    route: &RouteSpec,
) -> anyhow::Result<Vec<(String, String)>> {
    for method in handler_method_sources(legacy, graph, route)? {
        let fields = validation_fields(&method);
        if !fields.is_empty() {
            return Ok(fields);
        }
    }
    Ok(Vec::new())
}

/// Source text of each handler method of the route.
fn handler_method_sources(
    legacy: &Path,
    graph: &PhpGraph,
    route: &RouteSpec,
) -> anyhow::Result<Vec<String>> {
    let mut methods = Vec::new();
    for handler in &route.handlers {
        let Some(node) = graph
            .nodes
            .iter()
            .find(|node| node.kind == "method" && normalize_handler(&node.id) == *handler)
        else {
            continue;
        };
        let (Some(file), Some(line)) = (node.file.as_deref(), node.line) else {
            continue;
        };
        let path = legacy.join(file);
        let source = fs::read_to_string(&path)
            .with_context(|| format!("could not read handler {}", path.display()))?;
        methods.push(method_source(&source, line).to_owned());
    }
    Ok(methods)
}

fn line_offset(source: &str, line: u64) -> usize {
    source
        .lines()
        .take(usize::try_from(line.saturating_sub(1)).unwrap_or(usize::MAX))
        .map(|line| line.len() + 1)
        .sum::<usize>()
        .min(source.len())
}

/// The method starting at `line`, up to where the next one starts.
fn method_source(source: &str, line: u64) -> &str {
    let method = &source[line_offset(source, line)..];
    let body_start = method
        .find("function ")
        .map_or(0, |start| start + "function ".len());
    method[body_start..]
        .find("function ")
        .map_or(method, |end| &method[..body_start + end])
}

fn validation_fields(method: &str) -> Vec<(String, String)> {
    let Some(rules_start) = method.find("validate([") else {
        return Vec::new();
    };
    let rules = &method[rules_start + "validate([".len()..];
    let rules = rules.find("])").map_or(rules, |end| &rules[..end]);
    rules
        .lines()
        .filter_map(|line| {
            let (key, rules) = line.split_once("=>")?;
            let field = key
                .trim()
                .trim_matches(|character| character == '\'' || character == '"');
            (!field.is_empty() && !field.contains(char::is_whitespace))
                .then(|| (field.to_owned(), rules.to_owned()))
        })
        .collect()
}

fn concrete_path(pattern: &str, write_route: bool) -> String {
    let dynamic_value = if write_route { "99999999" } else { "1" };
    pattern
        .split('/')
        .map(|part| {
            if part.starts_with('{') && part.ends_with('}') {
                dynamic_value
            } else {
                part
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn append_query(target: &str, query: &str) -> String {
    if target.contains('?') {
        format!("{target}&{query}")
    } else {
        format!("{target}?{query}")
    }
}

fn add_feature_test_requests(
    builder: &mut CorpusBuilder,
    legacy: &Path,
    routes: &[RouteSpec],
) -> anyhow::Result<()> {
    let feature_tests = legacy.join("tests/Feature");
    if !feature_tests.is_dir() {
        return Ok(());
    }
    let mut files = Vec::new();
    collect_files(&feature_tests, "php", &mut files)?;
    files.sort();
    for file in files {
        let source = fs::read_to_string(&file)
            .with_context(|| format!("could not read PHP feature test {}", file.display()))?;
        let relative = file
            .strip_prefix(legacy)
            .unwrap_or(&file)
            .display()
            .to_string();
        for (method, target, line) in php_http_calls(&source) {
            let Some(route) = route_for(routes, &method, &target) else {
                continue;
            };
            builder.add(
                &route.pattern,
                &method,
                &target,
                RequestMetadata {
                    headers: BTreeMap::from([("accept".to_owned(), "text/html".to_owned())]),
                    body: None,
                    user_id: Some(1),
                    source: format!("php-feature-test:{relative}:{line}"),
                },
            );
        }
    }
    Ok(())
}

fn collect_files(
    directory: &Path,
    extension: &str,
    files: &mut Vec<PathBuf>,
) -> anyhow::Result<()> {
    for entry in fs::read_dir(directory)
        .with_context(|| format!("could not scan {}", directory.display()))?
    {
        let entry =
            entry.with_context(|| format!("could not read an entry in {}", directory.display()))?;
        let path = entry.path();
        if entry
            .file_type()
            .with_context(|| format!("could not inspect {}", path.display()))?
            .is_dir()
        {
            collect_files(&path, extension, files)?;
        } else if path.extension().is_some_and(|value| value == extension) {
            files.push(path);
        }
    }
    Ok(())
}

/// Whether a double-quoted PHP string interpolates a variable: `$name` or `{$…}`.
pub(crate) fn has_php_interpolation(text: &str) -> bool {
    text.as_bytes().windows(2).any(|pair| {
        pair[0] == b'$' && (pair[1] == b'_' || pair[1] == b'{' || pair[1].is_ascii_alphabetic())
            || pair == b"{$"
    })
}

fn php_http_calls(source: &str) -> Vec<(String, String, usize)> {
    let bytes = source.as_bytes();
    let mut calls = Vec::new();
    let mut cursor = 0;
    while let Some(relative) = source[cursor..].find("->") {
        let arrow = cursor + relative;
        let mut index = arrow + 2;
        while bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
            index += 1;
        }
        let method_start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_alphabetic) {
            index += 1;
        }
        let method = match source.get(method_start..index).unwrap_or_default() {
            "get" => "GET",
            "head" => "HEAD",
            "post" => "POST",
            "put" => "PUT",
            "patch" => "PATCH",
            "delete" => "DELETE",
            _ => {
                cursor = index.max(arrow + 2);
                continue;
            }
        };
        while bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
            index += 1;
        }
        if bytes.get(index) != Some(&b'(') {
            cursor = index.max(arrow + 2);
            continue;
        }
        index += 1;
        while bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
            index += 1;
        }
        let Some(quote @ (b'\'' | b'"')) = bytes.get(index).copied() else {
            cursor = index.max(arrow + 2);
            continue;
        };
        let call_start = arrow;
        index += 1;
        let start = index;
        while let Some(byte) = bytes.get(index) {
            if *byte == b'\\' {
                index = (index + 2).min(bytes.len());
            } else if *byte == quote {
                break;
            } else {
                index += 1;
            }
        }
        if index < bytes.len() {
            let target = String::from_utf8_lossy(&bytes[start..index]).into_owned();
            let line = source[..call_start]
                .bytes()
                .filter(|byte| *byte == b'\n')
                .count()
                + 1;
            // A variable PHP fills in at test time (`"…state=$state"`) has no value here.
            if !(quote == b'"' && has_php_interpolation(&target)) {
                calls.push((method.to_owned(), target, line));
            }
        }
        cursor = index.saturating_add(1).max(arrow + 2);
    }
    calls
}

fn add_traffic_harness_requests(
    builder: &mut CorpusBuilder,
    root: &Path,
    routes: &[RouteSpec],
) -> anyhow::Result<()> {
    let script_path = root.join("scripts/traffic.sh");
    if !script_path.is_file() {
        return Ok(());
    }
    let script = fs::read_to_string(&script_path)
        .with_context(|| format!("could not read traffic harness {}", script_path.display()))?;
    for line in script.lines() {
        let line = line.trim();
        let (function, method) = if line.starts_with("request_get ") {
            ("request_get", "GET")
        } else if line.starts_with("request_head ") {
            ("request_head", "HEAD")
        } else if line.starts_with("request_inertia_dashboard ") {
            ("request_inertia_dashboard", "GET")
        } else {
            continue;
        };
        let target = shell_quoted_values(line)
            .into_iter()
            .rev()
            .find(|value| value.starts_with('/'))
            .unwrap_or_else(|| "/".to_owned());
        let Some(route) = route_for(routes, method, &target) else {
            continue;
        };
        let mut headers = BTreeMap::from([("accept".to_owned(), "text/html".to_owned())]);
        if function == "request_inertia_dashboard" {
            headers.insert("x-inertia".to_owned(), "true".to_owned());
            headers.insert("accept".to_owned(), "application/json".to_owned());
        }
        builder.add(
            &route.pattern,
            method,
            &target,
            RequestMetadata {
                headers,
                body: None,
                user_id: Some(1),
                source: format!("traffic-harness:{}", script_path.display()),
            },
        );
    }
    Ok(())
}

fn shell_quoted_values(line: &str) -> Vec<String> {
    let mut values = Vec::new();
    let mut chars = line.char_indices();
    while let Some((_, quote @ ('\'' | '"'))) = chars.next() {
        let start = chars.clone().next().map_or(line.len(), |(index, _)| index);
        let mut end = start;
        for (index, character) in chars.by_ref() {
            if character == quote {
                end = index;
                break;
            }
        }
        if let Some(value) = line.get(start..end) {
            values.push(value.to_owned());
        }
    }
    values
}

fn add_form_request_cases(
    builder: &mut CorpusBuilder,
    legacy: &Path,
    graph: &PhpGraph,
    routes: &[RouteSpec],
) -> anyhow::Result<()> {
    for request in graph.nodes.iter().filter(|node| {
        node.kind == "class"
            && node.file.as_deref().is_some_and(|file| {
                file.contains("/Requests/") || file.starts_with("app/Http/Requests/")
            })
    }) {
        let Some(file) = request.file.as_deref() else {
            continue;
        };
        let file_path = Path::new(file);
        let file_path = if file_path.is_absolute() {
            file_path.to_path_buf()
        } else {
            legacy.join(file_path)
        };
        if !file_path.is_file() {
            continue;
        }
        let Some(route) = form_request_route(graph, request, routes) else {
            continue;
        };
        let source = fs::read_to_string(&file_path)
            .with_context(|| format!("could not read FormRequest {}", file_path.display()))?;
        let fields = required_form_fields(&source);
        if fields.is_empty() {
            continue;
        }
        let target = concrete_path(&route.path, true);
        let method = route
            .methods
            .iter()
            .find(|method| !matches!(method.as_str(), "GET" | "HEAD"))
            .map_or("POST", String::as_str);
        let headers = BTreeMap::from([
            ("accept".to_owned(), "text/html".to_owned()),
            (
                "content-type".to_owned(),
                "application/x-www-form-urlencoded".to_owned(),
            ),
        ]);
        builder.add(
            &route.pattern,
            method,
            &target,
            RequestMetadata {
                headers: headers.clone(),
                body: Some(String::new()),
                user_id: None,
                source: format!("form-request-empty:{}", file_path.display()),
            },
        );
        let values = fields
            .iter()
            .map(|(field, rules)| {
                let value = if rules.contains("email") {
                    "not-an-email"
                } else if field.to_ascii_lowercase().contains("password") {
                    "futago-invalid"
                } else {
                    ""
                };
                (field.as_str(), value)
            })
            .collect::<Vec<_>>();
        builder.add(
            &route.pattern,
            method,
            &target,
            RequestMetadata {
                headers,
                body: Some(encode_form(&values)),
                user_id: None,
                source: format!("form-request-rules:{}", file_path.display()),
            },
        );
    }
    Ok(())
}

fn form_request_route<'a>(
    graph: &PhpGraph,
    request: &GraphNode,
    routes: &'a [RouteSpec],
) -> Option<&'a RouteSpec> {
    let handlers: BTreeSet<String> = graph
        .edges
        .iter()
        .filter(|edge| {
            edge.target == request.id
                && matches!(edge.relation.as_str(), "references" | "instantiates")
        })
        .map(|edge| normalize_handler(&edge.source))
        .collect();
    routes.iter().find(|route| {
        route
            .handlers
            .iter()
            .any(|handler| handlers.contains(handler))
    })
}

fn normalize_handler(handler: &str) -> String {
    handler.trim().trim_end_matches("()").to_owned()
}

fn required_form_fields(source: &str) -> Vec<(String, String)> {
    let Some(rules_start) = source.find("function rules") else {
        return Vec::new();
    };
    let rules_source = &source[rules_start..];
    let Some(return_start) = rules_source.find("return [") else {
        return Vec::new();
    };
    let rules_source = &rules_source[return_start + "return [".len()..];
    let rules_end = rules_source
        .find("]; ")
        .or_else(|| rules_source.find("];"))
        .unwrap_or(rules_source.len());
    let mut fields = Vec::new();
    for line in rules_source[..rules_end].lines() {
        let Some((key, rules)) = line.split_once("=>") else {
            continue;
        };
        let field = key
            .trim()
            .trim_matches(|character| character == '\'' || character == '"');
        if field.is_empty() || !contains_required_rule(rules) {
            continue;
        }
        fields.push((field.to_owned(), rules.to_owned()));
    }
    fields
}

/// Every field of the FormRequest `rules()` array literal returned (also the literal merged with
/// `parent::rules()`), with its rules as written, including rules spread over several lines.
fn form_request_rules(source: &str) -> Vec<(String, String)> {
    let Some(rules_start) = source.find("function rules") else {
        return Vec::new();
    };
    let rules_source = &source[rules_start..];
    let Some(array_start) = rules_source
        .find("return ")
        .and_then(|start| rules_source[start..].find('[').map(|open| start + open))
    else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    let mut entry = String::new();
    let mut depth = 0_usize;
    let mut quote = None;
    for character in rules_source[array_start..].chars() {
        if let Some(open) = quote {
            if character == open {
                quote = None;
            }
        } else {
            match character {
                '\'' | '"' => quote = Some(character),
                '[' | '(' => depth += 1,
                ']' | ')' => {
                    depth -= 1;
                    if depth == 0 {
                        entries.push(std::mem::take(&mut entry));
                        break;
                    }
                }
                ',' if depth == 1 => {
                    entries.push(std::mem::take(&mut entry));
                    continue;
                }
                _ => {}
            }
        }
        if depth > 1 || (depth == 1 && character != '[') {
            entry.push(character);
        }
    }
    entries
        .iter()
        .filter_map(|entry| {
            let (key, rules) = entry.split_once("=>")?;
            let field = key
                .trim()
                .trim_matches(|character| character == '\'' || character == '"');
            (!field.is_empty() && !field.contains(char::is_whitespace))
                .then(|| (field.to_owned(), rules.trim().to_owned()))
        })
        .collect()
}

/// Fields of the FormRequest a route's handler takes, with their rules.
fn form_request_fields(
    legacy: &Path,
    graph: &PhpGraph,
    route: &RouteSpec,
) -> anyhow::Result<Vec<(String, String)>> {
    for request in graph.nodes.iter().filter(|node| {
        node.kind == "class"
            && node.file.as_deref().is_some_and(|file| {
                file.contains("/Requests/") || file.starts_with("app/Http/Requests/")
            })
    }) {
        let Some(file) = request.file.as_deref() else {
            continue;
        };
        if !form_request_route(graph, request, std::slice::from_ref(route))
            .is_some_and(|found| found.pattern == route.pattern)
        {
            continue;
        }
        let path = legacy.join(file);
        if !path.is_file() {
            continue;
        }
        let source = fs::read_to_string(&path)
            .with_context(|| format!("could not read FormRequest {}", path.display()))?;
        return Ok(form_request_rules(&source));
    }
    Ok(Vec::new())
}

fn contains_required_rule(rules: &str) -> bool {
    rules
        .split(|character: char| !character.is_ascii_alphanumeric() && character != '_')
        .any(|rule| rule == "required" || rule.starts_with("required_"))
}

fn encode_form(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(field, value)| {
            format!(
                "{}={}",
                form_encode_component(field),
                form_encode_component(value)
            )
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn form_encode_component(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                encoded.push(char::from(byte));
            }
            b' ' => encoded.push('+'),
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

fn add_har_requests(
    builder: &mut CorpusBuilder,
    path: &Path,
    routes: &[RouteSpec],
) -> anyhow::Result<()> {
    let input = fs::read_to_string(path)
        .with_context(|| format!("could not read HAR file {}", path.display()))?;
    let har: Value = serde_json::from_str(&input)
        .with_context(|| format!("invalid HAR JSON in {}", path.display()))?;
    let entries = har
        .get("log")
        .and_then(|log| log.get("entries"))
        .and_then(Value::as_array)
        .with_context(|| format!("HAR {} has no log.entries array", path.display()))?;
    for entry in entries {
        let Some(request) = entry.get("request") else {
            continue;
        };
        let Some(method) = request.get("method").and_then(Value::as_str) else {
            continue;
        };
        let Some(url) = request.get("url").and_then(Value::as_str) else {
            continue;
        };
        let Ok(url) = Url::parse(url) else {
            continue;
        };
        let method = method.to_ascii_uppercase();
        let target = safe_target(&url);
        let Some(route) = route_for(routes, &method, &target) else {
            continue;
        };
        let headers = request
            .get("headers")
            .and_then(Value::as_array)
            .map(|headers| {
                headers
                    .iter()
                    .filter_map(|header| {
                        let name = header.get("name")?.as_str()?.to_ascii_lowercase();
                        let value = header.get("value")?.as_str()?;
                        safe_request_header(&name).then(|| (name, value.to_owned()))
                    })
                    .collect::<BTreeMap<_, _>>()
            })
            .unwrap_or_default();
        let content_type = headers
            .get("content-type")
            .map(String::as_str)
            .unwrap_or("");
        let body = request
            .get("postData")
            .and_then(|data| data.get("text"))
            .and_then(Value::as_str)
            .and_then(|body| sanitize_har_body(body, content_type));
        builder.add(
            &route.pattern,
            &method,
            &target,
            RequestMetadata {
                headers,
                body,
                user_id: None,
                source: format!("har:{}", path.display()),
            },
        );
    }
    Ok(())
}

fn safe_target(url: &Url) -> String {
    let mut target = url.path().to_owned();
    if target.is_empty() {
        target.push('/');
    }
    if let Some(query) = url.query() {
        let safe_pairs = query
            .split('&')
            .filter(|pair| {
                let key = normalize_form_key(pair.split('=').next().unwrap_or_default());
                !is_sensitive_field(&key)
            })
            .collect::<Vec<_>>();
        if !safe_pairs.is_empty() {
            target.push('?');
            target.push_str(&safe_pairs.join("&"));
        }
    }
    target
}

fn sanitize_har_body(body: &str, content_type: &str) -> Option<String> {
    if body.len() > MAX_HAR_BODY_BYTES || content_type.to_ascii_lowercase().contains("multipart/") {
        return None;
    }
    if content_type
        .to_ascii_lowercase()
        .contains("application/x-www-form-urlencoded")
    {
        return Some(
            body.split('&')
                .filter(|pair| {
                    let name = normalize_form_key(pair.split('=').next().unwrap_or_default());
                    !is_sensitive_field(&name)
                })
                .collect::<Vec<_>>()
                .join("&"),
        );
    }
    if content_type
        .to_ascii_lowercase()
        .contains("application/json")
        && let Ok(mut value) = serde_json::from_str::<Value>(body)
    {
        redact_json(&mut value);
        return serde_json::to_string(&value).ok();
    }
    Some(body.to_owned())
}

fn redact_json(value: &mut Value) {
    match value {
        Value::Object(object) => {
            for (key, value) in object {
                if is_sensitive_field(&key.to_ascii_lowercase()) {
                    *value = Value::String("[redacted]".to_owned());
                } else {
                    redact_json(value);
                }
            }
        }
        Value::Array(values) => values.iter_mut().for_each(redact_json),
        _ => {}
    }
}

fn is_sensitive_field(field: &str) -> bool {
    ["password", "secret", "token", "authorization", "cookie"]
        .iter()
        .any(|sensitive| field.contains(sensitive))
}

fn normalize_form_key(field: &str) -> String {
    percent_decode(&field.replace('+', " "))
        .unwrap_or_else(|| field.to_owned())
        .to_ascii_lowercase()
}

fn safe_request_header(name: &str) -> bool {
    matches!(
        name,
        "accept" | "content-type" | "x-inertia" | "x-requested-with" | "x-inertia-version"
    )
}

fn split_requests(
    builder: CorpusBuilder,
    routes: &[RouteSpec],
) -> anyhow::Result<Vec<CorpusRecord>> {
    let mut by_route: BTreeMap<String, Vec<RequestDraft>> = BTreeMap::new();
    for request in builder.requests.into_values() {
        by_route
            .entry(request.route.clone())
            .or_default()
            .push(request);
    }
    let expected_routes: BTreeSet<&str> =
        routes.iter().map(|route| route.pattern.as_str()).collect();
    ensure!(
        by_route
            .keys()
            .all(|route| expected_routes.contains(route.as_str())),
        "corpus contains a request that does not match the application route inventory"
    );
    for route in routes {
        let samples = by_route.get_mut(&route.pattern).with_context(|| {
            format!(
                "no corpus request covers phpgraph route `{}`",
                route.pattern
            )
        })?;
        samples.sort_by(|left, right| left.key.cmp(&right.key));
        ensure!(
            samples.len() >= 2,
            "route `{}` needs distinct train and held-out examples",
            route.pattern
        );
    }

    let mut records = Vec::new();
    for (_, mut samples) in by_route {
        samples.sort_by(|left, right| left.key.cmp(&right.key));
        // Real-id write probes carry their split, so adding them keeps every other assignment.
        let mut index = 0usize;
        for request in samples {
            let split = if let Some(split) = seeded_split(&request.sources) {
                split
            } else {
                index += 1;
                match index - 1 {
                    0 => StoredSplit::Train,
                    1 => StoredSplit::HeldOut,
                    _ if stable_hash(&request.key).is_multiple_of(5) => StoredSplit::HeldOut,
                    _ => StoredSplit::Train,
                }
            };
            records.push(CorpusRecord {
                id: format!("req-{:016x}", stable_hash(&request.key)),
                route: request.route,
                method: request.method,
                target: request.target,
                headers: request.headers,
                body: request.body,
                user_id: request.user_id,
                sources: request.sources.into_iter().collect(),
                split,
            });
        }
    }
    records.sort_by(|left, right| left.route.cmp(&right.route).then(left.id.cmp(&right.id)));
    Ok(records)
}

fn write_corpus(
    directory: &Path,
    routes: &[RouteSpec],
    records: &[CorpusRecord],
) -> anyhow::Result<CorpusManifest> {
    fs::create_dir_all(directory)
        .with_context(|| format!("could not create corpus directory {}", directory.display()))?;
    let train: Vec<&CorpusRecord> = records
        .iter()
        .filter(|record| record.split == StoredSplit::Train)
        .collect();
    let held_out: Vec<&CorpusRecord> = records
        .iter()
        .filter(|record| record.split == StoredSplit::HeldOut)
        .collect();
    write_jsonl(&directory.join("train.jsonl"), &train)?;
    write_jsonl(&directory.join("held-out.jsonl"), &held_out)?;
    let mut source_counts = BTreeMap::new();
    for record in records {
        for source in &record.sources {
            let kind = source.split(':').next().unwrap_or(source);
            *source_counts.entry(kind.to_owned()).or_insert(0) += 1;
        }
    }
    let manifest = CorpusManifest {
        format_version: CORPUS_FORMAT_VERSION,
        routes: routes.iter().map(|route| route.pattern.clone()).collect(),
        train_records: train.len(),
        held_out_records: held_out.len(),
        source_counts,
    };
    let manifest_json =
        serde_json::to_vec_pretty(&manifest).context("could not encode corpus manifest")?;
    fs::write(directory.join("manifest.json"), manifest_json)
        .with_context(|| format!("could not write corpus manifest in {}", directory.display()))?;
    Ok(manifest)
}

fn write_jsonl(path: &Path, records: &[&CorpusRecord]) -> anyhow::Result<()> {
    let mut output = String::new();
    for record in records {
        output.push_str(&serde_json::to_string(record).context("could not encode corpus record")?);
        output.push('\n');
    }
    fs::write(path, output).with_context(|| format!("could not write {}", path.display()))
}

fn read_records(path: &Path, expected_split: StoredSplit) -> anyhow::Result<Vec<CorpusRecord>> {
    let input =
        fs::read_to_string(path).with_context(|| format!("could not read {}", path.display()))?;
    input
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, line)| {
            let record: CorpusRecord = serde_json::from_str(line).with_context(|| {
                format!("invalid corpus record at {}:{}", path.display(), index + 1)
            })?;
            ensure!(
                record.split == expected_split,
                "{}:{} is in the wrong split file",
                path.display(),
                index + 1
            );
            Ok(record)
        })
        .collect()
}

fn route_for<'a>(routes: &'a [RouteSpec], method: &str, target: &str) -> Option<&'a RouteSpec> {
    let path = target.split('?').next().unwrap_or(target);
    routes.iter().find(|route| {
        let method_matches = route
            .methods
            .iter()
            .any(|candidate| candidate == method || (method == "HEAD" && candidate == "GET"));
        method_matches && route_path_matches(&route.path, path)
    })
}

fn route_path_matches(pattern: &str, path: &str) -> bool {
    let pattern_parts: Vec<&str> = pattern.split('/').filter(|part| !part.is_empty()).collect();
    let path_parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let (mut pattern_index, mut path_index) = (0, 0);
    while pattern_index < pattern_parts.len() {
        let segment = pattern_parts[pattern_index];
        if segment.starts_with('{') && segment.ends_with("?}") {
            if path_index < path_parts.len() {
                path_index += 1;
            }
        } else {
            let Some(actual) = path_parts.get(path_index) else {
                return false;
            };
            if !(segment.starts_with('{') && segment.ends_with('}')) && segment != *actual {
                return false;
            }
            path_index += 1;
        }
        pattern_index += 1;
    }
    path_index == path_parts.len()
}

fn resolve_path(root: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    }
}

fn stable_hash(value: &str) -> u64 {
    value.bytes().fold(0xcbf29ce484222325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    })
}

fn validate_base_url(value: &str, name: &str) -> anyhow::Result<()> {
    let url =
        Url::parse(value).with_context(|| format!("invalid {name} upstream URL `{value}`"))?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.query().is_none()
            && url.fragment().is_none(),
        "{name} upstream must be an HTTP(S) base URL without a query or fragment"
    );
    Ok(())
}

fn identity_secret(legacy: &Path) -> anyhow::Result<Option<String>> {
    if let Some(secret) = env::var("FUTAGO_IDENTITY_SECRET")
        .ok()
        .filter(|value| !value.is_empty())
    {
        return Ok(Some(secret));
    }
    let env_path = legacy.join(".env");
    let Ok(input) = fs::read_to_string(&env_path) else {
        return Ok(None);
    };
    Ok(input.lines().find_map(|line| {
        let value = line.strip_prefix("FUTAGO_IDENTITY_SECRET=")?.trim();
        let value = value.trim_matches(['\'', '"']);
        (!value.is_empty()).then(|| value.to_owned())
    }))
}

async fn prime_cookies(client: &Client, base_url: &str, host: &HeaderValue) -> CookieJar {
    let mut cookies = CookieJar::default();
    // The session remembers this URL for `Redirect::back()`: it must carry the shared `Host` too.
    if let Ok(response) = client
        .get(join_url(base_url, "/login"))
        .header(reqwest::header::HOST, host.clone())
        .send()
        .await
    {
        cookies.absorb(response.headers());
    }
    cookies
}

#[derive(Debug, Default)]
struct CookieJar {
    values: BTreeMap<String, String>,
}

impl CookieJar {
    fn absorb(&mut self, headers: &HeaderMap) {
        for header in headers.get_all(SET_COOKIE) {
            let Ok(header) = header.to_str() else {
                continue;
            };
            let Some((name, value)) = header.split(';').next().unwrap_or_default().split_once('=')
            else {
                continue;
            };
            if value.is_empty() {
                self.values.remove(name);
            } else {
                self.values.insert(name.to_owned(), value.to_owned());
            }
        }
    }

    fn cookie_header(&self) -> Option<String> {
        (!self.values.is_empty()).then(|| {
            self.values
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect::<Vec<_>>()
                .join("; ")
        })
    }

    fn xsrf_header(&self) -> Option<String> {
        self.values
            .get("XSRF-TOKEN")
            .and_then(|value| percent_decode(value))
    }
}

fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = value.get(index + 1..index + 3)?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

struct ReplayResponse {
    response: CapturedResponse,
    failed: bool,
}

async fn capture_request(
    client: &Client,
    base_url: &str,
    host: &HeaderValue,
    record: &CorpusRecord,
    authenticator: &Authenticator,
    cookies: &mut CookieJar,
) -> ReplayResponse {
    let started = Instant::now();
    let method = match Method::from_bytes(record.method.as_bytes()) {
        Ok(method) => method,
        Err(error) => return failed_response(error.to_string(), started.elapsed()),
    };
    let mut request = client.request(method.clone(), join_url(base_url, &record.target));
    for (name, value) in &record.headers {
        let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) else {
            continue;
        };
        request = request.header(name, value);
    }
    request = request.header(reqwest::header::HOST, host.clone());
    if let Some(user_id) = record.user_id {
        match authenticator {
            Authenticator::Anonymous => {}
            Authenticator::Identity(signer) => {
                let issued_at = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |time| time.as_secs());
                if let Ok(value) = HeaderValue::from_str(&signer.sign(user_id, issued_at)) {
                    request = request.header(IDENTITY_HEADER, value);
                }
            }
            Authenticator::Bearer { name, values } => {
                if let Some(value) = values.get(&user_id) {
                    request = request.header(name.clone(), value.clone());
                }
            }
        }
    }
    if !matches!(method, Method::GET | Method::HEAD | Method::OPTIONS) {
        if let Some(cookie) = cookies.cookie_header() {
            request = request.header(reqwest::header::COOKIE, cookie);
        }
        if let Some(xsrf) = cookies.xsrf_header() {
            request = request.header("x-xsrf-token", xsrf);
        }
    }
    if let Some(body) = &record.body {
        request = request.body(body.clone());
        if !record.headers.contains_key("content-type") {
            request = request.header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            );
        }
    }
    let mut response = match request.send().await {
        Ok(response) => response,
        Err(error) => return failed_response(error.to_string(), started.elapsed()),
    };
    cookies.absorb(response.headers());
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (name.as_str().to_owned(), value.to_owned()))
        })
        .collect();
    let mut body = Vec::new();
    let mut failed = false;
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let remaining = MAX_RESPONSE_BODY_BYTES.saturating_sub(body.len());
                body.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
                if body.len() >= MAX_RESPONSE_BODY_BYTES {
                    break;
                }
            }
            Ok(None) => break,
            Err(error) => {
                body.extend_from_slice(error.to_string().as_bytes());
                failed = true;
                break;
            }
        }
    }
    ReplayResponse {
        response: CapturedResponse::new(status, headers, body, started.elapsed()),
        failed,
    }
}

/// The PHP answers to the train probes of `route`, stored in `directory` for the port's tests to
/// compare with byte for byte: `<id>.json` (request, with the `Host` that PHP built its absolute
/// URLs from, and status) and the body, as `<id>.html`, `<id>.json.body` or `<id>.txt`. A write
/// probe runs as replay runs it, on a fresh PHP copy of the seeded database, and its `<id>.json`
/// adds `rows`, the cells PHP changed. Held-out probes stay unseen. Returns how many were stored.
pub(crate) async fn store_php_answers(
    root: &Path,
    app: &AppConfig,
    route: &str,
    directory: &Path,
) -> anyhow::Result<usize> {
    let corpus_directory = resolve_path(root, &app.corpus);
    let train_path = corpus_directory.join("train.jsonl");
    if !train_path.is_file() {
        return Ok(0);
    }
    let records = answer_records(read_records(&train_path, StoredSplit::Train)?, route);
    if records.is_empty() {
        return Ok(0);
    }
    let has_writes = records.iter().any(|record| !is_read(&record.method));
    ensure!(
        !has_writes || crate::environment::running_ports(root).is_some(),
        "{route} has write probes: PHP answers them on fresh database copies, so run `futago env up` first"
    );

    let config_path = crate::commands::config_path();
    let config_text = fs::read_to_string(&config_path)
        .with_context(|| format!("could not read config at {}", config_path.display()))?;
    let config: ReplayConfig = toml::from_str(&config_text)
        .with_context(|| format!("invalid replay config at {}", config_path.display()))?;
    let legacy_url = crate::environment::running_ports(root).map_or_else(
        || config.upstreams.legacy.clone(),
        |(legacy_port, _)| format!("http://127.0.0.1:{legacy_port}"),
    );
    validate_base_url(&legacy_url, "legacy")?;
    let public_host = public_host(&legacy_url)?;
    let host = public_host
        .to_str()
        .context("the legacy upstream host is not text")?
        .to_owned();
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .context("could not create the HTTP client")?;
    let mut cookies = prime_cookies(&client, &legacy_url, &public_host).await;
    let authenticator = authenticator(root, app, &records)?;
    let signed = |record: &CorpusRecord| {
        record
            .sources
            .iter()
            .any(|source| source.starts_with(SIGNED_URL_SOURCE))
    };
    let app_key = if records.iter().any(signed) {
        Some(legacy_app_key(&root.join(&app.legacy))?)
    } else {
        None
    };

    fs::create_dir_all(directory)
        .with_context(|| format!("could not create {}", directory.display()))?;
    let mut stored = 0;
    for record in &records {
        // Corpora built before interpolated targets were dropped still hold them.
        if has_php_interpolation(&record.target) {
            eprintln!(
                "warning: skipping PHP answer {} for {} {}: its target holds an unfilled PHP variable",
                record.id, record.method, record.target
            );
            continue;
        }
        stored += 1;
        let mut request = record.clone();
        if let Some(key) = app_key.as_deref().filter(|_| signed(record)) {
            request.target = signed_target(&record.target, &host, key);
        }
        let write = !is_read(&record.method);
        if write {
            crate::environment::reset_legacy_for_answers(root)
                .context("could not reset the PHP database copy before a write")?;
            // The restarted app has no sessions: take fresh CSRF cookies.
            cookies = prime_cookies(&client, &legacy_url, &public_host).await;
            if is_repeated_write(&record.target) {
                capture_request(
                    &client,
                    &legacy_url,
                    &public_host,
                    &request,
                    &authenticator,
                    &mut cookies,
                )
                .await;
            }
        }
        let answer = capture_request(
            &client,
            &legacy_url,
            &public_host,
            &request,
            &authenticator,
            &mut cookies,
        )
        .await;
        ensure!(
            !answer.failed,
            "the PHP app at {legacy_url} did not answer {} {}: {}; start it (its setup script or `futago env up`) before porting",
            request.method,
            request.target,
            String::from_utf8_lossy(&answer.response.body)
        );
        let content_type = answer
            .response
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
            .map(|(_, value)| value.clone())
            .unwrap_or_default();
        let extension = if content_type.contains("html") {
            "html"
        } else if content_type.contains("json") {
            "json.body"
        } else {
            "txt"
        };
        let mut metadata = serde_json::json!({
            "method": request.method,
            "host": host,
            "target": request.target,
            "user_id": request.user_id,
            "status": answer.response.status,
            "content_type": content_type,
            "body": format!("{}.{extension}", record.id),
        });
        if write {
            let (template, legacy_rows) = crate::environment::snapshot_legacy(root)
                .context("could not read the PHP database copy after a write")?;
            metadata["rows"] = serde_json::to_value(crate::rows::changes(&template, &legacy_rows))?;
        }
        let metadata_path = directory.join(format!("{}.json", record.id));
        fs::write(
            &metadata_path,
            serde_json::to_string_pretty(&metadata)? + "\n",
        )
        .with_context(|| format!("could not write {}", metadata_path.display()))?;
        let body_path = directory.join(format!("{}.{extension}", record.id));
        fs::write(&body_path, &answer.response.body)
            .with_context(|| format!("could not write {}", body_path.display()))?;
    }
    if has_writes {
        crate::environment::reset_legacy_for_answers(root)
            .context("could not reset the PHP database copy after the writes")?;
    }
    Ok(stored)
}

/// The train probes of `route` that PHP answers for the port: the reads first, on the seeded
/// data, then every write but a blocked route's, as `replay --allow-writes` sends them, each
/// later on a fresh copy.
fn answer_records(records: Vec<CorpusRecord>, route: &str) -> Vec<CorpusRecord> {
    let mut records: Vec<CorpusRecord> = records
        .into_iter()
        .filter(|record| same_route(&record.route, route) && !is_blocked_route(&record.route))
        .collect();
    records.sort_by_key(|record| !is_read(&record.method));
    records
}

/// Whether the corpus route `GET|HEAD /chirps` is phpgraph's `GET /chirps`: the same path, and
/// every method of the label among the record's.
fn same_route(record_route: &str, label: &str) -> bool {
    let (Some((record_methods, record_path)), Some((methods, path))) =
        (record_route.split_once(' '), label.split_once(' '))
    else {
        return record_route == label;
    };
    record_path == path
        && methods
            .split('|')
            .all(|method| record_methods.split('|').any(|other| other == method))
}

/// How replay authenticates a record that carries a `user_id`.
enum Authenticator {
    /// No record is authenticated.
    Anonymous,
    Identity(IdentitySigner),
    /// The PHP-issued token header of each user, the same for both apps.
    Bearer {
        name: HeaderName,
        values: BTreeMap<u64, HeaderValue>,
    },
}

fn authenticator(
    root: &Path,
    app: &AppConfig,
    records: &[CorpusRecord],
) -> anyhow::Result<Authenticator> {
    let user_ids: BTreeSet<u64> = records.iter().filter_map(|record| record.user_id).collect();
    match app.auth {
        AuthMode::Identity => {
            let signer = identity_secret(&root.join(&app.legacy))?
                .map(|secret| IdentitySigner::new(secret.into_bytes()))
                .transpose()
                .context("could not create identity signer")?;
            ensure!(
                signer.is_some() || user_ids.is_empty(),
                "corpus contains authenticated requests but FUTAGO_IDENTITY_SECRET is unavailable"
            );
            Ok(signer.map_or(Authenticator::Anonymous, Authenticator::Identity))
        }
        AuthMode::Bearer => {
            let (name, template) = app
                .token_header()
                .context("auth = \"bearer\" needs a token_header")?;
            let name = HeaderName::from_bytes(name.as_bytes())
                .context("token_header has an invalid header name")?;
            let tokens = issue_tokens(root, app, &user_ids)?;
            let values = tokens
                .into_iter()
                .map(|(user_id, token)| {
                    HeaderValue::from_str(&template.replace("{token}", &token))
                        .map(|value| (user_id, value))
                        .with_context(|| {
                            format!("the token of user {user_id} is not a header value")
                        })
                })
                .collect::<anyhow::Result<_>>()?;
            Ok(Authenticator::Bearer { name, values })
        }
    }
}

/// Asks the PHP app for each user's token in one tinker run; the ids are numbers, so the
/// generated PHP holds no corpus text.
fn issue_tokens(
    root: &Path,
    app: &AppConfig,
    user_ids: &BTreeSet<u64>,
) -> anyhow::Result<BTreeMap<u64, String>> {
    if user_ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let expression = app
        .token_command
        .as_deref()
        .context("auth = \"bearer\" needs a token_command")?;
    let code = token_script(expression, user_ids);
    let output = crate::environment::legacy_artisan(root, app, &["tinker", "--execute", &code])?;
    ensure!(
        output.status.success(),
        "token_command failed in tinker: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let tokens = parse_tokens(&String::from_utf8_lossy(&output.stdout), user_ids);
    let missing: Vec<_> = user_ids
        .iter()
        .filter(|user_id| !tokens.contains_key(user_id))
        .collect();
    ensure!(
        missing.is_empty(),
        "token_command returned no token for users {missing:?}"
    );
    Ok(tokens)
}

fn token_script(expression: &str, user_ids: &BTreeSet<u64>) -> String {
    user_ids
        .iter()
        .map(|user_id| {
            let expression = expression.replace("{user_id}", &user_id.to_string());
            format!("echo 'futago-token {user_id} ', ({expression}), PHP_EOL;")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_tokens(output: &str, user_ids: &BTreeSet<u64>) -> BTreeMap<u64, String> {
    output
        .lines()
        .filter_map(|line| {
            let mut parts = line.trim().split(' ');
            let (Some("futago-token"), Some(user_id), Some(token), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                return None;
            };
            let user_id = user_id.parse().ok()?;
            (user_ids.contains(&user_id) && !token.is_empty()).then(|| (user_id, token.to_owned()))
        })
        .collect()
}

fn failed_response(error: String, latency: Duration) -> ReplayResponse {
    ReplayResponse {
        response: CapturedResponse::new(599, Vec::new(), error, latency),
        failed: true,
    }
}

fn public_host(base_url: &str) -> anyhow::Result<HeaderValue> {
    let url = Url::parse(base_url)
        .with_context(|| format!("invalid legacy upstream URL `{base_url}`"))?;
    let host = url
        .host_str()
        .with_context(|| format!("legacy upstream URL `{base_url}` has no host"))?;
    let authority = match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };
    HeaderValue::from_str(&authority).context("legacy upstream host is not a valid header value")
}

/// A PHP test may call `$this->get('lastfm/callback')`: Laravel reads it from the site root.
fn join_url(base_url: &str, target: &str) -> String {
    let separator = if target.starts_with('/') { "" } else { "/" };
    format!("{}{separator}{target}", base_url.trim_end_matches('/'))
}

fn request_representation(record: &CorpusRecord) -> &'static str {
    if record.method == "GET"
        && record
            .headers
            .get("x-inertia")
            .is_some_and(|value| value.eq_ignore_ascii_case("true"))
    {
        "inertia"
    } else if record.method == "GET"
        && record
            .headers
            .get("accept")
            .is_some_and(|value| value.contains("text/html"))
    {
        "html"
    } else {
        "other"
    }
}

fn query_shape(target: &str) -> String {
    let Some((_, query)) = target.split_once('?') else {
        return "<none>".to_owned();
    };
    let mut keys: Vec<&str> = query
        .split('&')
        .filter_map(|pair| {
            pair.split_once('=')
                .map_or(Some(pair), |(key, _)| Some(key))
        })
        .filter(|key| !key.is_empty())
        .collect();
    keys.sort_unstable();
    keys.dedup();
    if keys.is_empty() {
        "<none>".to_owned()
    } else {
        keys.join("&")
    }
}

fn split_name(split: ReplaySplit) -> &'static str {
    match split {
        ReplaySplit::Train => "train",
        ReplaySplit::HeldOut => "held-out",
        ReplaySplit::All => "all",
    }
}

fn is_read(method: &str) -> bool {
    matches!(method, "GET" | "HEAD" | "OPTIONS")
}

/// A row each app changed differently makes the request a mismatch, even with equal responses.
fn add_row_differences(outcome: &mut DiffOutcome, differences: Vec<crate::rows::RowDifference>) {
    if differences.is_empty() {
        return;
    }
    outcome.matched = false;
    outcome
        .differences
        .extend(differences.into_iter().map(|difference| Difference {
            path: difference.path,
            legacy: difference.legacy,
            next: difference.next,
        }));
}

fn safe_to_replay(record: &CorpusRecord) -> bool {
    if matches!(record.method.as_str(), "GET" | "HEAD" | "OPTIONS") {
        return true;
    }
    !record
        .sources
        .iter()
        .any(|source| source.starts_with("har:") || source.starts_with("php-feature-test:"))
        && record.sources.iter().any(|source| {
            source.starts_with("phpgraph-route") || source.starts_with("form-request-")
        })
}

fn is_blocked_route(route: &str) -> bool {
    matches!(
        route,
        "POST /_ignition/execute-solution" | "POST /_ignition/update-config"
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn matches_a_corpus_route_to_the_phpgraph_label() {
        assert!(super::same_route("GET|HEAD /chirps", "GET /chirps"));
        assert!(super::same_route("GET|HEAD /chirps", "GET|HEAD /chirps"));
        assert!(!super::same_route("GET|HEAD /chirps", "POST /chirps"));
        assert!(!super::same_route(
            "GET|HEAD /chirps/{chirp}/edit",
            "GET /chirps"
        ));
    }

    use std::{
        collections::{BTreeMap, BTreeSet},
        env, fs,
        path::Path,
    };

    use futago_diff::{BodyKind, DiffOutcome};

    use super::{
        BEHAVIOR_SOURCE, CorpusBuilder, PhpGraph, ProxyConfig, REAL_ID_SOURCE, RequestMetadata,
        RouteSpec, SIGNED_URL_SOURCE, StoredSplit, VALIDATION_CASE_SOURCE, Value,
        add_configured_routes, add_inline_write_probes, add_repeated_writes, add_route_probes,
        add_row_differences, as_json_api, authorizes, contains_required_rule, form_request_rules,
        invalid_form_request_body, is_blocked_route, is_idempotent_write, is_repeated_write,
        method_source, middleware_in_definition, nested_path, parse_tokens, php_http_calls,
        public_host, query_shape, quoted_strings, request_headers, required_form_fields, route_for,
        route_specs, sanitize_har_body, seeded_path, seeded_split, signed_target, split_requests,
        token_script, valid_form_request_body, valid_value, validation_data_key, validation_fields,
    };
    use crate::rows::RowDifference;

    const GRAPH: &str =
        include_str!("../../futago-graph/tests/fixtures/pingcrm-minimal-graph.json");
    const CONFIG: &str = include_str!("../../../futago.toml");

    #[test]
    fn php_answers_cover_the_writes_replay_sends_after_the_reads() {
        let record = |id: &str, route: &str, method: &str, source: &str| super::CorpusRecord {
            id: id.to_owned(),
            route: route.to_owned(),
            method: method.to_owned(),
            target: "/x".to_owned(),
            headers: BTreeMap::new(),
            body: None,
            user_id: Some(1),
            sources: vec![source.to_owned()],
            split: StoredSplit::Train,
        };
        let records = vec![
            record("write", "POST|PUT /x", "PUT", "phpgraph-route-write:plain"),
            record("har", "POST|PUT /x", "POST", "har:session.har"),
            record("read", "GET /x", "GET", "phpgraph-route"),
            record("valid", "POST|PUT /x", "POST", "real-id-write:train:valid"),
            record("other", "PUT /y", "PUT", "phpgraph-route"),
        ];
        let ids = |route: &str| -> Vec<String> {
            super::answer_records(records.clone(), route)
                .into_iter()
                .map(|record| record.id)
                .collect()
        };
        assert_eq!(ids("PUT /x"), ["write", "har", "valid"]);
        assert_eq!(ids("GET /x"), ["read"]);

        let ignition = record(
            "ignition",
            "POST /_ignition/update-config",
            "POST",
            "phpgraph-route",
        );
        assert!(super::answer_records(vec![ignition], "POST /_ignition/update-config").is_empty());
    }

    #[test]
    fn a_resource_constructor_authorizes_only_the_methods_that_take_the_record() {
        let legacy = env::temp_dir().join(format!("futago-authorize-{}", std::process::id()));
        fs::create_dir_all(&legacy).expect("temp legacy dir");
        fs::write(
            legacy.join("ChirpController.php"),
            "<?php\nclass ChirpController\n{\n    public function __construct()\n    {\n        $this->authorizeResource(Chirp::class, 'chirp');\n    }\n\n    public function index() {}\n\n    public function edit(Chirp $chirp) {}\n}\n",
        )
        .expect("controller written");
        let node = |method: &str, line: u64| {
            serde_json::json!({
                "id": format!("App\\ChirpController::{method}"),
                "label": format!("ChirpController::{method}()"),
                "kind": "method",
                "file": "ChirpController.php",
                "line": line,
            })
        };
        let graph = PhpGraph::from_json(
            &serde_json::json!({
                "version": 2,
                "meta": {"root": "/", "generatedAt": "", "fingerprint": "", "phpgraph": {"version": "2.5.0", "builder": ""}, "summary": {}},
                "nodes": [node("index", 9), node("edit", 11)],
                "edges": [],
            })
            .to_string(),
        )
        .expect("graph parses");
        let route = |method: &str| RouteSpec {
            pattern: format!("GET|HEAD /chirps/{method}"),
            path: "/chirps/{chirp}".to_owned(),
            methods: vec!["GET".to_owned()],
            handlers: BTreeSet::from([format!("App\\ChirpController::{method}")]),
            inventory_source: "phpgraph-route",
        };
        let none = BTreeSet::new();
        let authorized = |method: &str| {
            authorizes(&legacy, &graph, &route(method), &none, &[]).expect("handler readable")
        };
        assert!(authorized("edit"));
        assert!(!authorized("index"));
        fs::remove_dir_all(&legacy).expect("temp legacy dir removed");

        let unguarded = RouteSpec {
            handlers: BTreeSet::new(),
            ..route("show")
        };
        let check = |middleware: &[&str], handler: &str| {
            let middleware = middleware.iter().map(|name| (*name).to_owned()).collect();
            authorizes(
                Path::new("/"),
                &graph,
                &unguarded,
                &middleware,
                &[handler.to_owned()],
            )
            .expect("no file read")
        };
        assert!(check(&["can"], ""));
        assert!(check(&[], "Gate::authorize('update', $chirp);"));
        assert!(check(&[], "$this->authorize('update', $chirp);"));
        assert!(!check(&["auth"], "return view('chirps.edit');"));
    }

    #[test]
    fn signs_a_probe_as_laravel_php_does() {
        // The vector `futago_laravel::verify_email` checks, printed by PHP's `hash_hmac`.
        let target = "/verify-email/7/3ca93ad87e0bb737e653b66ad67731e86bbc050f?expires=1797242837";
        assert_eq!(
            signed_target(
                target,
                "localhost:8002",
                "base64:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8="
            ),
            format!(
                "{target}&signature=15000a9f34e5027ddd534f13f46d9816181cb4f5a35a5521a7a0d184efa5b8e0"
            )
        );
        assert!(
            seeded_split(&BTreeSet::from([
                format!("{BEHAVIOR_SOURCE}held-out:signed"),
                format!("{SIGNED_URL_SOURCE}held-out"),
            ])) == Some(StoredSplit::HeldOut)
        );
    }

    #[test]
    fn idempotent_writes_get_a_repeated_probe() {
        assert!(is_idempotent_write(
            "$profile->followers()->syncWithoutDetaching($request->user());"
        ));
        assert!(!is_idempotent_write(
            "$profile->followers()->detach($user);"
        ));

        let route = RouteSpec {
            pattern: "POST /api/profiles/{username}/follow".to_owned(),
            path: "/api/profiles/{username}/follow".to_owned(),
            methods: vec!["POST".to_owned()],
            handlers: BTreeSet::new(),
            inventory_source: "phpgraph-route",
        };
        let mut builder = CorpusBuilder::default();
        add_inline_write_probes(&mut builder, &route, "POST", &[]);
        add_repeated_writes(&mut builder, &route);

        let repeats = builder
            .requests
            .values()
            .filter(|draft| is_repeated_write(&draft.target))
            .map(|draft| (draft.target.as_str(), draft.sources.clone()))
            .collect::<Vec<_>>();
        assert_eq!(
            repeats,
            [
                (
                    "/api/profiles/1/follow?futago_repeat=2",
                    BTreeSet::from(["real-id-write:train:repeat".to_owned()])
                ),
                (
                    "/api/profiles/2/follow?futago_repeat=2",
                    BTreeSet::from(["real-id-write:held-out:repeat".to_owned()])
                ),
            ]
        );
        assert!(!is_repeated_write(
            "/api/profiles/2/follow?futago_repeat=20"
        ));
    }

    #[test]
    fn replay_host_is_the_legacy_authority() {
        assert_eq!(
            public_host("http://127.0.0.1:8000/").expect("host"),
            "127.0.0.1:8000"
        );
        assert_eq!(
            public_host("https://crm.example.test").expect("host"),
            "crm.example.test"
        );
    }

    #[test]
    fn derives_get_and_head_routes_from_phpgraph_and_keeps_each_in_both_splits() {
        let graph = PhpGraph::from_json(GRAPH).expect("graph parses");
        let routes = route_specs(&graph);
        let route = routes
            .iter()
            .find(|route| route.pattern == "GET|HEAD /contacts")
            .expect("contacts route exists");
        assert!(route.methods.iter().any(|method| method == "GET"));
        assert!(route.methods.iter().any(|method| method == "HEAD"));

        let mut builder = CorpusBuilder::default();
        add_route_probes(&mut builder, &routes);
        let records = split_requests(builder, &routes).expect("all graph routes split");
        let train: Vec<_> = records
            .iter()
            .filter(|record| {
                record.route == "GET|HEAD /contacts" && record.split == StoredSplit::Train
            })
            .collect();
        let held_out: Vec<_> = records
            .iter()
            .filter(|record| {
                record.route == "GET|HEAD /contacts" && record.split == StoredSplit::HeldOut
            })
            .collect();
        assert!(!train.is_empty());
        assert!(!held_out.is_empty());
    }

    #[test]
    fn includes_configured_framework_routes_and_blocks_ignition_mutations() {
        let graph = PhpGraph::from_json(GRAPH).expect("graph parses");
        let config = ProxyConfig::from_toml(CONFIG).expect("proxy config parses");
        let mut routes = route_specs(&graph);
        add_configured_routes(&mut routes, &config);

        assert_eq!(routes.len(), config.routes.len());
        assert!(routes.iter().any(|route| route.pattern == "GET|HEAD /up"));
        assert!(
            routes
                .iter()
                .any(|route| route.pattern == "GET|HEAD /sanctum/csrf-cookie")
        );
        assert!(is_blocked_route("POST /_ignition/execute-solution"));
        assert!(is_blocked_route("POST /_ignition/update-config"));
        assert!(!is_blocked_route("GET|HEAD /_ignition/health-check"));
    }

    #[test]
    fn matches_dynamic_routes_and_rejects_unmatched_paths() {
        let graph = PhpGraph::from_json(GRAPH).expect("graph parses");
        let routes = route_specs(&graph);

        assert!(route_for(&routes, "GET", "/contacts/7/edit").is_some());
        assert!(route_for(&routes, "POST", "/contacts/7/edit").is_none());
        assert!(route_for(&routes, "GET", "/not-a-pingcrm-route").is_none());
    }

    #[test]
    fn extracts_literal_http_calls_from_php_feature_tests() {
        let calls = php_http_calls(
            "$this->actingAs($user)->get('/contacts?search=Martin');\n$this->post(\"/login\");",
        );

        assert_eq!(calls[0].0, "GET");
        assert_eq!(calls[0].1, "/contacts?search=Martin");
        assert_eq!(calls[1].0, "POST");
        assert_eq!(calls[1].1, "/login");
    }

    #[test]
    fn drops_test_calls_whose_target_php_interpolates() {
        let calls = php_http_calls(
            "$this->get(\"lastfm/callback?token=lastfm-token&state=$state\");\n\
             $this->get(\"lastfm/callback?state={$flow->state}\");\n\
             $this->get('lastfm/callback?state=$state');\n\
             $this->get(\"lastfm/callback?token=lastfm-token&state=unknown\");",
        );

        let targets: Vec<_> = calls.iter().map(|call| call.1.as_str()).collect();
        assert_eq!(
            targets,
            [
                "lastfm/callback?state=$state",
                "lastfm/callback?token=lastfm-token&state=unknown"
            ]
        );
        assert_eq!(
            super::join_url("http://127.0.0.1:8014/", "lastfm/callback?state=unknown"),
            "http://127.0.0.1:8014/lastfm/callback?state=unknown"
        );
        assert_eq!(super::join_url("http://php", "/login"), "http://php/login");
        assert!(super::has_php_interpolation("a?state=$state"));
        assert!(!super::has_php_interpolation("a?price=5$"));
    }

    #[test]
    fn form_rule_detection_and_har_redaction_drop_credentials() {
        assert!(contains_required_rule("'required|string|email',"));
        assert!(!contains_required_rule("'nullable|string',"));
        let fields = required_form_fields(
            "public function rules(): array { return [\n 'email' => 'required|string|email',\n 'password' => 'required|string',\n ]; }",
        );
        assert_eq!(
            fields
                .iter()
                .map(|(field, _)| field.as_str())
                .collect::<Vec<_>>(),
            ["email", "password"]
        );
        assert_eq!(
            sanitize_har_body(
                "email=a%40example.test&password=secret",
                "application/x-www-form-urlencoded"
            ),
            Some("email=a%40example.test".to_owned())
        );
        assert_eq!(
            sanitize_har_body("pass%77ord=secret", "application/x-www-form-urlencoded"),
            Some(String::new())
        );
    }

    #[test]
    fn query_shapes_keep_keys_and_ignore_values() {
        assert_eq!(query_shape("/contacts?search=one&page=2"), "page&search");
        assert_eq!(query_shape("/contacts?page=9&search=other"), "page&search");
        assert_eq!(query_shape("/contacts"), "<none>");
    }

    #[test]
    fn reads_inline_validation_rules_of_the_handler_method_only() {
        let source = r#"<?php
class ContactsController
{
    public function update(Contact $contact): RedirectResponse
    {
        $contact->update(
            Request::validate([
                'first_name' => ['required', 'max:50'],
                'organization_id' => [
                    'nullable',
                    Rule::exists('organizations', 'id')->where(fn ($query) => $query->where('account_id', 1)),
                ],
                'email' => ['nullable', 'max:50', 'email'],
            ])
        );
    }

    public function store(): RedirectResponse
    {
        Request::validate(['last_name' => ['required']]);
    }
}
"#;
        let fields = validation_fields(method_source(source, 4));
        let names: Vec<&str> = fields.iter().map(|(field, _)| field.as_str()).collect();
        assert_eq!(names, ["first_name", "organization_id", "email"]);
        let store_fields = validation_fields(method_source(source, 18));
        assert_eq!(store_fields.len(), 1);
        assert_eq!(store_fields[0].0, "last_name");
        assert_eq!(
            valid_value("email", "['required', 'email']", "2"),
            "futago2@example.com"
        );
        assert_eq!(valid_value("owner", "['required', 'boolean']", "2"), "0");
        assert_eq!(
            seeded_path("/contacts/{contact}/restore", "2"),
            "/contacts/2/restore"
        );
    }

    #[test]
    fn real_id_write_probes_keep_their_split_and_leave_other_records_alone() {
        let graph = PhpGraph::from_json(GRAPH).expect("graph parses");
        let routes = route_specs(&graph);
        let mut builder = CorpusBuilder::default();
        add_route_probes(&mut builder, &routes);
        let before = split_requests(builder, &routes).expect("routes split");

        let mut builder = CorpusBuilder::default();
        add_route_probes(&mut builder, &routes);
        let route = &routes[0];
        for (split, id) in [("train", "1"), ("held-out", "2")] {
            builder.add(
                &route.pattern,
                "PUT",
                &format!("/probe/{id}"),
                RequestMetadata {
                    headers: BTreeMap::new(),
                    body: None,
                    user_id: Some(1),
                    source: format!("{REAL_ID_SOURCE}{split}:plain"),
                },
            );
        }
        let after = split_requests(builder, &routes).expect("routes split");

        for record in &before {
            let same = after
                .iter()
                .find(|candidate| candidate.id == record.id)
                .expect("record kept");
            assert_eq!(same.split, record.split, "{} moved", record.target);
        }
        let split_of = |target: &str| {
            after
                .iter()
                .find(|record| record.target == target)
                .expect("probe kept")
                .split
        };
        assert_eq!(split_of("/probe/1"), StoredSplit::Train);
        assert_eq!(split_of("/probe/2"), StoredSplit::HeldOut);
    }

    #[test]
    fn reads_the_middleware_chained_on_a_route_definition() {
        let source = "<?php\n\nRoute::get('login', [A::class, 'create'])\n    ->name('login')\n    ->middleware('guest');\n\nRoute::delete('logout', [A::class, 'destroy'])\n    ->name('logout');\nRoute::get('/', [B::class, 'index'])->middleware(['auth', 'verified']);\n";
        assert_eq!(
            middleware_in_definition(source, 3)
                .into_iter()
                .collect::<Vec<_>>(),
            ["guest"]
        );
        assert!(middleware_in_definition(source, 7).is_empty());
        assert_eq!(
            middleware_in_definition(source, 9)
                .into_iter()
                .collect::<Vec<_>>(),
            ["auth", "verified"]
        );
        assert_eq!(
            quoted_strings("'search', \"role\", 'trashed'"),
            ["search", "role", "trashed"]
        );
    }

    #[test]
    fn reads_the_middleware_of_an_enclosing_route_group() {
        let source = "<?php\nRoute::name('api.')->group(function () {\n    Route::middleware('auth:api')->group(function () {\n        Route::get('user', [U::class, 'show']);\n    });\n    Route::post('users/login', [A::class, 'login']);\n});\n";
        assert_eq!(
            middleware_in_definition(source, 4)
                .into_iter()
                .collect::<Vec<_>>(),
            ["auth", "auth:api"]
        );
        assert!(middleware_in_definition(source, 6).is_empty());
    }

    #[test]
    fn reads_form_request_rules_over_several_lines_and_merged_with_the_parent() {
        let source = "<?php\nclass NewUserRequest extends FormRequest\n{\n    public function rules()\n    {\n        return [\n            'username' => [\n                'required', 'string', 'regex:' . User::REGEX_USERNAME,\n                'max:255', 'unique:users,username'\n            ],\n            'email' => 'required|string|email|max:255',\n            'password' => ['required', Password::min(8)],\n        ];\n    }\n}\n";
        let fields = form_request_rules(source);
        assert_eq!(
            fields
                .iter()
                .map(|(field, _)| field.as_str())
                .collect::<Vec<_>>(),
            ["username", "email", "password"]
        );
        assert!(fields[0].1.contains("unique:users,username"));

        let merged = "<?php\n    public function rules()\n    {\n        return array_merge_recursive(parent::rules(), [\n            'title' => ['required'],\n            'tagList' => 'sometimes|array',\n            'tagList.*' => 'required|string|max:255',\n        ]);\n    }\n";
        let fields = form_request_rules(merged);
        assert_eq!(fields.len(), 3);
        assert_eq!(
            valid_form_request_body(&fields, "2"),
            [("title".to_owned(), "futago-2".to_owned())]
        );
        assert_eq!(
            invalid_form_request_body(&fields, "2"),
            [("title".to_owned(), String::new())]
        );
    }

    #[test]
    fn an_update_without_required_fields_gets_every_scalar_field() {
        let fields = [
            (
                "email".to_owned(),
                "'sometimes', 'string', 'email'".to_owned(),
            ),
            ("bio".to_owned(), "'sometimes|nullable|string'".to_owned()),
            (
                "image".to_owned(),
                "'sometimes|nullable|string|url'".to_owned(),
            ),
        ];
        assert_eq!(
            valid_form_request_body(&fields, "1"),
            [
                ("email".to_owned(), "futago-1@example.com".to_owned()),
                ("bio".to_owned(), "futago-1".to_owned()),
                (
                    "image".to_owned(),
                    "https://example.com/futago-1.png".to_owned()
                ),
            ]
        );
        assert_eq!(
            invalid_form_request_body(&fields, "1"),
            [
                ("email".to_owned(), "not-an-email-1".to_owned()),
                ("image".to_owned(), "not-a-url-1".to_owned()),
            ]
        );
        assert_eq!(
            nested_path("/api/articles/{slug}/comments/{id}", "slug", 2, "id", 7),
            "/api/articles/2/comments/7"
        );
    }

    #[test]
    fn a_behavior_probe_sets_its_split_only_on_a_request_nothing_else_generated() {
        let graph = PhpGraph::from_json(GRAPH).expect("graph parses");
        let routes = route_specs(&graph);
        let mut builder = CorpusBuilder::default();
        add_route_probes(&mut builder, &routes);
        let before = split_requests(builder, &routes).expect("routes split");
        let existing = before
            .iter()
            .find(|record| record.split == StoredSplit::HeldOut)
            .expect("a held-out record");

        let mut builder = CorpusBuilder::default();
        add_route_probes(&mut builder, &routes);
        let route = &routes[0];
        // Repeats the existing held-out request as a train probe.
        builder.add(
            &existing.route,
            &existing.method,
            &existing.target,
            RequestMetadata {
                headers: existing.headers.clone(),
                body: existing.body.clone(),
                user_id: existing.user_id,
                source: format!("{BEHAVIOR_SOURCE}train:anonymous"),
            },
        );
        for (split, user) in [("train", 1), ("held-out", 2)] {
            for source in [
                format!("{BEHAVIOR_SOURCE}{split}:invalid"),
                format!("{VALIDATION_CASE_SOURCE}{split}"),
            ] {
                builder.add(
                    &route.pattern,
                    "POST",
                    "/probe",
                    RequestMetadata {
                        headers: BTreeMap::new(),
                        body: Some("name=".to_owned()),
                        user_id: Some(user),
                        source,
                    },
                );
            }
        }
        let after = split_requests(builder, &routes).expect("routes split");

        for record in &before {
            let same = after
                .iter()
                .find(|candidate| candidate.id == record.id)
                .expect("record kept");
            assert_eq!(same.split, record.split, "{} moved", record.target);
        }
        let split_of = |user: u64| {
            after
                .iter()
                .find(|record| record.target == "/probe" && record.user_id == Some(user))
                .expect("probe kept")
                .split
        };
        assert_eq!(split_of(1), StoredSplit::Train);
        assert_eq!(split_of(2), StoredSplit::HeldOut);
    }

    #[test]
    fn a_row_only_difference_makes_the_request_a_mismatch() {
        let mut outcome = DiffOutcome {
            matched: true,
            differences: Vec::new(),
            body_kind: BodyKind::Html,
        };
        add_row_differences(&mut outcome, Vec::new());
        assert!(outcome.matched);

        add_row_differences(
            &mut outcome,
            vec![RowDifference {
                path: "rows/contacts/2/deleted_at".to_owned(),
                legacy: Some(serde_json::json!("<changed>")),
                next: None,
            }],
        );
        assert!(!outcome.matched);
        assert_eq!(outcome.differences[0].path, "rows/contacts/2/deleted_at");
    }

    #[test]
    fn json_api_pass_wraps_form_bodies_and_binds_seeded_keys() {
        let mut builder = CorpusBuilder::default();
        builder.add(
            "POST /api/users/login",
            "POST",
            "/api/users/login",
            RequestMetadata {
                headers: request_headers(true),
                body: Some("email=not-an-email&password=a+b%21".to_owned()),
                user_id: None,
                source: "form-request-rules:x".to_owned(),
            },
        );
        for target in [
            "/api/articles/2",
            "/api/articles/99999999?futago_corpus_variant=1",
        ] {
            builder.add(
                "GET|HEAD /api/articles/{slug}",
                "GET",
                target,
                RequestMetadata {
                    headers: request_headers(false),
                    body: None,
                    user_id: Some(2),
                    source: "behavior-probe:held-out".to_owned(),
                },
            );
        }
        let wrap_keys = BTreeMap::from([("POST /api/users/login".to_owned(), "user".to_owned())]);
        let route_values = BTreeMap::from([(
            "slug".to_owned(),
            BTreeMap::from([("2".to_owned(), "quo vadis".to_owned())]),
        )]);
        let adapted = as_json_api(builder, &wrap_keys, &route_values);
        let requests: Vec<_> = adapted.requests.values().collect();
        assert!(
            requests
                .iter()
                .all(|request| request.headers["accept"] == "application/json")
        );
        let login = requests
            .iter()
            .find(|request| request.method == "POST")
            .expect("login");
        assert_eq!(login.headers["content-type"], "application/json");
        assert_eq!(
            serde_json::from_str::<Value>(login.body.as_deref().expect("body")).expect("json"),
            serde_json::json!({"user": {"email": "not-an-email", "password": "a b!"}})
        );
        let targets: BTreeSet<_> = requests
            .iter()
            .map(|request| request.target.as_str())
            .collect();
        assert!(targets.contains("/api/articles/quo%20vadis"));
        assert!(targets.contains("/api/articles/99999999?futago_corpus_variant=1"));
    }

    #[test]
    fn reads_the_validation_data_root_key() {
        let source = "class A { public function validationData() { return Arr::wrap($this->input('article')); } }";
        assert_eq!(validation_data_key(source).as_deref(), Some("article"));
        assert_eq!(
            validation_data_key("class A { public function rules() {} }"),
            None
        );
        assert_eq!(
            validation_data_key("function validationData() { return $this->input($key); }"),
            None
        );
    }

    #[test]
    fn token_script_and_parsing_keep_only_requested_numeric_users() {
        let users = BTreeSet::from([1, 2]);
        assert_eq!(
            token_script("Token::for(User::find({user_id}))", &BTreeSet::from([7])),
            "echo 'futago-token 7 ', (Token::for(User::find(7))), PHP_EOL;"
        );
        let tokens = parse_tokens(
            "Psy noise\nfutago-token 1 abc.def\nfutago-token 3 zzz\nfutago-token 2 x y\n",
            &users,
        );
        assert_eq!(tokens, BTreeMap::from([(1, "abc.def".to_owned())]));
    }
}
