use std::{
    collections::HashMap,
    env, fs,
    io::{IsTerminal, Write},
    path::{Path, PathBuf},
};

use crate::corpus::{CorpusOptions, ReplayOptions, ReplaySplit};
use anyhow::{Context, bail, ensure};
use futago_diff::BodyKind;
use futago_proxy::{
    ComparisonStore, LatencyPercentiles, ProxyConfig, RouteMode, RouteStats, StoredComparison,
};
use toml_edit::{DocumentMut, Item, value};

use crate::environment::EnvAction;

const DEFAULT_CONFIG_FILE: &str = "futago.toml";
const COMPARISON_DATABASE: &str = ".futago/comparisons.sqlite";

pub(crate) enum Command {
    Help(Option<String>),
    Plan,
    Report,
    Diff {
        route: String,
        last: usize,
    },
    SetMode {
        pattern: String,
        mode: RouteMode,
        force: bool,
    },
    RoutesSync,
    Env(EnvAction),
    Corpus(CorpusOptions),
    Replay(ReplayOptions),
    Score,
    Assess(PathBuf),
    Port {
        route: String,
        dry_run: bool,
    },
    Scaffold(String),
}

pub(crate) fn parse_command(args: impl IntoIterator<Item = String>) -> anyhow::Result<Command> {
    let mut args = args.into_iter();
    let Some(command) = args.next() else {
        return Ok(Command::Help(None));
    };

    match command.as_str() {
        "--help" | "-h" => {
            ensure!(args.next().is_none(), "unexpected argument after help");
            Ok(Command::Help(None))
        }
        "plan" => match args.next() {
            None => Ok(Command::Plan),
            Some(argument) if argument == "--help" || argument == "-h" => {
                ensure!(args.next().is_none(), "unexpected argument after help");
                Ok(Command::Help(Some("plan".to_owned())))
            }
            Some(argument) => {
                bail!("unexpected argument `{argument}`\n\nUsage: futago plan [--help]")
            }
        },
        "report" => match args.next() {
            None => Ok(Command::Report),
            Some(argument) if argument == "--help" || argument == "-h" => {
                ensure!(args.next().is_none(), "unexpected argument after help");
                Ok(Command::Help(Some("report".to_owned())))
            }
            Some(argument) => {
                bail!("unexpected argument `{argument}`\n\nUsage: futago report [--help]")
            }
        },
        "diff" => parse_diff_args(&mut args),
        "set-mode" => parse_set_mode_args(&mut args),
        "routes" => parse_routes_args(&mut args),
        "env" => parse_env_args(&mut args),
        "corpus" => parse_corpus_args(&mut args),
        "replay" => parse_replay_args(&mut args),
        "assess" => parse_assess_args(&mut args),
        "port" => parse_port_args(&mut args),
        "scaffold" => parse_scaffold_args(&mut args),
        "score" => match args.next() {
            None => Ok(Command::Score),
            Some(argument) if argument == "--help" || argument == "-h" => {
                ensure!(args.next().is_none(), "unexpected argument after help");
                Ok(Command::Help(Some("score".to_owned())))
            }
            Some(argument) => {
                bail!("unexpected argument `{argument}`\n\nUsage: futago score [--help]")
            }
        },
        command => bail!("unknown command `{command}`\n\nRun `futago --help` for usage."),
    }
}

fn parse_assess_args(args: &mut impl Iterator<Item = String>) -> anyhow::Result<Command> {
    const USAGE: &str = "Usage: futago assess <php-path> [--help]";
    let Some(path) = args.next() else {
        bail!("missing PHP application path\n\n{USAGE}");
    };
    if path == "--help" || path == "-h" {
        ensure!(args.next().is_none(), "unexpected argument after help");
        return Ok(Command::Help(Some("assess".to_owned())));
    }
    ensure!(
        args.next().is_none(),
        "unexpected extra argument\n\n{USAGE}"
    );
    Ok(Command::Assess(PathBuf::from(path)))
}

fn parse_port_args(args: &mut impl Iterator<Item = String>) -> anyhow::Result<Command> {
    const USAGE: &str = "Usage: futago port <route> [--dry-run] [--help]";
    let Some(route) = args.next() else {
        bail!("missing route\n\n{USAGE}");
    };
    if route == "--help" || route == "-h" {
        ensure!(args.next().is_none(), "unexpected argument after help");
        return Ok(Command::Help(Some("port".to_owned())));
    }
    let dry_run = match args.next() {
        None => false,
        Some(flag) if flag == "--dry-run" => true,
        Some(other) => bail!("unexpected argument `{other}`\n\n{USAGE}"),
    };
    ensure!(
        args.next().is_none(),
        "unexpected extra argument\n\n{USAGE}"
    );
    Ok(Command::Port { route, dry_run })
}

fn parse_scaffold_args(args: &mut impl Iterator<Item = String>) -> anyhow::Result<Command> {
    const USAGE: &str = "Usage: futago scaffold <name> [--help]";
    let Some(name) = args.next() else {
        bail!("missing app name\n\n{USAGE}");
    };
    if name == "--help" || name == "-h" {
        ensure!(args.next().is_none(), "unexpected argument after help");
        return Ok(Command::Help(Some("scaffold".to_owned())));
    }
    ensure!(
        args.next().is_none(),
        "unexpected extra argument\n\n{USAGE}"
    );
    Ok(Command::Scaffold(name))
}

fn parse_corpus_args(args: &mut impl Iterator<Item = String>) -> anyhow::Result<Command> {
    let mut har_files = Vec::new();
    let mut output_directory = None;
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--help" | "-h" => {
                ensure!(args.next().is_none(), "unexpected argument after help");
                return Ok(Command::Help(Some("corpus".to_owned())));
            }
            "--har" => har_files.push(PathBuf::from(
                args.next().context("missing path after `--har`")?,
            )),
            "--output-dir" => {
                output_directory = Some(PathBuf::from(
                    args.next().context("missing path after `--output-dir`")?,
                ));
            }
            other => bail!(
                "unexpected argument `{other}`\n\nUsage: futago corpus [--har FILE]... [--output-dir DIR]"
            ),
        }
    }
    Ok(Command::Corpus(CorpusOptions {
        har_files,
        output_directory,
    }))
}

fn parse_replay_args(args: &mut impl Iterator<Item = String>) -> anyhow::Result<Command> {
    let mut corpus_directory = None;
    let mut split = ReplaySplit::HeldOut;
    let mut legacy_url = None;
    let mut next_url = None;
    let mut allow_writes = false;
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--help" | "-h" => {
                ensure!(args.next().is_none(), "unexpected argument after help");
                return Ok(Command::Help(Some("replay".to_owned())));
            }
            "--corpus-dir" => {
                corpus_directory = Some(PathBuf::from(
                    args.next().context("missing path after `--corpus-dir`")?,
                ));
            }
            "--split" => {
                split = match args.next().as_deref() {
                    Some("train") => ReplaySplit::Train,
                    Some("held-out") => ReplaySplit::HeldOut,
                    Some("all") => ReplaySplit::All,
                    Some(value) => {
                        bail!("invalid split `{value}`; expected `train`, `held-out`, or `all`")
                    }
                    None => bail!("missing split after `--split`"),
                };
            }
            "--legacy-url" => {
                legacy_url = Some(args.next().context("missing URL after `--legacy-url`")?);
            }
            "--next-url" => {
                next_url = Some(args.next().context("missing URL after `--next-url`")?);
            }
            "--allow-writes" => allow_writes = true,
            other => bail!(
                "unexpected argument `{other}`\n\nUsage: futago replay [--split train|held-out|all] [--corpus-dir DIR] [--legacy-url URL] [--next-url URL] [--allow-writes]"
            ),
        }
    }
    Ok(Command::Replay(ReplayOptions {
        corpus_directory,
        split,
        legacy_url,
        next_url,
        allow_writes,
    }))
}

fn parse_env_args(args: &mut impl Iterator<Item = String>) -> anyhow::Result<Command> {
    const USAGE: &str = "Usage: futago env <up|reset|down|check|testing> [--help]";
    let Some(action) = args.next() else {
        bail!("missing action\n\n{USAGE}");
    };
    if action == "--help" || action == "-h" {
        ensure!(args.next().is_none(), "unexpected argument after help");
        return Ok(Command::Help(Some("env".to_owned())));
    }
    let action = match action.as_str() {
        "up" => EnvAction::Up,
        "reset" => EnvAction::Reset,
        "down" => EnvAction::Down,
        "check" => EnvAction::Check,
        "testing" => EnvAction::Testing,
        other => bail!("unknown env action `{other}`\n\n{USAGE}"),
    };
    ensure!(
        args.next().is_none(),
        "unexpected extra argument\n\n{USAGE}"
    );
    Ok(Command::Env(action))
}

fn parse_routes_args(args: &mut impl Iterator<Item = String>) -> anyhow::Result<Command> {
    let Some(action) = args.next() else {
        bail!("missing action\n\nUsage: futago routes sync [--help]");
    };
    if action == "--help" || action == "-h" {
        ensure!(args.next().is_none(), "unexpected argument after help");
        return Ok(Command::Help(Some("routes".to_owned())));
    }
    ensure!(
        action == "sync",
        "unknown routes action `{action}`\n\nUsage: futago routes sync [--help]"
    );
    ensure!(
        args.next().is_none(),
        "unexpected extra argument\n\nUsage: futago routes sync [--help]"
    );
    Ok(Command::RoutesSync)
}

fn parse_diff_args(args: &mut impl Iterator<Item = String>) -> anyhow::Result<Command> {
    let Some(route) = args.next() else {
        bail!("missing route\n\nUsage: futago diff <route> [--last N]");
    };
    if route == "--help" || route == "-h" {
        ensure!(args.next().is_none(), "unexpected argument after help");
        return Ok(Command::Help(Some("diff".to_owned())));
    }

    let last = match args.next() {
        None => 5,
        Some(flag) if flag == "--last" => {
            let value = args
                .next()
                .context("missing count after `--last`; expected a positive integer")?;
            let count = value
                .parse::<usize>()
                .context("`--last` must be a positive integer")?;
            ensure!(count > 0, "`--last` must be greater than zero");
            count
        }
        Some(argument) => {
            bail!("unexpected argument `{argument}`\n\nUsage: futago diff <route> [--last N]")
        }
    };
    ensure!(
        args.next().is_none(),
        "unexpected extra argument\n\nUsage: futago diff <route> [--last N]"
    );
    Ok(Command::Diff { route, last })
}

fn parse_set_mode_args(args: &mut impl Iterator<Item = String>) -> anyhow::Result<Command> {
    let Some(pattern) = args.next() else {
        bail!("missing route pattern\n\nUsage: futago set-mode <pattern> <mode> [--force]");
    };
    if pattern == "--help" || pattern == "-h" {
        ensure!(args.next().is_none(), "unexpected argument after help");
        return Ok(Command::Help(Some("set-mode".to_owned())));
    }
    let mode_text = args
        .next()
        .context("missing mode\n\nUsage: futago set-mode <pattern> <mode> [--force]")?;
    let mode = parse_mode(&mode_text)?;
    let force = match args.next().as_deref() {
        None => false,
        Some("--force") => true,
        Some(argument) => {
            bail!(
                "unexpected argument `{argument}`\n\nUsage: futago set-mode <pattern> <mode> [--force]"
            )
        }
    };
    ensure!(
        args.next().is_none(),
        "unexpected extra argument\n\nUsage: futago set-mode <pattern> <mode> [--force]"
    );
    Ok(Command::SetMode {
        pattern,
        mode,
        force,
    })
}

fn parse_mode(mode: &str) -> anyhow::Result<RouteMode> {
    match mode {
        "legacy" => Ok(RouteMode::Legacy),
        "shadow" => Ok(RouteMode::Shadow),
        "rust" => Ok(RouteMode::Rust),
        _ => bail!("invalid mode `{mode}`; expected `legacy`, `shadow`, or `rust`"),
    }
}

pub(crate) fn print_help(command: Option<&str>) {
    match command {
        Some("plan") => println!(
            "Usage: futago plan [--help]\n\nLoads phpgraph-out/graph.json of the [app] legacy directory (apps/legacy by default), refreshing it with phpgraph when missing or older than PHP source files."
        ),
        Some("report") => println!(
            "Usage: futago report [--help]\n\nShows comparison counts, parity, readiness, dropped mirrors, and nearest-rank p50/p95 latencies by route."
        ),
        Some("diff") => println!(
            "Usage: futago diff <route> [--last N]\n\nShows the newest differences for a configured route (default: 5)."
        ),
        Some("set-mode") => println!(
            "Usage: futago set-mode <pattern> <mode> [--force]\n\nUpdates a configured route mode while preserving TOML comments. Switching to `rust` requires coverage readiness unless --force is given; setting a route to its current mode clears an automatic rollback."
        ),
        Some("routes") => println!(
            "Usage: futago routes sync [--help]\n\nRebuilds the [[routes]] table from `php artisan route:list --json`, keeping the mode of equivalent existing patterns."
        ),
        Some("env") => println!(
            "Usage: futago env <up|reset|down|check|testing> [--help]\n\nManages two disposable Postgres copies of the seeded database. `up` creates the template if needed, recreates both copies, starts PHP and Laravel Rust on them, and writes a proxy config under .futago/env. `reset` recreates the copies. `down` stops both applications. `check` verifies the copies are identical and that writes stay isolated. `testing` writes the Rust app's `.env.testing` (the `[app] test_database`) and `tests/php/schema.sql` (the seeded database's schema, for `futago_laravel::legacy_schema`), so `cargo test` runs in the app without `futago port`."
        ),
        Some("corpus") => println!(
            "Usage: futago corpus [--har FILE]... [--output-dir DIR]\n\nCollects phpgraph routes, literal requests from PHP feature tests and scripts/traffic.sh, FormRequest validation cases, and matching HAR entries. Writes separate train.jsonl and held-out.jsonl files plus a manifest; request credentials are omitted."
        ),
        Some("replay") => println!(
            "Usage: futago replay [--split train|held-out|all] [--corpus-dir DIR] [--legacy-url URL] [--next-url URL] [--allow-writes]\n\nReplays the held-out split by default against both upstreams and stores response comparisons in .futago/comparisons.sqlite. Potentially mutating HAR and feature-test requests are skipped unless --allow-writes is set; only use it with isolated databases."
        ),
        Some("score") => println!(
            "Usage: futago score [--help]\n\nReports response parity and probe-based behavior coverage for the held-out corpus. Run `futago replay --split held-out` first; results are correlated by corpus record ID."
        ),
        Some("assess") => println!(
            "Usage: futago assess <php-path> [--help]\n\nBuilds or refreshes phpgraph output and estimates route portability from the PHP application, composer.json, and the local Laravel Rust capability baseline."
        ),
        Some("port") => println!(
            "Usage: futago port <route> [--dry-run] [--help]\n\nRuns Claude Code with phpgraph and bento context, declares the route's Kekkai scope, and retries up to three times. Results and cost are saved under .futago/ports/ for human review. Before the agent, it writes the app's test setup (`env testing`) and stores the PHP app's answers to the route's train probes under `<next>/tests/php/<route>/` (write probes need `futago env up`: each runs on a fresh PHP copy and records the rows PHP changed). `--dry-run` stops there and prints the prompt: no agent, no spend, no clean-tree check."
        ),
        Some("scaffold") => println!(
            "Usage: futago scaffold <name> [--help]\n\nCreates a new Laravel Rust app under apps/<name>, wired to futago-laravel for redirects, Inertia compatibility, and Sanctum's csrf-cookie route."
        ),
        None => println!(
            "Usage: futago <COMMAND>\n\nCommands:\n  plan      Calculate an explainable migration order from phpgraph output\n  assess    Estimate route portability before generation\n  port      Generate a route with bounded agent retries\n  scaffold  Create a Laravel Rust app with shared Laravel compatibility\n  report    Show comparison results by route\n  diff      Show recent differences for a route\n  set-mode  Change a route's mode safely\n  routes    Synchronize the route table from Laravel\n  env       Manage disposable databases and applications\n  corpus    Collect requests and create a held-out split\n  replay    Compare corpus requests against both apps\n  score     Score held-out parity and behavior coverage\n  --help    Show this help"
        ),
        _ => println!(
            "Usage: futago <COMMAND>\n\nCommands:\n  plan      Calculate an explainable migration order from phpgraph output\n  assess    Estimate route portability before generation\n  port      Generate a route with bounded agent retries\n  scaffold  Create a Laravel Rust app with shared Laravel compatibility\n  report    Show shadow results by route\n  diff      Show recent differences for a route\n  set-mode  Change a route's mode safely\n  routes    Synchronize the route table from Laravel\n  env       Manage disposable databases and applications\n  corpus    Collect requests and create a held-out split\n  replay    Compare corpus requests against both apps\n  score     Score held-out parity and behavior coverage\n  --help    Show this help"
        ),
    }
}

pub(crate) async fn run_report() -> anyhow::Result<()> {
    let root = env::current_dir().context("could not determine the current directory")?;
    let config = load_config(&config_path())?;
    let store = open_store(&root).await?;
    let stats = store.all_route_stats(config.shadow).await?;
    let stats_by_route: HashMap<String, RouteStats> = stats
        .into_iter()
        .map(|stats| (stats.route.clone(), stats))
        .collect();

    let mut routes: Vec<String> = config
        .routes
        .iter()
        .map(|route| route.pattern.clone())
        .collect();
    routes.extend(stats_by_route.keys().cloned());
    routes.sort();
    routes.dedup();

    let mut rows = Vec::with_capacity(routes.len());
    for route in routes {
        let route_stats = stats_by_route
            .get(&route)
            .cloned()
            .unwrap_or_else(|| empty_stats(&route));
        let mode = config
            .routes
            .iter()
            .find(|configured| configured.pattern == route)
            .map_or(RouteMode::Legacy, |configured| configured.mode);
        rows.push(ReportRow {
            route: route.clone(),
            mode,
            stats: route_stats,
            latency: store.latency_percentiles(&route).await?,
        });
    }

    print!("{}", format_report(&rows));
    Ok(())
}

pub(crate) async fn run_diff(route: &str, last: usize) -> anyhow::Result<()> {
    let root = env::current_dir().context("could not determine the current directory")?;
    let store = open_store(&root).await?;
    let comparisons = store.recent_comparisons(route, last).await?;
    print!("{}", format_diff(route, &comparisons, color_enabled()));
    Ok(())
}

pub(crate) async fn run_set_mode(
    pattern: &str,
    mode: RouteMode,
    force: bool,
) -> anyhow::Result<()> {
    let path = config_path();
    let input = fs::read_to_string(&path)
        .with_context(|| format!("could not read config at {}", path.display()))?;
    let config = ProxyConfig::from_toml(&input)
        .with_context(|| format!("invalid config at {}", path.display()))?;
    let route = config
        .routes
        .iter()
        .find(|route| route.pattern == pattern)
        .with_context(|| format!("route `{pattern}` is not declared in {}", path.display()))?;
    let current_mode = route.mode;
    let root = env::current_dir().context("could not determine the current directory")?;
    let store = open_store(&root).await?;
    if current_mode == mode {
        if mode == RouteMode::Rust
            && let Some(reason) = store.auto_rollback_reason(pattern).await?
        {
            store.clear_auto_rollback(pattern).await?;
            println!("Cleared automatic rollback for `{pattern}`: {reason}");
            return Ok(());
        }
        println!("Route `{pattern}` is already in {} mode.", mode_name(mode));
        return Ok(());
    }

    if mode == RouteMode::Rust && !force {
        let ready = store
            .route_stats(pattern, config.shadow)
            .await?
            .is_some_and(|stats| stats.ready);
        require_ready_for_rust(mode, force, ready)?;
    }

    let updated = update_mode_in_toml(&input, pattern, mode)?;
    write_config_atomically(&path, updated.as_bytes())?;
    store.clear_auto_rollback(pattern).await?;
    println!(
        "Changed route `{pattern}` from {} to {}.",
        mode_name(current_mode),
        mode_name(mode)
    );
    Ok(())
}

pub(crate) fn config_path() -> PathBuf {
    env::var_os("FUTAGO_CONFIG").map_or_else(|| PathBuf::from(DEFAULT_CONFIG_FILE), PathBuf::from)
}

fn load_config(path: &Path) -> anyhow::Result<ProxyConfig> {
    ProxyConfig::from_path(path).with_context(|| format!("could not load {}", path.display()))
}

async fn open_store(root: &Path) -> anyhow::Result<ComparisonStore> {
    fs::create_dir_all(root.join(".futago")).context("could not create .futago data directory")?;
    ComparisonStore::open(&format!("sqlite://{COMPARISON_DATABASE}"))
        .await
        .context("could not open proxy comparison database")
}

fn empty_stats(route: &str) -> RouteStats {
    RouteStats {
        route: route.to_owned(),
        total: 0,
        matched: 0,
        mismatched: 0,
        consecutive_matches: 0,
        dropped: 0,
        ready: false,
        readiness_reason: "no comparisons".to_owned(),
        rollback_reason: None,
    }
}

fn require_ready_for_rust(mode: RouteMode, force: bool, ready: bool) -> anyhow::Result<()> {
    ensure!(
        mode != RouteMode::Rust || force || ready,
        "route is not ready; satisfy the matching-streak and coverage requirements or use --force"
    );
    Ok(())
}

fn update_mode_in_toml(input: &str, pattern: &str, mode: RouteMode) -> anyhow::Result<String> {
    let mut document = input
        .parse::<DocumentMut>()
        .context("could not parse Futago TOML for editing")?;
    let routes = document
        .get_mut("routes")
        .and_then(Item::as_array_of_tables_mut)
        .context("configuration has no [[routes]] entries")?;
    let route = routes
        .iter_mut()
        .find(|route| route.get("pattern").and_then(Item::as_str) == Some(pattern))
        .with_context(|| format!("route `{pattern}` is not declared"))?;
    let mode_decoration = route
        .get("mode")
        .and_then(Item::as_value)
        .map(|current| current.decor().clone());
    let mut updated_mode = value(mode_name(mode));
    if let (Some(decoration), Some(updated_value)) = (mode_decoration, updated_mode.as_value_mut())
    {
        *updated_value.decor_mut() = decoration;
    }
    route["mode"] = updated_mode;

    let updated = document.to_string();
    ProxyConfig::from_toml(&updated).context("updated configuration failed validation")?;
    Ok(updated)
}

pub(crate) fn write_config_atomically(path: &Path, contents: &[u8]) -> anyhow::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .context("config path has no file name")?
        .to_string_lossy();
    let temporary_path = parent.join(format!(".{file_name}.{}.tmp", std::process::id()));
    let result = (|| -> anyhow::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary_path)
            .with_context(|| format!("could not create {}", temporary_path.display()))?;
        if let Ok(metadata) = fs::metadata(path) {
            file.set_permissions(metadata.permissions())
                .with_context(|| {
                    format!("could not preserve permissions for {}", path.display())
                })?;
        }
        file.write_all(contents)
            .with_context(|| format!("could not write {}", temporary_path.display()))?;
        file.sync_all()
            .with_context(|| format!("could not sync {}", temporary_path.display()))?;
        fs::rename(&temporary_path, path)
            .with_context(|| format!("could not replace {}", path.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary_path);
    }
    result
}

pub(crate) fn mode_name(mode: RouteMode) -> &'static str {
    match mode {
        RouteMode::Legacy => "legacy",
        RouteMode::Shadow => "shadow",
        RouteMode::Rust => "rust",
    }
}

struct ReportRow {
    route: String,
    mode: RouteMode,
    stats: RouteStats,
    latency: Option<LatencyPercentiles>,
}

fn format_report(rows: &[ReportRow]) -> String {
    let mut output = format!(
        "{:<36} {:<7} {:>8} {:>8} {:>8} {:>18} {:>18} {:>5} {:>7}\n",
        "ROUTE",
        "MODE",
        "REQUESTS",
        "PARITY",
        "STREAK",
        "LEGACY p50/p95",
        "RUST p50/p95",
        "READY",
        "DROPPED"
    );
    for row in rows {
        let parity = if row.stats.total == 0 {
            "-".to_owned()
        } else {
            format!(
                "{:.1}%",
                row.stats.matched as f64 * 100.0 / row.stats.total as f64
            )
        };
        let (legacy_latency, next_latency) = row.latency.map_or_else(
            || ("-".to_owned(), "-".to_owned()),
            |latency| {
                (
                    format!(
                        "{:.1}/{:.1} ms",
                        latency.legacy_p50_ms, latency.legacy_p95_ms
                    ),
                    format!("{:.1}/{:.1} ms", latency.next_p50_ms, latency.next_p95_ms),
                )
            },
        );
        let mode = if row.mode == RouteMode::Rust && row.stats.rollback_reason.is_some() {
            "legacy*"
        } else {
            mode_name(row.mode)
        };
        output.push_str(&format!(
            "{:<36} {:<7} {:>8} {:>8} {:>8} {:>18} {:>18} {:>5} {:>7}\n",
            row.route,
            mode,
            row.stats.total,
            parity,
            row.stats.consecutive_matches,
            legacy_latency,
            next_latency,
            if row.stats.ready { "yes" } else { "no" },
            row.stats.dropped
        ));
        if !row.stats.ready {
            output.push_str(&format!("  readiness: {}\n", row.stats.readiness_reason));
        }
        if let Some(reason) = &row.stats.rollback_reason {
            output.push_str(&format!("  auto rollback: {reason}\n"));
        }
    }
    output
}

fn color_enabled() -> bool {
    std::io::stdout().is_terminal() && env::var_os("NO_COLOR").is_none()
}

fn format_diff(route: &str, comparisons: &[StoredComparison], color: bool) -> String {
    if comparisons.is_empty() {
        return format!("No comparisons recorded for `{route}`.\n");
    }

    let mut output = String::new();
    for comparison in comparisons {
        let status = if comparison.outcome.matched {
            colorize("matched", "\x1b[32m", color)
        } else {
            colorize("mismatch", "\x1b[31m", color)
        };
        output.push_str(&format!(
            "#{} {} ({}) legacy={:.2}ms rust={:.2}ms\n",
            comparison.id,
            status,
            body_kind_label(comparison.outcome.body_kind),
            comparison.legacy_latency_ms,
            comparison.next_latency_ms
        ));
        if comparison.outcome.differences.is_empty() {
            output.push_str("  no differences\n");
        }
        for difference in &comparison.outcome.differences {
            output.push_str(&format!(
                "  {}: legacy={} | rust={}\n",
                colorize(&difference.path, "\x1b[33m", color),
                colorize(&format_value(&difference.legacy), "\x1b[31m", color),
                colorize(&format_value(&difference.next), "\x1b[32m", color)
            ));
        }
    }
    output
}

fn colorize(value: &str, color_code: &str, color: bool) -> String {
    if color {
        format!("{color_code}{value}\x1b[0m")
    } else {
        value.to_owned()
    }
}

fn body_kind_label(body_kind: BodyKind) -> &'static str {
    match body_kind {
        BodyKind::Html => "HTML (degraded)",
        BodyKind::Inertia => "Inertia",
        BodyKind::Json => "JSON",
        BodyKind::Text => "Text",
        BodyKind::Empty => "Empty",
    }
}

fn format_value(value: &Option<serde_json::Value>) -> String {
    value.as_ref().map_or_else(
        || "<absent>".to_owned(),
        |value| serde_json::to_string(value).unwrap_or_else(|_| "<invalid JSON>".to_owned()),
    )
}

#[cfg(test)]
mod tests {
    use crate::corpus::ReplaySplit;
    use futago_diff::{BodyKind, DiffOutcome, Difference};
    use serde_json::json;

    use super::{
        Command, ReportRow, format_diff, format_report, parse_command, parse_mode,
        require_ready_for_rust, update_mode_in_toml, write_config_atomically,
    };
    use futago_proxy::{RouteMode, RouteStats, StoredComparison};
    use std::{
        fs,
        path::{Path, PathBuf},
        time::{SystemTime, UNIX_EPOCH},
    };

    fn args(arguments: &[&str]) -> Vec<String> {
        arguments
            .iter()
            .map(|argument| (*argument).to_owned())
            .collect()
    }

    #[test]
    fn parses_diff_limit_and_forced_mode_switch() {
        assert!(matches!(
            parse_command(args(&["port", "GET /contacts"]))
                .expect("parse port"),
            Command::Port { route, dry_run: false } if route == "GET /contacts"
        ));
        assert!(matches!(
            parse_command(args(&["port", "GET /contacts", "--dry-run"]))
                .expect("parse port dry run"),
            Command::Port { route, dry_run: true } if route == "GET /contacts"
        ));
        assert!(matches!(
            parse_command(args(&["port", "--help"]))
                .expect("parse port help"),
            Command::Help(Some(command)) if command == "port"
        ));
        assert!(parse_command(args(&["port"])).is_err());
        assert!(parse_command(args(&["port", "GET /contacts", "extra"])).is_err());
        assert!(matches!(
            parse_command(args(&["assess", "apps/legacy"]))
                .expect("parse assess"),
            Command::Assess(path) if path.as_path() == Path::new("apps/legacy")
        ));
        assert!(matches!(
            parse_command(args(&["assess", "--help"]))
                .expect("parse assess help"),
            Command::Help(Some(command)) if command == "assess"
        ));
        assert!(parse_command(args(&["assess"])).is_err());
        assert!(parse_command(args(&["assess", "apps/legacy", "extra"])).is_err());
        assert!(matches!(
            parse_command(args(&["diff", "GET /contacts", "--last", "3"]))
                .expect("parse diff"),
            Command::Diff { route, last: 3 } if route == "GET /contacts"
        ));
        assert!(matches!(
            parse_command(args(&["set-mode", "GET /", "rust", "--force"]))
                .expect("parse set-mode"),
            Command::SetMode { pattern, mode: RouteMode::Rust, force: true } if pattern == "GET /"
        ));
        assert!(parse_command(args(&["diff", "GET /", "--last", "0"])).is_err());
        assert!(parse_command(args(&["set-mode", "GET /", "unknown"])).is_err());
        assert!(matches!(
            parse_command(args(&["routes", "sync"])).expect("parse routes sync"),
            Command::RoutesSync
        ));
        assert!(parse_command(args(&["routes"])).is_err());
        assert!(matches!(
            parse_command(args(&["env", "up"])).expect("parse env up"),
            Command::Env(crate::environment::EnvAction::Up)
        ));
        assert!(matches!(
            parse_command(args(&["env", "check"])).expect("parse env check"),
            Command::Env(crate::environment::EnvAction::Check)
        ));
        assert!(parse_command(args(&["env"])).is_err());
        assert!(parse_command(args(&["env", "unknown"])).is_err());
    }

    #[test]
    fn parses_corpus_and_replay_options() {
        let corpus = parse_command(args(&[
            "corpus",
            "--har",
            "capture.har",
            "--output-dir",
            "tmp/corpus",
        ]))
        .expect("parse corpus");
        match corpus {
            Command::Corpus(options) => {
                assert_eq!(options.har_files, [PathBuf::from("capture.har")]);
                assert_eq!(options.output_directory, Some(PathBuf::from("tmp/corpus")));
            }
            _ => panic!("expected corpus command"),
        }

        let replay = parse_command(args(&[
            "replay",
            "--split",
            "all",
            "--legacy-url",
            "http://127.0.0.1:8000",
            "--next-url",
            "http://127.0.0.1:8092",
            "--allow-writes",
        ]))
        .expect("parse replay");
        assert!(matches!(
            replay,
            Command::Replay(options)
                if options.split == ReplaySplit::All
                    && options.legacy_url.as_deref() == Some("http://127.0.0.1:8000")
                    && options.next_url.as_deref() == Some("http://127.0.0.1:8092")
                    && options.allow_writes
        ));
        assert!(parse_command(args(&["replay", "--split", "validation"])).is_err());
        assert!(matches!(
            parse_command(args(&["score"])).expect("parse score"),
            Command::Score
        ));
        assert!(matches!(
            parse_command(args(&["score", "--help"])).expect("parse score help"),
            Command::Help(Some(command)) if command == "score"
        ));
        assert!(parse_command(args(&["score", "--unknown"])).is_err());
    }

    #[test]
    fn refuses_rust_mode_until_ready_unless_forced() {
        assert!(require_ready_for_rust(RouteMode::Rust, false, false).is_err());
        assert!(require_ready_for_rust(RouteMode::Rust, false, true).is_ok());
        assert!(require_ready_for_rust(RouteMode::Rust, true, false).is_ok());
        assert!(require_ready_for_rust(RouteMode::Shadow, false, false).is_ok());
    }

    #[test]
    fn edits_route_mode_without_removing_comments() {
        let input = "# proxy endpoints\n[upstreams]\nlegacy = \"http://127.0.0.1:8000\"\nnext = \"http://127.0.0.1:8080\"\n\n# dashboard route\n[[routes]]\npattern = \"GET /\"\nmode = \"shadow\" # keep this note\n";

        let updated =
            update_mode_in_toml(input, "GET /", RouteMode::Rust).expect("valid mode edit");

        assert!(updated.contains("# proxy endpoints"));
        assert!(updated.contains("# dashboard route"));
        assert!(updated.contains("# keep this note"));
        assert!(updated.contains("mode = \"rust\""));
        assert!(update_mode_in_toml(input, "GET /missing", RouteMode::Rust).is_err());
    }

    #[test]
    fn formats_route_statistics_and_latency_percentiles() {
        let report = format_report(&[ReportRow {
            route: "GET /".to_owned(),
            mode: RouteMode::Shadow,
            stats: RouteStats {
                route: "GET /".to_owned(),
                total: 4,
                matched: 3,
                mismatched: 1,
                consecutive_matches: 2,
                dropped: 5,
                ready: false,
                readiness_reason: "missing Inertia".to_owned(),
                rollback_reason: None,
            },
            latency: Some(futago_proxy::LatencyPercentiles {
                legacy_p50_ms: 2.0,
                legacy_p95_ms: 4.0,
                next_p50_ms: 3.0,
                next_p95_ms: 6.0,
            }),
        }]);

        assert!(report.contains("shadow"));
        assert!(report.contains("75.0%"));
        assert!(report.contains("2.0/4.0 ms"));
        assert!(report.contains("3.0/6.0 ms"));
        assert!(report.contains("5"));
        assert!(report.contains("readiness: missing Inertia"));
    }

    #[test]
    fn report_shows_effective_legacy_mode_and_automatic_rollback_reason() {
        let report = format_report(&[ReportRow {
            route: "GET /".to_owned(),
            mode: RouteMode::Rust,
            stats: RouteStats {
                route: "GET /".to_owned(),
                total: 10,
                matched: 8,
                mismatched: 2,
                consecutive_matches: 0,
                dropped: 0,
                ready: false,
                readiness_reason: "matches 0/200".to_owned(),
                rollback_reason: Some(
                    "Rust error rate 3/5 (60%) reached the 50% threshold".to_owned(),
                ),
            },
            latency: None,
        }]);

        assert!(report.contains("legacy*"));
        assert!(report.contains("auto rollback: Rust error rate 3/5 (60%)"));
    }

    #[test]
    fn formats_recent_differences_with_paths_and_values() {
        let comparison = StoredComparison {
            id: 7,
            route: "GET /".to_owned(),
            recorded_at_ms: 0,
            outcome: DiffOutcome {
                matched: false,
                differences: vec![Difference {
                    path: "/props/name".to_owned(),
                    legacy: Some(json!("PHP")),
                    next: Some(json!("Rust")),
                }],
                body_kind: BodyKind::Inertia,
            },
            legacy_latency_ms: 1.0,
            next_latency_ms: 2.0,
        };
        let output = format_diff("GET /", std::slice::from_ref(&comparison), false);

        assert!(output.contains("#7 mismatch (Inertia)"));
        assert!(output.contains("/props/name: legacy=\"PHP\" | rust=\"Rust\""));
        let color_output = format_diff("GET /", &[comparison], true);
        assert!(color_output.contains("\x1b[31mmismatch\x1b[0m"));
        assert!(format_diff("GET /", &[], false).contains("No comparisons recorded"));

        let html_comparison = StoredComparison {
            id: 8,
            route: "GET /".to_owned(),
            recorded_at_ms: 0,
            outcome: DiffOutcome {
                matched: false,
                differences: Vec::new(),
                body_kind: BodyKind::Html,
            },
            legacy_latency_ms: 1.0,
            next_latency_ms: 2.0,
        };
        assert!(format_diff("GET /", &[html_comparison], false).contains("HTML (degraded)"));
    }

    #[test]
    fn rejects_invalid_route_mode_values() {
        assert!(parse_mode("rust").is_ok());
        assert!(parse_mode("RUST").is_err());
    }

    #[test]
    fn parses_scaffold_name_and_help() {
        assert!(matches!(
            parse_command(args(&["scaffold", "billing"])).expect("parse scaffold"),
            Command::Scaffold(name) if name == "billing"
        ));
        assert!(matches!(
            parse_command(args(&["scaffold", "--help"])).expect("parse scaffold help"),
            Command::Help(Some(command)) if command == "scaffold"
        ));
        assert!(parse_command(args(&["scaffold"])).is_err());
        assert!(parse_command(args(&["scaffold", "billing", "extra"])).is_err());
    }

    #[test]
    fn atomically_replaces_a_config_without_leaving_a_temporary_file() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after Unix epoch")
            .as_nanos();
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("futago-cli-test-{}-{unique}", std::process::id()));
        fs::create_dir(&directory).expect("create test directory");
        let path = directory.join("futago.toml");
        fs::write(&path, "old config").expect("write initial config");

        write_config_atomically(&path, b"new config").expect("replace config");

        assert_eq!(
            fs::read_to_string(&path).expect("read replaced config"),
            "new config"
        );
        assert_eq!(
            fs::read_dir(&directory)
                .expect("read test directory")
                .count(),
            1
        );
        fs::remove_file(&path).expect("remove test config");
        fs::remove_dir(&directory).expect("remove test directory");
    }
}
