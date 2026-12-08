use std::{env, fs, path::Path, process::Command, time::SystemTime};

use anyhow::{Context, ensure};
use futago_graph::{PhpGraph, RouteAnalysis, plan_routes};

mod assess;
mod commands;
mod corpus;
mod environment;
mod port;
mod routes;
mod rows;
mod scaffold;
mod score;

pub(crate) const LEGACY_DIRECTORY: &str = "apps/legacy";
pub(crate) const GRAPH_DIRECTORY: &str = "apps/legacy/phpgraph-out";
pub(crate) const GRAPH_FILE: &str = "apps/legacy/phpgraph-out/graph.json";

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("futago: {error:#}");
        std::process::exit(1);
    }
}

async fn run() -> anyhow::Result<()> {
    match commands::parse_command(env::args().skip(1))? {
        commands::Command::Help(command) => {
            commands::print_help(command.as_deref());
            Ok(())
        }
        commands::Command::Plan => run_plan(),
        commands::Command::Report => commands::run_report().await,
        commands::Command::Diff { route, last } => commands::run_diff(&route, last).await,
        commands::Command::SetMode {
            pattern,
            mode,
            force,
        } => commands::run_set_mode(&pattern, mode, force).await,
        commands::Command::RoutesSync => {
            let root = env::current_dir().context("could not determine the current directory")?;
            routes::run_sync(&commands::config_path(), &root)
        }
        commands::Command::Env(action) => {
            let root = env::current_dir().context("could not determine the current directory")?;
            environment::run(action, &root)
        }
        commands::Command::Corpus(options) => corpus::run_corpus(options),
        commands::Command::Replay(options) => corpus::run_replay(options).await,
        commands::Command::Score => score::run_score(),
        commands::Command::Assess(path) => assess::run_assess(&path),
        commands::Command::Port(route) => port::run_port(&route),
        commands::Command::Scaffold(name) => scaffold::run(&name),
    }
}

fn run_plan() -> anyhow::Result<()> {
    let root = env::current_dir().context("could not determine the current directory")?;
    let legacy_directory = root.join(LEGACY_DIRECTORY);
    let graph_path = root.join(GRAPH_FILE);

    if graph_is_stale(&legacy_directory, &graph_path)? {
        eprintln!("phpgraph output is missing or stale; rebuilding it now");
        let status = Command::new("phpgraph")
            .current_dir(&root)
            .args(["build", LEGACY_DIRECTORY, "-o", GRAPH_DIRECTORY])
            .status()
            .context("could not run `phpgraph`; install it and ensure it is in PATH")?;
        ensure!(
            status.success(),
            "phpgraph build failed with status {status}"
        );
    }

    let graph = PhpGraph::from_path(&graph_path)
        .with_context(|| format!("could not load phpgraph output at {}", graph_path.display()))?;
    let routes = plan_routes(&graph);
    print_plan(&routes);
    Ok(())
}

pub(crate) fn graph_is_stale(legacy_directory: &Path, graph_path: &Path) -> anyhow::Result<bool> {
    let graph_modified = match fs::metadata(graph_path) {
        Ok(metadata) => Some(metadata.modified().with_context(|| {
            format!(
                "could not read modification time for {}",
                graph_path.display()
            )
        })?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(error)
                .with_context(|| format!("could not inspect {}", graph_path.display()));
        }
    };
    let latest_source = latest_php_source_modified(legacy_directory)?;

    Ok(needs_refresh(graph_modified, latest_source))
}

fn latest_php_source_modified(directory: &Path) -> anyhow::Result<Option<SystemTime>> {
    let entries = fs::read_dir(directory)
        .with_context(|| format!("could not scan PHP sources under {}", directory.display()))?;
    let mut latest = None;

    for entry in entries {
        let entry =
            entry.with_context(|| format!("could not read an entry in {}", directory.display()))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .with_context(|| format!("could not inspect {}", path.display()))?;

        if file_type.is_dir() {
            let directory_name = entry.file_name();
            if matches!(
                directory_name.to_str(),
                Some(".git" | "node_modules" | "phpgraph-out")
            ) {
                continue;
            }
            if let Some(modified) = latest_php_source_modified(&path)? {
                latest = Some(latest.map_or(modified, |current: SystemTime| current.max(modified)));
            }
        } else if file_type.is_file()
            && path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("php"))
        {
            let modified = entry
                .metadata()
                .with_context(|| format!("could not inspect {}", path.display()))?
                .modified()
                .with_context(|| {
                    format!("could not read modification time for {}", path.display())
                })?;
            latest = Some(latest.map_or(modified, |current: SystemTime| current.max(modified)));
        }
    }

    Ok(latest)
}

fn needs_refresh(graph_modified: Option<SystemTime>, latest_source: Option<SystemTime>) -> bool {
    match (graph_modified, latest_source) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(graph), Some(source)) => source > graph,
    }
}

fn print_plan(routes: &[RouteAnalysis]) {
    println!("Migration plan from phpgraph ({} routes)", routes.len());
    println!(
        "Score = distinct non-model dependencies + 2 × models; write routes are listed last.\n"
    );

    for (index, route) in routes.iter().enumerate() {
        println!("{}. {}", index + 1, route.route.label);
        println!(
            "   Coupling: {} = {} dependencies + 2 × {} models",
            route.coupling_score,
            route.dependencies.len(),
            route.models.len()
        );
        println!(
            "   Controller: {}",
            route.controller.as_deref().unwrap_or("unresolved")
        );
        println!(
            "   Handler: {}",
            route.handler.as_deref().unwrap_or("unresolved")
        );
        println!("   Methods: {}", display_items(&route.methods));
        println!("   Models: {}", display_items(&route.models));
        println!("   Dependencies: {}", display_items(&route.dependencies));
        println!("   Writes: {}", if route.has_writes { "yes" } else { "no" });
        for reason in &route.write_reasons {
            println!("     - {reason}");
        }
    }
}

fn display_items(items: &[String]) -> String {
    if items.is_empty() {
        "none".to_owned()
    } else {
        items.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::needs_refresh;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn refreshes_missing_graph_or_newer_php_sources() {
        let graph_time = UNIX_EPOCH + Duration::from_secs(10);

        assert!(needs_refresh(None, Some(graph_time)));
        assert!(needs_refresh(
            Some(graph_time),
            Some(graph_time + Duration::from_secs(1))
        ));
        assert!(!needs_refresh(Some(graph_time), Some(graph_time)));
        assert!(!needs_refresh(Some(graph_time), None));
    }
}
