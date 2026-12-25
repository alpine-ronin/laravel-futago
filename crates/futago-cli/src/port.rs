use std::{
    collections::BTreeSet,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, bail, ensure};
use futago_graph::{PhpGraph, RouteAnalysis, plan_routes};
use serde::{Deserialize, Serialize};

use crate::{
    app::{AppConfig, AuthMode, Frontend},
    inline_route::InlineRoute,
};

const ATTEMPT_CAP: usize = 3;
const PORT_ARTIFACTS: &str = ".futago/ports";
const MAX_FEEDBACK_CHARS: usize = 8_000;
const RUNNER_PATHS: [&str; 3] = [
    "crates/futago-cli/src/commands.rs",
    "crates/futago-cli/src/main.rs",
    "crates/futago-cli/src/port.rs",
];

pub(crate) async fn run_port(route: &str, dry_run: bool) -> anyhow::Result<()> {
    let root = env::current_dir().context("could not determine the current directory")?;
    let app = AppConfig::load()?;
    // Both stop a port before any LLM spend: the agent and the checks run `cargo` and the tests.
    let cargo = crate::environment::cargo_program()?;
    let test_database_url = test_database_url(&root, &app)?;
    let analysis = load_route(&root, &app, route)?;
    crate::assess::ensure_route_decided(&root, route)?;
    let targets = route_scope(&root, &app, &analysis)?;
    if !dry_run {
        ensure_clean_working_tree(&root)?;
    }
    // A dry-run leaves the tree as it was, so the real port after it finds it clean.
    let setup_directory = if dry_run {
        let scratch = root.join(DRY_RUN_DIRECTORY);
        if scratch.exists() {
            fs::remove_dir_all(&scratch)
                .with_context(|| format!("could not clear {}", scratch.display()))?;
        }
        scratch
    } else {
        root.join(&app.next)
    };
    crate::environment::write_testing_setup(&root, &app, &setup_directory)?;
    let answers_directory = app.next.join("tests/php").join(route_slug(route));
    let stored_directory = setup_directory.join("tests/php").join(route_slug(route));
    let answers = crate::corpus::store_php_answers(&root, &app, route, &stored_directory).await?;
    if dry_run {
        let inline = analysis
            .handler
            .is_none()
            .then(|| InlineRoute::read(&root.join(&app.legacy), &analysis.route))
            .flatten();
        println!(
            "{answers} PHP answer(s) stored in {} (the port stores them in {})\n\n{}",
            stored_directory.display(),
            answers_directory.display(),
            agent_prompt(
                &app,
                route,
                &analysis,
                inline.as_ref(),
                (answers > 0).then_some(answers_directory.as_path()),
                1,
                None,
            )
        );
        return Ok(());
    }
    declare_scope(&root, &app, route, &targets)?;

    let artifact_directory = root.join(PORT_ARTIFACTS);
    fs::create_dir_all(&artifact_directory)
        .with_context(|| format!("could not create {}", artifact_directory.display()))?;
    let mcp_config = write_mcp_config(&root, &app, &artifact_directory)?;
    let slug = route_slug(route);
    let run_id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("system clock is before the Unix epoch")?
        .as_micros();
    let report_path = artifact_directory.join(format!("{slug}-{run_id}.json"));
    let diff_path = artifact_directory.join(format!("{slug}-{run_id}.diff"));
    let relative_diff_path = diff_path
        .strip_prefix(&root)
        .unwrap_or(&diff_path)
        .display()
        .to_string();
    let mut report = PortRunReport {
        route: route.to_owned(),
        run_id: run_id.to_string(),
        status: "in_progress".to_owned(),
        attempt_cap: ATTEMPT_CAP,
        total_cost_usd: 0.0,
        attempts: Vec::new(),
        diff_path: relative_diff_path,
    };
    let mut previous_feedback = None;
    let inline = if analysis.handler.is_none() {
        InlineRoute::read(&root.join(&app.legacy), &analysis.route)
    } else {
        None
    };

    for attempt in 1..=ATTEMPT_CAP {
        println!("Porting {route}: attempt {attempt}/{ATTEMPT_CAP}");
        let prompt = agent_prompt(
            &app,
            route,
            &analysis,
            inline.as_ref(),
            (answers > 0).then_some(answers_directory.as_path()),
            attempt,
            previous_feedback.as_deref(),
        );
        let invocation = invoke_agent(&root, &mcp_config, &prompt, &test_database_url, &cargo);
        let (mut attempt_report, outcome) = match invocation {
            Ok((process_succeeded, response)) => {
                let outcome = agent_outcome(process_succeeded, &response);
                let mut feedback = response.result.clone();
                let refused = refused_tools(&response);
                if !refused.is_empty() {
                    feedback.push_str(&format!("\nClaude Code refused: {}", refused.join(", ")));
                }
                (
                    PortAttemptReport {
                        attempt,
                        status: outcome.status().to_owned(),
                        cost_usd: response.total_cost_usd.unwrap_or_default(),
                        response: feedback,
                    },
                    outcome,
                )
            }
            Err(error) => (
                PortAttemptReport {
                    attempt,
                    status: AgentOutcome::AgentError.status().to_owned(),
                    cost_usd: 0.0,
                    response: format!("{error:#}"),
                },
                AgentOutcome::AgentError,
            ),
        };
        let ready = if outcome == AgentOutcome::Ready {
            match verify_candidate(&root, &app, &test_database_url, &cargo) {
                Ok(formatted) => {
                    if !formatted.is_empty() {
                        attempt_report.response.push_str(&format!(
                            "\nfutago ran rustfmt on the port's files: {}.",
                            display_paths(&formatted)
                        ));
                    }
                    attempt_report.response.push_str(&format!(
                        "\nExternal validation passed: {} cargo test and Laravel Rust conventions.",
                        app.next.display()
                    ));
                    true
                }
                Err(error) => {
                    attempt_report.status = "verification_failed".to_owned();
                    attempt_report
                        .response
                        .push_str(&format!("\nExternal validation failed:\n{error:#}"));
                    false
                }
            }
        } else {
            false
        };
        let blocked = outcome == AgentOutcome::Blocked;
        let usage_limit = outcome == AgentOutcome::UsageLimit;

        report.total_cost_usd += attempt_report.cost_usd;
        report.attempts.push(attempt_report.clone());
        save_artifacts(&report_path, &diff_path, &report, "")?;
        let diff = collect_diff(&root, &targets).with_context(|| {
            format!(
                "could not capture the route diff; attempt cost is recorded at {}",
                report_path.display()
            )
        })?;
        if ready {
            report.status = "ready_for_human_review".to_owned();
        } else if blocked || usage_limit {
            report.status = outcome.status().to_owned();
        } else if attempt == ATTEMPT_CAP {
            report.status = "attempt_cap_reached".to_owned();
        }
        save_artifacts(&report_path, &diff_path, &report, &diff)?;

        if ready {
            println!(
                "Ready for human review: {route} ({} attempt(s), ${:.6} total).\nDiff: {}\nReport: {}",
                report.attempts.len(),
                report.total_cost_usd,
                diff_path.display(),
                report_path.display()
            );
            return Ok(());
        }
        if usage_limit {
            bail!(
                "Claude usage limit reached porting {route}: {}; stop the batch and rerun after it resets (${:.6} total); report: {}",
                attempt_report.response.trim(),
                report.total_cost_usd,
                report_path.display()
            );
        }
        if blocked {
            break;
        }
        previous_feedback = Some(truncate_feedback(&attempt_report.response));
    }

    bail!(
        "{route} did not become ready after {} attempt(s) ({}; ${:.6} total); last diff: {}; report: {}",
        report.attempts.len(),
        report.status,
        report.total_cost_usd,
        diff_path.display(),
        report_path.display()
    )
}

fn load_route(root: &Path, app: &AppConfig, label: &str) -> anyhow::Result<RouteAnalysis> {
    let legacy_directory = root.join(&app.legacy);
    let graph_path = root.join(app.graph_file());
    if crate::graph_is_stale(&legacy_directory, &graph_path)? {
        let output = Command::new("phpgraph")
            .current_dir(root)
            .arg("build")
            .arg(&app.legacy)
            .arg("-o")
            .arg(app.graph_directory())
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
    plan_routes(&graph)
        .into_iter()
        .find(|analysis| analysis.route.label == label)
        .with_context(|| format!("phpgraph has no route `{label}`"))
}

/// The handler file stem and function a route's port uses. A controller action keeps its
/// controller and method; a route handled in the route file (a closure, `Route::view`…) has
/// neither, so it is named after its static path segments and takes its HTTP method's resource
/// action, which the convention check accepts.
fn handler_name(analysis: &RouteAnalysis) -> anyhow::Result<(String, String)> {
    let mut label = analysis.route.label.split_whitespace();
    let method = label.next().unwrap_or_default();
    let route_path = label.next().context("phpgraph route has no path")?;
    let static_segments = || {
        route_path
            .trim_matches('/')
            .split('/')
            .filter(|segment| !segment.is_empty() && !segment.starts_with('{'))
            .map(snake_case)
            .filter(|segment| !segment.is_empty())
    };
    let resource = analysis
        .controller
        .as_deref()
        .and_then(|controller| controller.rsplit(['\\', '/']).next())
        .map(|controller| controller.strip_suffix("Controller").unwrap_or(controller))
        .map(snake_case)
        .filter(|resource| !resource.is_empty())
        .or_else(|| {
            let segments = if analysis.handler.is_some() {
                static_segments().take(1).collect::<Vec<_>>()
            } else {
                static_segments().collect::<Vec<_>>()
            };
            (!segments.is_empty()).then(|| segments.join("_"))
        })
        // The site root has no segment to name its handler after: Laravel's `/` page is the home page.
        .or_else(|| (route_path.trim_matches('/').is_empty()).then(|| "home".to_owned()))
        .context("could not derive a resource name for the PHP route")?;
    let action = analysis
        .handler
        .as_deref()
        .and_then(|handler| {
            handler
                .rsplit_once("::")
                .map(|(_, action)| action.to_owned())
        })
        .unwrap_or_else(|| {
            match method.split('|').next().unwrap_or_default() {
                "POST" => "store",
                "PUT" | "PATCH" => "update",
                "DELETE" => "destroy",
                _ => "show",
            }
            .to_owned()
        });
    Ok((resource, action))
}

/// Where `futago port --dry-run` writes the testing setup and PHP answers, outside the app.
const DRY_RUN_DIRECTORY: &str = ".futago/dry-run";

fn route_scope(
    root: &Path,
    app: &AppConfig,
    analysis: &RouteAnalysis,
) -> anyhow::Result<Vec<PathBuf>> {
    let next = &app.next;
    let (resource, action) = handler_name(analysis)?;
    let component = pascal_case(&resource);
    let get_route = analysis
        .route
        .label
        .split_whitespace()
        .next()
        .is_some_and(|method| matches!(method, "GET" | "HEAD"));
    let inertia_component = if get_route && app.frontend == Frontend::Inertia {
        inertia_component_for_route(&root.join(&app.legacy), analysis)?
    } else {
        None
    };
    let mut paths = BTreeSet::from([
        next.join(format!("src/http/handlers/{resource}.rs")),
        next.join(&app.routes_file),
        next.join(format!("tests/{resource}.rs")),
    ]);

    for model in &analysis.models {
        let name = model.rsplit(['\\', '/']).next().unwrap_or(model);
        let file_name = snake_case(name);
        if !file_name.is_empty() {
            paths.insert(next.join(format!("src/models/{file_name}.rs")));
        }
    }

    if get_route && app.frontend == Frontend::Inertia {
        let page_path = if let Some(inertia_component) = inertia_component.as_deref() {
            inertia_page_path(next, inertia_component)?
        } else {
            next.join(format!(
                "resources/js/pages/{component}/{}.tsx",
                pascal_case(&action)
            ))
        };
        paths.insert(page_path);
    }
    // A Blade page shares its layouts and components with the other pages: the whole views folder.
    if get_route && app.frontend == Frontend::Blade {
        paths.insert(next.join("resources/views/**"));
    }

    let sources: Vec<PathBuf> = paths
        .iter()
        .filter(|path| path.starts_with(next.join("src")) && **path != next.join(&app.routes_file))
        .cloned()
        .collect();
    for source in sources {
        paths.extend(module_declarations(root, next, &source));
    }

    Ok(paths.into_iter().collect())
}

// A new source file is only compiled once its module is declared: in its folder's `mod.rs`, and for each folder the
// scaffold lacks, in the parent's `mod.rs`, up to `src/lib.rs`.
fn module_declarations(root: &Path, next: &Path, source: &Path) -> Vec<PathBuf> {
    let src = next.join("src");
    let mut declarations = Vec::new();
    let mut directory = source.parent();
    while let Some(folder) = directory {
        if folder == src {
            declarations.push(src.join("lib.rs"));
            break;
        }
        declarations.push(folder.join("mod.rs"));
        if root.join(folder).is_dir() {
            break;
        }
        directory = folder.parent();
    }
    declarations
}

fn inertia_component_for_route(
    legacy: &Path,
    analysis: &RouteAnalysis,
) -> anyhow::Result<Option<String>> {
    let Some(handler) = analysis.handler.as_deref() else {
        return Ok(None);
    };
    let Some((controller, action)) = handler.rsplit_once("::") else {
        return Ok(None);
    };
    let Some(controller_path) = controller.strip_prefix("App\\") else {
        return Ok(None);
    };
    if controller_path
        .split('\\')
        .any(|segment| segment.is_empty() || matches!(segment, "." | ".."))
    {
        return Ok(None);
    }

    let source_path = legacy
        .join("app")
        .join(controller_path.replace('\\', "/"))
        .with_extension("php");
    let source = match fs::read_to_string(&source_path) {
        Ok(source) => source,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| {
                format!("could not read PHP handler at {}", source_path.display())
            });
        }
    };

    Ok(inertia_component_for_action(&source, action))
}

fn inertia_component_for_action(source: &str, action: &str) -> Option<String> {
    let lines = source.lines().collect::<Vec<_>>();
    let (method_index, method_indent) = lines.iter().enumerate().find_map(|(index, line)| {
        (php_method_name(line) == Some(action))
            .then_some((index, line.len() - line.trim_start().len()))
    })?;
    let method_end = lines
        .iter()
        .enumerate()
        .skip(method_index + 1)
        .find_map(|(index, line)| {
            (line.len() - line.trim_start().len() == method_indent
                && php_method_name(line).is_some())
            .then_some(index)
        })
        .unwrap_or(lines.len());
    let method = lines[method_index..method_end].join("\n");
    let call = method.find("Inertia::render")?;
    let arguments = method[call + "Inertia::render".len()..]
        .trim_start()
        .strip_prefix('(')?
        .trim_start();
    let mut characters = arguments.chars();
    let quote = characters.next()?;
    if !matches!(quote, '\'' | '"') {
        return None;
    }

    let mut component = String::new();
    while let Some(character) = characters.next() {
        if character == quote {
            return Some(component);
        }
        if character == '\\' {
            let escaped = characters.next()?;
            if escaped == quote || escaped == '\\' {
                component.push(escaped);
            } else {
                component.push('\\');
                component.push(escaped);
            }
        } else {
            component.push(character);
        }
    }
    None
}

fn php_method_name(line: &str) -> Option<&str> {
    let declaration = line.trim_start();
    if declaration.starts_with("//") || declaration.starts_with('*') || declaration.starts_with('#')
    {
        return None;
    }
    let after_function = declaration
        .strip_prefix("function ")
        .or_else(|| declaration.split_once(" function ").map(|(_, rest)| rest))?
        .trim_start();
    let after_reference = after_function.strip_prefix('&').unwrap_or(after_function);
    let name = after_reference.split(['(', ' ', '\t']).next()?;
    (!name.is_empty()).then_some(name)
}

fn inertia_page_path(next: &Path, component: &str) -> anyhow::Result<PathBuf> {
    ensure!(
        !component.is_empty()
            && !component.contains('\\')
            && component
                .split('/')
                .all(|segment| !segment.is_empty() && !matches!(segment, "." | "..")),
        "invalid Inertia component name `{component}` from the PHP handler"
    );
    Ok(next.join(format!("resources/js/pages/{component}.tsx")))
}

fn declare_scope(
    root: &Path,
    app: &AppConfig,
    route: &str,
    paths: &[PathBuf],
) -> anyhow::Result<()> {
    let runner_paths = changed_runner_paths(root)?;
    let mut command = Command::new("kekkai");
    command.current_dir(root).args(["scope", "declare"]);
    for path in paths {
        command.arg(path);
    }
    for path in &runner_paths {
        command.arg(path);
    }
    let message = if runner_paths.is_empty() {
        format!(
            "Port {route} from {} to {}",
            app.legacy.display(),
            app.next.display()
        )
    } else {
        format!(
            "Port {route}; include the modified generator files because they are part of this step and Kekkai checks the full working tree"
        )
    };
    let output = command
        .arg("-m")
        .arg(message)
        .output()
        .context("could not declare the route scope with Kekkai")?;
    ensure!(
        output.status.success(),
        "Kekkai scope declaration failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    print!("{}", String::from_utf8_lossy(&output.stdout));
    Ok(())
}

// Kekkai checks every change since HEAD, so an earlier uncommitted port would make this one look out of scope.
fn ensure_clean_working_tree(root: &Path) -> anyhow::Result<()> {
    let output = Command::new("git")
        .current_dir(root)
        .args(["status", "--porcelain"])
        .output()
        .context("could not inspect the working tree before porting")?;
    ensure!(
        output.status.success(),
        "git status failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let blocking = blocking_changes(&String::from_utf8_lossy(&output.stdout));
    ensure!(
        blocking.is_empty(),
        "the working tree has uncommitted changes outside the generator; commit or stash them (for example the previous port) before porting another route: {}",
        blocking.join(", ")
    );
    Ok(())
}

fn blocking_changes(porcelain: &str) -> Vec<String> {
    porcelain
        .lines()
        .filter_map(|line| line.get(3..))
        .map(|path| path.rsplit(" -> ").next().unwrap_or(path).to_owned())
        .filter(|path| !RUNNER_PATHS.contains(&path.as_str()))
        .collect()
}

fn changed_runner_paths(root: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut changed_paths = Vec::new();
    for path in RUNNER_PATHS {
        let output = Command::new("git")
            .current_dir(root)
            .args(["status", "--short", "--"])
            .arg(path)
            .output()
            .context("could not inspect the generator's working-tree changes")?;
        ensure!(
            output.status.success(),
            "git status failed while preparing the Kekkai scope"
        );
        if !output.stdout.is_empty() {
            changed_paths.push(PathBuf::from(path));
        }
    }
    Ok(changed_paths)
}

fn invoke_agent(
    root: &Path,
    mcp_config: &Path,
    prompt: &str,
    test_database_url: &str,
    cargo: &Path,
) -> anyhow::Result<(bool, ClaudeResponse)> {
    let output = Command::new("claude")
        .current_dir(root)
        .arg("--print")
        .arg(prompt)
        .arg("--mcp-config")
        .arg(mcp_config)
        .args([
            "--output-format",
            "json",
            "--permission-mode",
            "acceptEdits",
            "--permission-prompts",
            "none",
            "--strict-mcp-config",
            "--allowedTools",
            "Read",
            "Edit",
            "Write",
            "Bash(cargo *)",
            "Bash(kekkai *)",
            "Bash(phpgraph *)",
            "Bash(npm *)",
            "Bash(git diff *)",
            "Bash(git status *)",
            "Glob",
            "Grep",
            "mcp__phpgraph__*",
            "mcp__bento__*",
            "mcp__kekkai__*",
        ])
        .env("DATABASE_URL", test_database_url)
        .env("FUTAGO_TEST_DATABASE_URL", test_database_url)
        .env("PATH", path_with_cargo(cargo)?)
        .output()
        .context("could not run Claude Code; install `claude` and authenticate it")?;
    let response = parse_agent_response(&String::from_utf8_lossy(&output.stdout))?;
    Ok((output.status.success(), response))
}

// The repository's `.mcp.json` serves Ping CRM; the agent must see the configured pair instead.
fn write_mcp_config(root: &Path, app: &AppConfig, directory: &Path) -> anyhow::Result<PathBuf> {
    let base_path = root.join(".mcp.json");
    let base = fs::read_to_string(&base_path)
        .with_context(|| format!("could not read {}", base_path.display()))?;
    let base = serde_json::from_str(&base)
        .with_context(|| format!("could not parse {}", base_path.display()))?;
    let config = mcp_config_for_app(base, &root.join(&app.legacy), &app.next)?;
    let path = directory.join("mcp.json");
    fs::write(&path, serde_json::to_vec_pretty(&config)?)
        .with_context(|| format!("could not write {}", path.display()))?;
    Ok(path)
}

fn mcp_config_for_app(
    mut config: serde_json::Value,
    legacy: &Path,
    next: &Path,
) -> anyhow::Result<serde_json::Value> {
    let servers = config
        .get_mut("mcpServers")
        .context("`.mcp.json` has no `mcpServers`")?;
    let phpgraph_args = servers
        .pointer_mut("/phpgraph/args")
        .and_then(serde_json::Value::as_array_mut)
        .context("`.mcp.json` has no phpgraph `args`")?;
    let source = phpgraph_args
        .last_mut()
        .context("`.mcp.json` phpgraph `args` is empty")?;
    *source = legacy.display().to_string().into();
    let bento_args = servers
        .pointer_mut("/bento/args")
        .and_then(serde_json::Value::as_array_mut)
        .context("`.mcp.json` has no bento `args`")?;
    let project = bento_args
        .iter()
        .position(|arg| arg == "--project")
        .and_then(|index| bento_args.get_mut(index + 1))
        .context("`.mcp.json` bento `args` has no `--project` value")?;
    *project = next.display().to_string().into();
    Ok(config)
}

fn verify_candidate(
    root: &Path,
    app: &AppConfig,
    test_database_url: &str,
    cargo: &Path,
) -> anyhow::Result<Vec<PathBuf>> {
    let app_directory = root.join(&app.next);
    let changed = changed_rust_files(root, &app.next)?;
    let unformatted = format_changed_files(cargo, &app_directory, &changed)?;
    let test_output = Command::new(cargo)
        .current_dir(&app_directory)
        .arg("test")
        .env("DATABASE_URL", test_database_url)
        .output()
        .with_context(|| format!("could not run `cargo test` in {}", app.next.display()))?;
    ensure!(
        test_output.status.success(),
        "{} cargo test failed:\n{}{}",
        app.next.display(),
        String::from_utf8_lossy(&test_output.stdout),
        String::from_utf8_lossy(&test_output.stderr)
    );

    let mut convention_command = Command::new("python3");
    convention_command
        .current_dir(root)
        .arg("scripts/check-next-conventions.py")
        .arg("--source")
        .arg(app.next.join("src"));
    for action in &app.handler_actions {
        convention_command.arg("--allow-action").arg(action);
    }
    let convention_output = convention_command
        .output()
        .context("could not run the Laravel Rust convention checker")?;
    ensure!(
        convention_output.status.success(),
        "Laravel Rust convention check failed:\n{}{}",
        String::from_utf8_lossy(&convention_output.stdout),
        String::from_utf8_lossy(&convention_output.stderr)
    );
    Ok(unformatted)
}

/// Runs `rustfmt` on the files of `changed` that `cargo fmt --check` would rewrite, so a port
/// whose only fault is formatting does not cost another attempt. Returns the files it formatted.
fn format_changed_files(
    cargo: &Path,
    app_directory: &Path,
    changed: &[PathBuf],
) -> anyhow::Result<Vec<PathBuf>> {
    let unformatted = unformatted_files(cargo, app_directory, changed)?;
    if unformatted.is_empty() {
        return Ok(unformatted);
    }
    let rustfmt = cargo.with_file_name("rustfmt");
    let rustfmt = if rustfmt.is_file() {
        rustfmt
    } else {
        PathBuf::from("rustfmt")
    };
    let output = Command::new(&rustfmt)
        .current_dir(app_directory)
        .arg("--edition")
        .arg(package_edition(app_directory)?)
        .args(&unformatted)
        .output()
        .with_context(|| format!("could not run `rustfmt` in {}", app_directory.display()))?;
    ensure!(
        output.status.success(),
        "rustfmt failed on the port's files ({}): {}",
        display_paths(&unformatted),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let left = unformatted_files(cargo, app_directory, changed)?;
    ensure!(
        left.is_empty(),
        "cargo fmt --check still fails on the port's files after rustfmt: {}",
        display_paths(&left)
    );
    Ok(unformatted)
}

/// The `[package] edition` of the crate in `directory`, Cargo's `2015` when it names none.
fn package_edition(directory: &Path) -> anyhow::Result<String> {
    let manifest_path = directory.join("Cargo.toml");
    let manifest = fs::read_to_string(&manifest_path)
        .with_context(|| format!("could not read {}", manifest_path.display()))?;
    let manifest: toml::Table = toml::from_str(&manifest)
        .with_context(|| format!("could not parse {}", manifest_path.display()))?;
    Ok(manifest
        .get("package")
        .and_then(|package| package.get("edition"))
        .and_then(|edition| edition.as_str())
        .unwrap_or("2015")
        .to_owned())
}

fn display_paths(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The `[app]` test database on the compose PostgreSQL, unless `FUTAGO_TEST_DATABASE_URL` names one.
pub(crate) fn test_database_url(root: &Path, app: &AppConfig) -> anyhow::Result<String> {
    let url = match env::var("FUTAGO_TEST_DATABASE_URL") {
        Ok(url) => url,
        Err(_) => {
            ensure!(
                crate::environment::database_exists(root, &app.test_database)?,
                "test database `{}` (`test_database` in [app]) does not exist on the compose PostgreSQL; create it or set FUTAGO_TEST_DATABASE_URL",
                app.test_database
            );
            crate::environment::postgres_url(&app.test_database)
        }
    };
    ensure!(
        is_test_database_url(&url),
        "the test database (`test_database` in [app], or FUTAGO_TEST_DATABASE_URL) must be a PostgreSQL database whose name contains `test`; the Laravel Rust tests refresh it"
    );
    Ok(url)
}

/// `PATH` with `cargo`'s directory first, so the agent's `cargo` is the one the checks run.
fn path_with_cargo(cargo: &Path) -> anyhow::Result<std::ffi::OsString> {
    let directory = cargo.parent().unwrap_or_else(|| Path::new(""));
    let rest = env::var_os("PATH").unwrap_or_default();
    env::join_paths(std::iter::once(directory.to_path_buf()).chain(env::split_paths(&rest)))
        .context("could not add cargo's directory to PATH")
}

/// The Rust files under `next` the port added or changed: the tree was clean when it started.
fn changed_rust_files(root: &Path, next: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let output = Command::new("git")
        .current_dir(root)
        .args(["status", "--porcelain", "--untracked-files=all", "--"])
        .arg(next)
        .output()
        .context("could not list the port's changed files")?;
    ensure!(
        output.status.success(),
        "git status failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| !line.starts_with(" D") && !line.starts_with("D "))
        .filter_map(|line| line.get(3..))
        .map(|path| path.rsplit(" -> ").next().unwrap_or(path))
        .filter(|path| path.ends_with(".rs"))
        .map(|path| root.join(path))
        .collect())
}

/// The files of `changed` that `cargo fmt --check` would rewrite. Files the port did not touch
/// are left out: a scaffold file that is not `rustfmt`-clean must not fail every port.
fn unformatted_files(
    cargo: &Path,
    app_directory: &Path,
    changed: &[PathBuf],
) -> anyhow::Result<Vec<PathBuf>> {
    let output = Command::new(cargo)
        .current_dir(app_directory)
        .args(["fmt", "--check", "--", "--files-with-diff"])
        .output()
        .with_context(|| {
            format!(
                "could not run `cargo fmt --check` in {}",
                app_directory.display()
            )
        })?;
    let listed = String::from_utf8_lossy(&output.stdout);
    let listed = listed.lines().map(Path::new).collect::<Vec<_>>();
    ensure!(
        output.status.success() || !listed.is_empty(),
        "cargo fmt --check failed in {}: {}",
        app_directory.display(),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(changed
        .iter()
        .filter(|path| listed.contains(&path.as_path()))
        .cloned()
        .collect())
}

fn is_test_database_url(url: &str) -> bool {
    let Some((scheme, remainder)) = url.split_once("://") else {
        return false;
    };
    if !matches!(scheme, "postgres" | "postgresql") {
        return false;
    }
    remainder
        .split('?')
        .next()
        .unwrap_or_default()
        .rsplit('/')
        .next()
        .is_some_and(|database| database.to_ascii_lowercase().contains("test"))
}

fn agent_prompt(
    app: &AppConfig,
    route: &str,
    analysis: &RouteAnalysis,
    inline: Option<&InlineRoute>,
    php_answers: Option<&Path>,
    attempt: usize,
    previous_feedback: Option<&str>,
) -> String {
    let handler = match (analysis.handler.as_deref(), inline) {
        (Some(handler), _) => handler.to_owned(),
        (None, Some(inline)) => {
            let name = handler_name(analysis).map_or_else(
                |_| String::new(),
                |(resource, action)| {
                    format!(" named `{action}` in `src/http/handlers/{resource}.rs`")
                },
            );
            format!(
                "none, the route is handled in the route file ({}), port it as a handler{name}: `{}`",
                inline.label(),
                inline.source
            )
        }
        (None, None) => "unresolved".to_owned(),
    };
    let feedback = previous_feedback.map_or_else(
        || "This is the first attempt.".to_owned(),
        |feedback| format!("Previous attempt feedback:\n{feedback}"),
    );
    let response_rule = match app.frontend {
        Frontend::Inertia => "For GET routes, match the PHP Inertia component and all behaviorally relevant props. If frontend files are added or changed, run `vp check --fix` in `{next}` and confirm it passes."
            .replace("{next}", &app.next.display().to_string()),
        Frontend::Blade => format!(
            "The PHP app renders Blade views on the server. For a GET route, translate the Blade view the PHP handler returns, with the layouts and components it uses (`{legacy}/resources/views/`), into MiniJinja templates under `{next}/resources/views/` (`.html`, reuse the ones already there) rendered with laravel-rust's views (see bento `views` and `templates`), and match the PHP HTML: text, links, forms with their CSRF field, old input, validation and flash messages. For a write, match Laravel's form behaviour: status, `location` of the redirect, session errors and flash. On the PHP app's session, use the shared code of the `futago_laravel` crate (source in `crates/futago-laravel/src/`, read only) instead of writing your own: `legacy_session::LegacySession`, `legacy_auth` for the `web` guard (`legacy_auth::current_user` is `Auth::user()`, and `Auth::check()` with `.is_some()`, for the `auth` and `guest` middleware: the proxy's signed identity, the session's user or the remember cookie; never write your own lookup), and `legacy_form::{{verify_csrf, back_with_errors, unauthenticated, respond, previous_url}}` for the CSRF check, the redirect back with errors and old input, the `auth` answer to a guest and saving the session with the response; for Laravel's mails, `verify_email::send` (the `Registered` event's verification email) and `reset_password::send_reset_link` (`Password::sendResetLink`, with its `Status` and message); for `Password::reset` with Breeze's callback (token row, expiry, new password and `remember_token`, row deleted), `reset_password::reset` with its `ResetStatus` and message. Register the route in `{next}/{routes}`.",
            legacy = app.legacy.display(),
            next = app.next.display(),
            routes = app.routes_file.display()
        ),
        Frontend::Json => {
        format!(
            "This is a JSON API with no frontend: match the PHP response's status, JSON body (keys, order, null fields, error shape) and authentication behaviour exactly. Register the route in `{}/{}`. Use the shared code of the `futago_laravel` crate (source in `crates/futago-laravel/src/`, read only) instead of writing your own: `json_api::{{json_date, model_not_found}}` for dates and the `404` body, `php_response::{{PhpJson, PhpText}}` for a body PHP sends as it is (`json_encode` escaping, or a plain string), `cast::{{php_int, php_string_to_int, php_size}}` for PHP casts and sizes, `form_request::{{wrapped_input, regex_matches, valid_url}}` for FormRequest input and rules, and `bearer::BearerGuard` for a token guard.",
            app.next.display(),
            app.routes_file.display()
        )
        }
    };
    let bearer_header = app
        .token_header()
        .map(|(name, value)| format!("{name}: {value}"));
    let signed_in = match (&app.auth, &bearer_header) {
        (AuthMode::Bearer, Some(header)) => format!("signed in with the `{header}` header"),
        _ => "signed in through the identity header".to_owned(),
    };
    let identity_rule = match (&app.auth, &bearer_header) {
        (AuthMode::Bearer, Some(header)) => format!(
            "Authenticate as the PHP guard does: replay signs each user in with the `{header}` header, where `{{token}}` is what PHP's `{command}` returns for that user, and sends no identity header. Read the user through the app's bearer guard: reuse the one in `{next}/src` (named in `{next}/AGENTS.md` when it exists), or implement `futago_laravel::bearer::BearerGuard` for the PHP guard's token format when there is none; never `futago_laravel::identity` or `legacy_auth`. Tests sign in with that header and a token stored as PHP stores it, and keep PHP's answer to a missing or invalid token.",
            command = app.token_command.as_deref().unwrap_or_default(),
            next = app.next.display(),
        ),
        _ => "Preserve signed identity behavior.".to_owned(),
    };
    let answers_rule = php_answers.map_or_else(String::new, |directory| {
        format!(
            " The PHP app's answers to this route's probes are stored in `{}`: each `<id>.json` gives the request (`method`, `host`, which PHP's absolute URLs use, so send it as the `Host` header, `target`, `user_id` {signed_in}) and the `status`, and `body` names the file with PHP's exact bytes. For each `2xx` answer, add a test that sends the same request with the rows the page shows and compares the whole body with `futago_laravel::php_page::assert_same(&response.text(), include_str!(...))`, not only some elements: it compares as replay does (CSRF tags and whitespace between tags ignored), so one byte of other difference fails replay too. A write's answer ran on a fresh copy of the seeded database, and its `rows` lists the cells PHP changed, keyed `rows/<table>/<id>/<column>` (a deleted row is `rows/<table>/<id>`: null; `<changed>` stands for a new timestamp, hash or token, so compare only that it changed); replay compares these changes too. For each write answer, add a test that seeds the rows the request reads, sends it and asserts the same cells change to the same values and no other row changes; the ids are the seeded database's, so match a new row by its columns.",
            directory.display()
        )
    });
    format!(
        "Port `{route}` from `{legacy}` to `{next}`. This is attempt {attempt}/{ATTEMPT_CAP}.\n\
         Before editing, inspect this route and its source/tests with the phpgraph MCP tools, then use bento MCP tools for the exact `laravel-rust` version in `{next}/Cargo.lock`. Read `{next}/AGENTS.md` when it exists and follow the existing conventions: handlers in `src/http/handlers/<resource>.rs`, models in `src/models/<model>.rs`, each declared in its folder's `mod.rs`. `DATABASE_URL` and `FUTAGO_TEST_DATABASE_URL` name the PostgreSQL test database (`{next}/.env.testing`). When `{next}` has no migrations, its tests build the PHP app's tables from `{next}/tests/php/schema.sql` with `.refresh_database().seed_once(app::testing::legacy_schema)`: never create a table in a test, so a column the PHP table lacks fails the test. Read, list and search files with the Read, Glob and Grep tools: Bash allows only `cargo`, `kekkai`, `phpgraph`, `npm`, `git diff` and `git status`. Do not edit `Cargo.toml`: besides the app's dependencies, the only crates allowed are `futago_laravel::image` (decode, resize and encode images, as `intervention/image`) and `futago_laravel::ammonia` (sanitize HTML or SVG with an allowlist, as HTMLPurifier or `enshrined/svg-sanitize`).\n\
         phpgraph handler: {}; models: {}; reachable methods: {}.\n\
         Implement only this route inside the Kekkai-declared scope. Do not edit `crates/futago-cli/`. Add or extend focused feature tests{answers_rule} {identity_rule} Do not add dependencies, migrations, or unrelated routes. {response_rule} Run the relevant tests and review your diff. Do not commit.\n\
         If the route is implemented, reviewed, and its relevant tests pass, end your response with the exact line `FUTAGO_PORT_READY`. If tool permissions or Kekkai scope prevent progress, stop immediately and end with `FUTAGO_PORT_BLOCKED`. Otherwise end with `FUTAGO_PORT_NEEDS_WORK` and state the remaining blockers.\n\
         {feedback}",
        handler,
        analysis.models.join(", "),
        analysis.methods.join(", "),
        legacy = app.legacy.display(),
        next = app.next.display(),
    )
}

fn parse_agent_response(output: &str) -> anyhow::Result<ClaudeResponse> {
    let json_start = output
        .find('{')
        .context("Claude Code did not return JSON output")?;
    serde_json::from_str(&output[json_start..]).context("could not parse Claude Code JSON output")
}

/// How one agent call ended, read only from its final marker line and Claude Code's own fields,
/// never from the prose: a reply that discusses rate limiting or scope is not blocked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AgentOutcome {
    Ready,
    NeedsIteration,
    Blocked,
    UsageLimit,
    AgentError,
}

impl AgentOutcome {
    fn status(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::NeedsIteration => "needs_iteration",
            Self::Blocked => "blocked",
            Self::UsageLimit => "usage_limit",
            Self::AgentError => "agent_error",
        }
    }
}

fn agent_outcome(process_succeeded: bool, response: &ClaudeResponse) -> AgentOutcome {
    let answered = process_succeeded && !response.is_error;
    if answered && is_ready(&response.result) {
        AgentOutcome::Ready
    } else if is_usage_limit(answered, &response.result) {
        AgentOutcome::UsageLimit
    } else if final_line(&response.result) == Some("FUTAGO_PORT_BLOCKED")
        || !response.permission_denials.is_empty()
    {
        AgentOutcome::Blocked
    } else if answered {
        AgentOutcome::NeedsIteration
    } else {
        AgentOutcome::AgentError
    }
}

fn final_line(response: &str) -> Option<&str> {
    response
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
}

fn is_ready(response: &str) -> bool {
    final_line(response) == Some("FUTAGO_PORT_READY")
}

/// Claude Code's own usage-limit answer ("You've hit your 5-hour limit · resets …", "Claude AI
/// usage limit reached|…"): an error, or a one-line reply, never a line inside an agent's report.
fn is_usage_limit(answered: bool, response: &str) -> bool {
    let mut lines = response.lines().filter(|line| !line.trim().is_empty());
    let Some(first) = lines.next() else {
        return false;
    };
    let first = first.to_ascii_lowercase();
    let names_limit = (first.contains("hit your") && first.contains("limit"))
        || first.contains("usage limit reached");
    names_limit && (!answered || lines.next().is_none())
}

/// The tools Claude Code refused in the call: its permission or scope errors, not the agent's.
fn refused_tools(response: &ClaudeResponse) -> Vec<String> {
    response
        .permission_denials
        .iter()
        .map(|denial| {
            denial
                .get("tool_name")
                .and_then(|name| name.as_str())
                .unwrap_or("unknown tool")
                .to_owned()
        })
        .collect()
}

fn save_artifacts(
    report_path: &Path,
    diff_path: &Path,
    report: &PortRunReport,
    diff: &str,
) -> anyhow::Result<()> {
    let report_bytes =
        serde_json::to_vec_pretty(report).context("could not serialize the route port report")?;
    fs::write(report_path, report_bytes)
        .with_context(|| format!("could not write {}", report_path.display()))?;
    fs::write(diff_path, diff)
        .with_context(|| format!("could not write {}", diff_path.display()))?;
    Ok(())
}

fn collect_diff(root: &Path, paths: &[PathBuf]) -> anyhow::Result<String> {
    let mut tracked = Vec::new();
    let mut untracked = Vec::new();
    for path in paths {
        if !root.join(path).exists() {
            continue;
        }
        let status = Command::new("git")
            .current_dir(root)
            .args(["ls-files", "--error-unmatch"])
            .arg(path)
            .output()
            .context("could not inspect Git-tracked route files")?;
        if status.status.success() {
            tracked.push(path.clone());
        } else {
            untracked.push(path.clone());
        }
    }

    let mut diff = String::new();
    if !tracked.is_empty() {
        let output = Command::new("git")
            .current_dir(root)
            .args(["diff", "--binary", "--"])
            .args(&tracked)
            .output()
            .context("could not capture the route diff")?;
        ensure!(
            output.status.success(),
            "git diff failed: {}",
            output.status
        );
        diff.push_str(&String::from_utf8_lossy(&output.stdout));
    }
    for path in untracked {
        let output = Command::new("git")
            .current_dir(root)
            .args(["diff", "--binary", "--no-index", "--", "/dev/null"])
            .arg(&path)
            .output()
            .context("could not capture a new route file")?;
        ensure!(
            output.status.success() || output.status.code() == Some(1),
            "git diff failed for {}: {}",
            path.display(),
            output.status
        );
        diff.push_str(&String::from_utf8_lossy(&output.stdout));
    }
    Ok(diff)
}

fn truncate_feedback(feedback: &str) -> String {
    let mut chars = feedback.chars();
    let prefix: String = chars.by_ref().take(MAX_FEEDBACK_CHARS).collect();
    if chars.next().is_some() {
        format!("{prefix}\n[previous response truncated]")
    } else {
        prefix
    }
}

fn route_slug(route: &str) -> String {
    let mut slug = String::new();
    for character in route.chars() {
        if character.is_ascii_alphanumeric() {
            slug.push(character.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.trim_matches('-').to_owned()
}

fn snake_case(value: &str) -> String {
    let mut result = String::new();
    for character in value.chars() {
        if character.is_ascii_alphanumeric() {
            if character.is_ascii_uppercase() && !result.is_empty() {
                result.push('_');
            }
            result.push(character.to_ascii_lowercase());
        } else if !result.is_empty() && !result.ends_with('_') {
            result.push('_');
        }
    }
    result.trim_matches('_').to_owned()
}

fn pascal_case(value: &str) -> String {
    value
        .split('_')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_ascii_uppercase().to_string() + chars.as_str()
            })
        })
        .collect()
}

#[derive(Debug, Deserialize)]
struct ClaudeResponse {
    #[serde(default)]
    result: String,
    #[serde(default)]
    total_cost_usd: Option<f64>,
    #[serde(default)]
    is_error: bool,
    #[serde(default)]
    permission_denials: Vec<serde_json::Value>,
}

#[derive(Debug, Serialize)]
struct PortRunReport {
    route: String,
    run_id: String,
    status: String,
    attempt_cap: usize,
    total_cost_usd: f64,
    attempts: Vec<PortAttemptReport>,
    diff_path: String,
}

#[derive(Debug, Clone, Serialize)]
struct PortAttemptReport {
    attempt: usize,
    status: String,
    cost_usd: f64,
    response: String,
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        env, fs,
        path::{Path, PathBuf},
        time::{SystemTime, UNIX_EPOCH},
    };

    use futago_graph::{GraphNode, RouteAnalysis};

    use super::{
        AgentOutcome, AppConfig, ClaudeResponse, agent_outcome, agent_prompt, blocking_changes,
        format_changed_files, handler_name, inertia_component_for_action, inertia_page_path,
        is_ready, is_test_database_url, mcp_config_for_app, parse_agent_response, refused_tools,
        route_scope, route_slug, unformatted_files,
    };

    fn route_analysis(route: &str, controller: &str, handler: &str) -> RouteAnalysis {
        RouteAnalysis {
            route: GraphNode {
                id: format!("route:{route}"),
                label: route.to_owned(),
                kind: "route".to_owned(),
                file: None,
                line: None,
                alias: None,
                extra: BTreeMap::new(),
            },
            controller: Some(controller.to_owned()),
            handler: Some(handler.to_owned()),
            methods: Vec::new(),
            models: Vec::new(),
            dependencies: Vec::new(),
            has_writes: false,
            write_reasons: Vec::new(),
            coupling_score: 0,
        }
    }

    fn project_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("crate should be under the project root")
            .to_path_buf()
    }

    #[test]
    fn blade_prompt_asks_for_views_and_gives_a_closure_handler() {
        let mut analysis = route_analysis("GET /", "", "");
        analysis.controller = None;
        analysis.handler = None;
        let app = AppConfig {
            frontend: crate::app::Frontend::Blade,
            ..AppConfig::default()
        };
        let inline = crate::inline_route::InlineRoute {
            kind: crate::inline_route::InlineKind::Closure,
            location: "routes/web.php:7".to_owned(),
            source: "Route::get('/', function () { return view('welcome'); });".to_owned(),
        };

        let answers = Path::new("apps/next/tests/php/get-head");
        let prompt = agent_prompt(
            &app,
            "GET /",
            &analysis,
            Some(&inline),
            Some(answers),
            1,
            None,
        );

        assert!(prompt.contains("MiniJinja templates under `apps/next/resources/views/`"));
        assert!(prompt.contains("closure at routes/web.php:7"));
        assert!(prompt.contains("return view('welcome');"));
        assert!(!prompt.contains("vp check"));
        // The page is compared whole with PHP's stored answer, the tables come from PHP's schema.
        assert!(prompt.contains("stored in `apps/next/tests/php/get-head`"));
        assert!(prompt.contains("futago_laravel::php_page::assert_same"));
        assert!(prompt.contains("seed_once(app::testing::legacy_schema)"));
        assert!(prompt.contains("never create a table in a test"));
    }

    /// Compares `actual` with `src/snapshots/<name>.txt`; `FUTAGO_UPDATE_SNAPSHOTS=1` rewrites it.
    fn assert_snapshot(name: &str, actual: &str) {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/snapshots")
            .join(format!("{name}.txt"));
        if std::env::var_os("FUTAGO_UPDATE_SNAPSHOTS").is_some() {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, actual).unwrap();
        }
        let expected = fs::read_to_string(&path)
            .unwrap_or_else(|_| panic!("missing snapshot {}", path.display()));
        assert_eq!(actual, expected, "prompt differs from {}", path.display());
    }

    #[test]
    fn bearer_prompt_signs_in_with_the_token_header() {
        let app = AppConfig {
            legacy: "apps/koel".into(),
            next: "apps/koel-next".into(),
            frontend: crate::app::Frontend::Json,
            routes_file: "src/routes/api.rs".into(),
            auth: crate::app::AuthMode::Bearer,
            token_command: Some(
                "App\\Models\\User::findOrFail({user_id})->createToken('futago')->plainTextToken"
                    .to_owned(),
            ),
            token_header: Some("Authorization: Bearer {token}".to_owned()),
            ..AppConfig::default()
        };
        let analysis = route_analysis(
            "GET /api/me",
            "App\\Http\\Controllers\\API\\ProfileController",
            "App\\Http\\Controllers\\API\\ProfileController::show",
        );
        let answers = Path::new("apps/koel-next/tests/php/get-api-me");

        let prompt = agent_prompt(&app, "GET /api/me", &analysis, None, Some(answers), 1, None);

        assert!(
            prompt.contains("`user_id` signed in with the `Authorization: Bearer {token}` header")
        );
        assert!(prompt.contains("futago_laravel::bearer::BearerGuard"));
        assert!(!prompt.contains("identity header)"));
        assert!(!prompt.contains("Preserve signed identity behavior"));
        assert!(!prompt.contains("temporarily included"));
        assert_snapshot("prompt_bearer_json", &prompt);
    }

    #[test]
    fn session_prompt_signs_in_through_the_identity_header() {
        let app = AppConfig {
            legacy: "apps/chirper".into(),
            next: "apps/chirper-next".into(),
            frontend: crate::app::Frontend::Blade,
            routes_file: "src/routes/web.rs".into(),
            ..AppConfig::default()
        };
        let analysis = route_analysis(
            "GET /chirps",
            "App\\Http\\Controllers\\ChirpController",
            "App\\Http\\Controllers\\ChirpController::index",
        );
        let answers = Path::new("apps/chirper-next/tests/php/get-chirps");

        let prompt = agent_prompt(&app, "GET /chirps", &analysis, None, Some(answers), 1, None);

        assert!(prompt.contains("`user_id` signed in through the identity header"));
        assert!(prompt.contains("Preserve signed identity behavior."));
        assert!(!prompt.contains("BearerGuard` for the PHP guard"));
        assert!(!prompt.contains("temporarily included"));
        assert_snapshot("prompt_session_blade", &prompt);
    }

    #[test]
    fn prompt_runs_frontend_formatting_checks() {
        let analysis = route_analysis(
            "GET /login",
            "App\\Http\\Controllers\\Auth\\AuthenticatedSessionController",
            "App\\Http\\Controllers\\Auth\\AuthenticatedSessionController::create",
        );

        let prompt = agent_prompt(
            &AppConfig::default(),
            "GET /login",
            &analysis,
            None,
            None,
            1,
            None,
        );

        assert!(prompt.contains("vp check --fix"));
    }

    #[test]
    fn parses_claude_cost_and_ready_marker() {
        let response = parse_agent_response(
            r#"{"result":"Reviewed the route.\nFUTAGO_PORT_READY","total_cost_usd":0.125,"is_error":false}"#,
        )
        .expect("parse Claude response");

        assert_eq!(response.total_cost_usd, Some(0.125));
        assert!(is_ready(&response.result));
        assert!(!response.is_error);
    }

    #[test]
    fn requires_the_ready_marker_on_the_final_nonempty_line() {
        assert!(!is_ready("FUTAGO_PORT_READY\nmore work"));
        assert!(!is_ready("FUTAGO_PORT_NEEDS_WORK"));
        assert!(is_ready("Review complete\n\nFUTAGO_PORT_READY\n"));
    }

    #[test]
    fn refuses_uncommitted_changes_outside_the_generator() {
        let porcelain = " M crates/futago-cli/src/port.rs\n M apps/next/src/routes/web.rs\n?? apps/next/tests/users.rs\nR  old.rs -> apps/next/src/new.rs\n";

        assert_eq!(
            blocking_changes(porcelain),
            [
                "apps/next/src/routes/web.rs",
                "apps/next/tests/users.rs",
                "apps/next/src/new.rs"
            ]
        );
        assert!(blocking_changes(" M crates/futago-cli/src/port.rs\n").is_empty());
    }

    fn claude_response(result: &str, is_error: bool, denials: serde_json::Value) -> ClaudeResponse {
        parse_agent_response(
            &serde_json::json!({
                "result": result,
                "total_cost_usd": 1.0,
                "is_error": is_error,
                "permission_denials": denials,
            })
            .to_string(),
        )
        .expect("parse Claude response")
    }

    #[test]
    fn a_ready_reply_that_discusses_rate_limits_or_scope_is_not_blocked() {
        // Batch 2's `POST /api/embed-options` and batch 4's `PUT /api/me/password` replies: both
        // ready, both classed `blocked` by their prose, so a fixable check got no retry.
        let embed_options = "`POST /api/embed-options` is ported to `apps/koel-next`.\n\n**Known differences from PHP**\n- **Rate limiting:** the Rust limiter frees up capacity gradually, while PHP resets once a minute.\n\nFUTAGO_PORT_READY";
        let me_password = "`PUT /api/me/password` is ported to `apps/koel-next`.\n- **Duplicated code:** the password rules, leak check and cache reader are copied from other handlers, because those files are outside the declared scope.\n\nFUTAGO_PORT_READY";
        for reply in [embed_options, me_password] {
            let response = claude_response(reply, false, serde_json::json!([]));
            assert_eq!(agent_outcome(true, &response), AgentOutcome::Ready);
        }
        let needs_work = claude_response(
            "Rate limit and usage limit handling copied; the helper is outside the declared scope.\nFUTAGO_PORT_NEEDS_WORK",
            false,
            serde_json::json!([]),
        );
        assert_eq!(
            agent_outcome(true, &needs_work),
            AgentOutcome::NeedsIteration
        );
    }

    #[test]
    fn blocks_only_on_the_marker_or_claude_codes_refusals() {
        let marked = claude_response(
            "Kekkai refused the edit.\nFUTAGO_PORT_BLOCKED\n",
            false,
            serde_json::json!([]),
        );
        assert_eq!(agent_outcome(true, &marked), AgentOutcome::Blocked);

        let refused = claude_response(
            "The test needs a fix.\nFUTAGO_PORT_NEEDS_WORK",
            false,
            serde_json::json!([{"tool_name": "Bash", "tool_use_id": "t1", "tool_input": {}}]),
        );
        assert_eq!(agent_outcome(true, &refused), AgentOutcome::Blocked);
        assert_eq!(refused_tools(&refused), ["Bash"]);

        let failed = claude_response("The process crashed", true, serde_json::json!([]));
        assert_eq!(agent_outcome(false, &failed), AgentOutcome::AgentError);
    }

    #[test]
    fn names_claude_codes_usage_limit_answer() {
        let limit = "You've hit your 5-hour limit · resets 12:30pm (Europe/Paris)";
        for (succeeded, is_error) in [(true, false), (true, true), (false, false)] {
            let response = claude_response(limit, is_error, serde_json::json!([]));
            assert_eq!(
                agent_outcome(succeeded, &response),
                AgentOutcome::UsageLimit
            );
        }
        let legacy = claude_response(
            "Claude AI usage limit reached|1798014576",
            true,
            serde_json::json!([]),
        );
        assert_eq!(agent_outcome(false, &legacy), AgentOutcome::UsageLimit);
        assert_eq!(AgentOutcome::UsageLimit.status(), "usage_limit");

        let report = claude_response(
            "You've hit your limit check in the route: it now matches PHP.\nThe test still fails.\nFUTAGO_PORT_NEEDS_WORK",
            false,
            serde_json::json!([]),
        );
        assert_eq!(agent_outcome(true, &report), AgentOutcome::NeedsIteration);
    }

    #[test]
    fn fails_a_changed_file_that_is_not_rustfmt_clean() {
        let directory = scratch_directory("fmt");
        fs::create_dir_all(directory.join("src")).unwrap();
        fs::write(
            directory.join("Cargo.toml"),
            "[package]\nname = \"fmt-probe\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        fs::write(
            directory.join("src/lib.rs"),
            "mod generated;\nmod scaffold;\n",
        )
        .unwrap();
        let generated = directory.join("src/generated.rs");
        let scaffold = directory.join("src/scaffold.rs");
        fs::write(&generated, "pub fn  answer( )->u8{42}\n").unwrap();
        fs::write(&scaffold, "pub fn  scaffold( ){}\n").unwrap();

        let unformatted =
            unformatted_files(&cargo(), &directory, std::slice::from_ref(&generated)).unwrap();
        assert_eq!(unformatted, vec![generated.clone()]);

        fs::write(&generated, "pub fn answer() -> u8 {\n    42\n}\n").unwrap();
        assert!(
            unformatted_files(&cargo(), &directory, &[generated])
                .unwrap()
                .is_empty()
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn formats_only_the_ports_unformatted_files() {
        let directory = scratch_directory("fmt-fix");
        fs::create_dir_all(directory.join("src")).unwrap();
        fs::write(
            directory.join("Cargo.toml"),
            "[package]\nname = \"fmt-fix-probe\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        fs::write(
            directory.join("src/lib.rs"),
            "mod generated;\nmod scaffold;\n",
        )
        .unwrap();
        let generated = directory.join("src/generated.rs");
        let scaffold = directory.join("src/scaffold.rs");
        fs::write(&generated, "pub fn  answer( )->u8{42}\n").unwrap();
        fs::write(&scaffold, "pub fn  scaffold( ){}\n").unwrap();

        let formatted =
            format_changed_files(&cargo(), &directory, std::slice::from_ref(&generated)).unwrap();
        assert_eq!(formatted, vec![generated.clone()]);
        assert_eq!(
            fs::read_to_string(&generated).unwrap(),
            "pub fn answer() -> u8 {\n    42\n}\n"
        );
        assert_eq!(
            fs::read_to_string(&scaffold).unwrap(),
            "pub fn  scaffold( ){}\n"
        );
        assert!(
            format_changed_files(&cargo(), &directory, &[generated])
                .unwrap()
                .is_empty()
        );
        fs::remove_dir_all(directory).unwrap();
    }

    fn cargo() -> PathBuf {
        crate::environment::cargo_program().unwrap()
    }

    fn scratch_directory(name: &str) -> PathBuf {
        let directory = env::temp_dir().join(format!(
            "futago-port-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn accepts_only_postgres_urls_for_named_test_databases() {
        assert!(is_test_database_url(
            "postgres://pingcrm:pingcrm@127.0.0.1:5432/futago_test"
        ));
        assert!(is_test_database_url(
            "postgresql://user:pass@localhost/app_test?sslmode=disable"
        ));
        assert!(!is_test_database_url(
            "postgres://pingcrm:pingcrm@127.0.0.1:5432/pingcrm"
        ));
        assert!(!is_test_database_url("sqlite://:memory:test"));
    }

    #[test]
    fn finds_the_component_in_the_selected_php_handler_method() {
        let source = r#"
class ExampleController
{
    public function create(): Response
    {
        return Inertia::render('Auth/Login');
    }

    public function index(): Response
    {
        return Inertia::render('Contacts/Index');
    }
}
"#;

        assert_eq!(
            inertia_component_for_action(source, "create").as_deref(),
            Some("Auth/Login")
        );
        assert_eq!(
            inertia_component_for_action(source, "index").as_deref(),
            Some("Contacts/Index")
        );
        assert_eq!(inertia_component_for_action(source, "destroy"), None);
    }

    #[test]
    fn rejects_unsafe_inertia_component_paths() {
        assert!(inertia_page_path(Path::new("apps/next"), "../Secret").is_err());
    }

    #[test]
    fn derives_a_route_specific_scope_from_phpgraph() {
        let analysis = RouteAnalysis {
            route: GraphNode {
                id: "route:GET /contacts".to_owned(),
                label: "GET /contacts".to_owned(),
                kind: "route".to_owned(),
                file: None,
                line: None,
                alias: None,
                extra: BTreeMap::new(),
            },
            controller: Some("App\\Http\\Controllers\\ContactsController".to_owned()),
            handler: Some("App\\Http\\Controllers\\ContactsController::index".to_owned()),
            methods: Vec::new(),
            models: vec![
                "App\\Models\\Contact".to_owned(),
                "App\\Models\\Organization".to_owned(),
            ],
            dependencies: Vec::new(),
            has_writes: false,
            write_reasons: Vec::new(),
            coupling_score: 0,
        };

        let paths = route_scope(&project_root(), &AppConfig::default(), &analysis)
            .expect("derive scope")
            .into_iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>();

        assert_eq!(
            paths,
            [
                "apps/next/resources/js/pages/Contacts/Index.tsx",
                "apps/next/src/http/handlers/contacts.rs",
                "apps/next/src/http/handlers/mod.rs",
                "apps/next/src/models/contact.rs",
                "apps/next/src/models/mod.rs",
                "apps/next/src/models/organization.rs",
                "apps/next/src/routes/web.rs",
                "apps/next/tests/contacts.rs",
            ]
        );
    }

    #[test]
    fn points_phpgraph_and_bento_at_the_configured_apps() {
        let base = serde_json::json!({
            "mcpServers": {
                "phpgraph": {"command": "phpgraph", "args": ["serve", "/repo/apps/legacy"]},
                "bento": {"command": "bento-mcp", "args": ["--project", "apps/next"]},
                "kekkai": {"command": "sh", "args": ["-c", "kekkai serve"]}
            }
        });
        let config = mcp_config_for_app(
            base,
            Path::new("/repo/apps/realworld-legacy"),
            Path::new("apps/realworld-next"),
        )
        .unwrap();

        assert_eq!(
            config["mcpServers"]["phpgraph"]["args"],
            serde_json::json!(["serve", "/repo/apps/realworld-legacy"])
        );
        assert_eq!(
            config["mcpServers"]["bento"]["args"],
            serde_json::json!(["--project", "apps/realworld-next"])
        );
        assert_eq!(
            config["mcpServers"]["kekkai"]["args"],
            serde_json::json!(["-c", "kekkai serve"])
        );
    }

    #[test]
    fn json_api_scope_uses_the_configured_route_file_and_no_page() {
        let analysis = route_analysis(
            "GET /api/articles/feed",
            "App\\Http\\Controllers\\Api\\Articles\\ArticleController",
            "App\\Http\\Controllers\\Api\\Articles\\ArticleController::feed",
        );
        let app = AppConfig {
            next: PathBuf::from("apps/realworld-next"),
            frontend: crate::app::Frontend::Json,
            routes_file: PathBuf::from("src/routes/api.rs"),
            ..AppConfig::default()
        };

        let paths = route_scope(&project_root(), &app, &analysis)
            .expect("derive scope")
            .into_iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>();

        assert_eq!(
            paths,
            [
                "apps/realworld-next/src/http/handlers/article.rs",
                "apps/realworld-next/src/http/handlers/mod.rs",
                "apps/realworld-next/src/routes/api.rs",
                "apps/realworld-next/tests/article.rs",
            ]
        );
        assert!(
            agent_prompt(
                &app,
                "GET /api/articles/feed",
                &analysis,
                None,
                None,
                1,
                None
            )
            .contains("JSON API with no frontend")
        );
        assert!(
            agent_prompt(
                &app,
                "GET /api/articles/feed",
                &analysis,
                None,
                None,
                1,
                None
            )
            .contains("`json_api::{json_date, model_not_found}`")
        );
    }

    #[test]
    fn derives_the_frontend_scope_from_the_inertia_component() {
        let analysis = route_analysis(
            "GET /login",
            "App\\Http\\Controllers\\Auth\\AuthenticatedSessionController",
            "App\\Http\\Controllers\\Auth\\AuthenticatedSessionController::create",
        );
        let root = scratch_directory("inertia-scope");
        let controllers = root.join("apps/legacy/app/Http/Controllers/Auth");
        fs::create_dir_all(&controllers).unwrap();
        fs::write(
            controllers.join("AuthenticatedSessionController.php"),
            "<?php\nclass AuthenticatedSessionController\n{\n    public function create(): Response\n    {\n        return Inertia::render('Auth/Login');\n    }\n}\n",
        )
        .unwrap();

        let paths = route_scope(&root, &AppConfig::default(), &analysis)
            .expect("derive scope")
            .into_iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>();
        fs::remove_dir_all(&root).unwrap();

        assert!(paths.contains(&"apps/next/resources/js/pages/Auth/Login.tsx".to_owned()));
        assert!(
            !paths.contains(
                &"apps/next/resources/js/pages/AuthenticatedSession/Create.tsx".to_owned()
            )
        );
    }

    #[test]
    fn names_the_root_closure_handler_home() {
        let mut analysis = route_analysis("GET /", "", "");
        analysis.controller = None;
        analysis.handler = None;

        let paths = route_scope(&project_root(), &AppConfig::default(), &analysis)
            .expect("derive scope")
            .into_iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>();

        assert!(paths.contains(&"apps/next/src/http/handlers/home.rs".to_owned()));
        assert!(paths.contains(&"apps/next/tests/home.rs".to_owned()));
    }

    #[test]
    fn a_route_file_handler_takes_its_path_and_method_action() {
        let mut analysis = route_analysis("POST /api/broadcasting/auth", "", "");
        analysis.controller = None;
        analysis.handler = None;
        assert_eq!(
            handler_name(&analysis).expect("name"),
            ("api_broadcasting_auth".to_owned(), "store".to_owned())
        );
        for (route, action) in [
            ("GET /lastfm/callback", "show"),
            ("PUT|PATCH /api/queue/{state}", "update"),
            ("DELETE /api/me/sessions/others", "destroy"),
        ] {
            let mut analysis = route_analysis(route, "", "");
            analysis.controller = None;
            analysis.handler = None;
            assert_eq!(handler_name(&analysis).expect("name").1, action, "{route}");
        }

        let inline = crate::inline_route::InlineRoute {
            kind: crate::inline_route::InlineKind::Closure,
            location: "routes/api.base.php:162".to_owned(),
            source: "Route::post('broadcasting/auth', static fn (Request $request): mixed => Broadcast::auth($request));".to_owned(),
        };
        let app = AppConfig {
            frontend: crate::app::Frontend::Json,
            ..AppConfig::default()
        };
        let prompt = agent_prompt(
            &app,
            "POST /api/broadcasting/auth",
            &analysis,
            Some(&inline),
            None,
            1,
            None,
        );
        assert!(prompt.contains("named `store` in `src/http/handlers/api_broadcasting_auth.rs`"));
        assert!(prompt.contains("php_response::{PhpJson, PhpText}"));
        assert!(
            prompt.contains("`futago_laravel::image`")
                && prompt.contains("`futago_laravel::ammonia`")
        );
    }

    #[test]
    fn creates_a_filesystem_safe_route_slug() {
        assert_eq!(route_slug("GET /contacts"), "get-contacts");
    }
}
