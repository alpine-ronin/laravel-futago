use std::{
    env, fs,
    io::{Read, Seek, SeekFrom, Write},
    net::{SocketAddr, TcpStream},
    os::unix::{
        fs::MetadataExt,
        process::{CommandExt, ExitStatusExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use anyhow::{Context, bail, ensure};
use serde::{Deserialize, Serialize};
use toml_edit::{DocumentMut, value};

use crate::{LEGACY_DIRECTORY, commands::config_path};

const TEMPLATE_DB: &str = "pingcrm_template";
const LEGACY_DB: &str = "pingcrm_legacy";
const NEXT_DB: &str = "pingcrm_next";
const SOURCE_DB: &str = "pingcrm";
const LEGACY_CONTAINER: &str = "futago-env-legacy";
const DEFAULT_LEGACY_IMAGE: &str = "futago-legacy";
const DEFAULT_NETWORK: &str = "futago_default";
const DEFAULT_LEGACY_PORT: u16 = 8001;
const DEFAULT_NEXT_PORT: u16 = 8002;
const STATE_FILE: &str = ".futago/env/state.json";
const COPY_BUDGET: Duration = Duration::from_secs(10);

/// The disposable environment subcommands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EnvAction {
    /// Create the template and the copies, then start both applications on them.
    Up,
    /// Recreate both database copies from the template without restarting the applications.
    Reset,
    /// Stop the disposable PHP container and Laravel Rust process.
    Down,
    /// Verify that the copies are identical and that a write stays in its own copy.
    Check,
}

/// Runs one `futago env` action from the repository root.
pub(crate) fn run(action: EnvAction, root: &Path) -> anyhow::Result<()> {
    match action {
        EnvAction::Up => up(root),
        EnvAction::Reset => reset(root),
        EnvAction::Down => down(root),
        EnvAction::Check => check(root),
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct EnvState {
    legacy_port: u16,
    next_port: u16,
    next_pid: u32,
}

fn up(root: &Path) -> anyhow::Result<()> {
    fs::create_dir_all(root.join(".futago/env"))
        .context("could not create the .futago environment directory")?;

    stop_legacy_container();
    if let Some(state) = load_state(root) {
        stop_next(state.next_pid)?;
    }

    ensure_template(root)?;
    let elapsed = recreate_copies(root)?;
    report_copy_time(elapsed);

    let legacy_port = port_env("FUTAGO_ENV_LEGACY_PORT", DEFAULT_LEGACY_PORT);
    let next_port = port_env("FUTAGO_ENV_NEXT_PORT", DEFAULT_NEXT_PORT);
    ensure!(
        legacy_port != next_port,
        "FUTAGO_ENV_LEGACY_PORT and FUTAGO_ENV_NEXT_PORT must differ"
    );

    restart_apps(root, legacy_port, next_port)?;
    let proxy_config = write_env_config(root, legacy_port, next_port)?;

    println!("\nDisposable environment ready:");
    println!("  PHP:   http://127.0.0.1:{legacy_port}  (database {LEGACY_DB})");
    println!("  Rust:  http://127.0.0.1:{next_port}  (database {NEXT_DB})");
    println!(
        "  Proxy: FUTAGO_CONFIG={} cargo run -p futago-proxy",
        proxy_config.display()
    );
    println!("  Stop:  cargo run -p futago-cli -- env down");
    Ok(())
}

fn reset(root: &Path) -> anyhow::Result<()> {
    ensure_template(root)?;
    let elapsed = recreate_copies(root)?;
    report_copy_time(elapsed);

    // Dropping a database terminates its connections; restart the applications so their
    // pools do not serve a stale connection on the first request after the reset.
    if let Some(state) = load_state(root) {
        stop_next(state.next_pid)?;
        restart_apps(root, state.legacy_port, state.next_port)?;
        println!("Restarted both applications on the fresh copies.");
    }
    Ok(())
}

fn restart_apps(root: &Path, legacy_port: u16, next_port: u16) -> anyhow::Result<()> {
    write_legacy_env(root, LEGACY_DB, legacy_port)?;
    start_legacy(root, legacy_port)?;
    let legacy_ready = wait_for_http(
        "PHP (legacy)",
        legacy_port,
        "/login",
        Duration::from_secs(30),
        None,
        None,
    )?;
    println!("PHP ready in {:.2} s.", legacy_ready.as_secs_f64());

    let (mut child, log_path) = start_next(root, NEXT_DB, next_port)?;
    let next_pid = child.id();
    let next_ready = wait_for_http(
        "Laravel Rust (next)",
        next_port,
        "/",
        Duration::from_secs(300),
        Some(&mut child),
        Some(&log_path),
    )?;
    println!("Laravel Rust ready in {:.2} s.", next_ready.as_secs_f64());
    save_state(
        root,
        &EnvState {
            legacy_port,
            next_port,
            next_pid,
        },
    )
}

fn down(root: &Path) -> anyhow::Result<()> {
    stop_legacy_container();
    if let Some(state) = load_state(root) {
        stop_next(state.next_pid)?;
    }
    let state_path = root.join(STATE_FILE);
    if state_path.exists() {
        fs::remove_file(&state_path)
            .with_context(|| format!("could not remove {}", state_path.display()))?;
    }
    println!("Disposable environment stopped.");
    Ok(())
}

fn check(root: &Path) -> anyhow::Result<()> {
    for database in [LEGACY_DB, NEXT_DB, TEMPLATE_DB] {
        ensure!(
            database_exists(root, database)?,
            "database `{database}` does not exist; run `futago env up` first"
        );
    }

    println!("Comparing seeded tables:");
    for table in ["users", "contacts", "organizations", "accounts"] {
        let legacy = psql(root, LEGACY_DB, &format!("SELECT count(*) FROM {table}"))?;
        let next = psql(root, NEXT_DB, &format!("SELECT count(*) FROM {table}"))?;
        ensure!(
            legacy == next,
            "`{table}` differs: {LEGACY_DB}={legacy}, {NEXT_DB}={next}"
        );
        println!("  {table}: {legacy} rows in both copies");
    }

    psql_exec(
        root,
        LEGACY_DB,
        "CREATE TABLE futago_env_probe (id integer)",
    )?;
    let isolation = (|| -> anyhow::Result<()> {
        psql_exec(root, LEGACY_DB, "INSERT INTO futago_env_probe VALUES (1)")?;
        let next_has = psql(
            root,
            NEXT_DB,
            "SELECT to_regclass('public.futago_env_probe') IS NOT NULL",
        )?;
        let template_has = psql(
            root,
            TEMPLATE_DB,
            "SELECT to_regclass('public.futago_env_probe') IS NOT NULL",
        )?;
        ensure!(next_has == "f", "the probe table leaked into `{NEXT_DB}`");
        ensure!(
            template_has == "f",
            "the probe table leaked into `{TEMPLATE_DB}`"
        );
        Ok(())
    })();
    let cleanup = psql_exec(root, LEGACY_DB, "DROP TABLE futago_env_probe");
    isolation?;
    cleanup?;

    println!(
        "Isolation OK: a write in `{LEGACY_DB}` is absent from `{NEXT_DB}` and `{TEMPLATE_DB}`."
    );
    Ok(())
}

fn ensure_template(root: &Path) -> anyhow::Result<()> {
    let refresh = flag_env("FUTAGO_ENV_REFRESH_TEMPLATE");
    let exists = database_exists(root, TEMPLATE_DB)?;
    if exists && !refresh {
        return Ok(());
    }
    if exists {
        psql_exec(
            root,
            "postgres",
            &format!("DROP DATABASE IF EXISTS {TEMPLATE_DB} WITH (FORCE)"),
        )?;
    }

    println!("Creating Postgres template database `{TEMPLATE_DB}` from `{SOURCE_DB}`...");
    psql_exec(root, "postgres", &format!("CREATE DATABASE {TEMPLATE_DB}"))?;
    let script = format!(
        "set -e; pg_dump -U \"$POSTGRES_USER\" --no-owner --no-privileges {SOURCE_DB} > /tmp/futago_template.sql; \
         psql -q -U \"$POSTGRES_USER\" -v ON_ERROR_STOP=1 -d {TEMPLATE_DB} -f /tmp/futago_template.sql > /dev/null; \
         rm -f /tmp/futago_template.sql"
    );
    let mut command = Command::new("docker");
    command
        .current_dir(root)
        .args(["compose", "exec", "-T", "postgres", "sh", "-c", &script]);
    run_output(
        &mut command,
        "dumping the seeded database into the template",
    )?;
    Ok(())
}

fn recreate_copies(root: &Path) -> anyhow::Result<Duration> {
    // `CREATE DATABASE ... TEMPLATE` refuses to run while another session uses the template.
    psql_exec(
        root,
        "postgres",
        &format!(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
             WHERE datname = '{TEMPLATE_DB}' AND pid <> pg_backend_pid()"
        ),
    )?;

    let start = Instant::now();
    for database in [LEGACY_DB, NEXT_DB] {
        psql_exec(
            root,
            "postgres",
            &format!("DROP DATABASE IF EXISTS {database} WITH (FORCE)"),
        )?;
    }
    for database in [LEGACY_DB, NEXT_DB] {
        psql_exec(
            root,
            "postgres",
            &format!("CREATE DATABASE {database} TEMPLATE {TEMPLATE_DB}"),
        )?;
    }
    Ok(start.elapsed())
}

fn report_copy_time(elapsed: Duration) {
    let seconds = elapsed.as_secs_f64();
    let verdict = if elapsed < COPY_BUDGET {
        "under 10 s"
    } else {
        "OVER 10 s"
    };
    println!(
        "Created `{LEGACY_DB}` and `{NEXT_DB}` from `{TEMPLATE_DB}` in {seconds:.2} s ({verdict})."
    );
}

fn write_legacy_env(root: &Path, database: &str, port: u16) -> anyhow::Result<PathBuf> {
    let source = root.join(LEGACY_DIRECTORY).join(".env");
    let input = fs::read_to_string(&source).with_context(|| {
        format!(
            "could not read {}; run scripts/setup-legacy.sh first",
            source.display()
        )
    })?;
    let mut output = set_env_line(&input, "APP_ENV", "futago-legacy");
    output = set_env_line(&output, "DB_DATABASE", database);
    output = set_env_line(&output, "APP_URL", &format!("http://127.0.0.1:{port}"));

    let path = root.join(LEGACY_DIRECTORY).join(".env.futago-legacy");
    fs::write(&path, output).with_context(|| format!("could not write {}", path.display()))?;
    Ok(path)
}

fn set_env_line(input: &str, key: &str, value: &str) -> String {
    let prefix = format!("{key}=");
    let mut found = false;
    let mut output = String::with_capacity(input.len() + value.len() + 1);
    for line in input.lines() {
        if line.starts_with(&prefix) {
            output.push_str(&prefix);
            output.push_str(value);
            output.push('\n');
            found = true;
        } else {
            output.push_str(line);
            output.push('\n');
        }
    }
    if !found {
        output.push_str(&prefix);
        output.push_str(value);
        output.push('\n');
    }
    output
}

fn read_identity_secret(root: &Path) -> anyhow::Result<String> {
    let path = root.join(LEGACY_DIRECTORY).join(".env");
    let input =
        fs::read_to_string(&path).with_context(|| format!("could not read {}", path.display()))?;
    input
        .lines()
        .find_map(|line| line.strip_prefix("FUTAGO_IDENTITY_SECRET="))
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .with_context(|| {
            format!(
                "FUTAGO_IDENTITY_SECRET is missing from {}; run scripts/setup-legacy.sh",
                path.display()
            )
        })
}

fn start_legacy(root: &Path, port: u16) -> anyhow::Result<()> {
    let app_dir = root.join(LEGACY_DIRECTORY);
    let metadata = fs::metadata(&app_dir)
        .with_context(|| format!("could not inspect {}", app_dir.display()))?;
    let image =
        env::var("FUTAGO_ENV_LEGACY_IMAGE").unwrap_or_else(|_| DEFAULT_LEGACY_IMAGE.to_owned());
    let network = env::var("FUTAGO_ENV_NETWORK").unwrap_or_else(|_| DEFAULT_NETWORK.to_owned());

    stop_legacy_container();

    let mut command = Command::new("docker");
    command.args([
        "run",
        "-d",
        "--rm",
        "--name",
        LEGACY_CONTAINER,
        "--network",
        &network,
        "-p",
        &format!("127.0.0.1:{port}:8000"),
        "--user",
        &format!("{}:{}", metadata.uid(), metadata.gid()),
        "-v",
        &format!("{}:/var/www/html", app_dir.display()),
        "-e",
        "APP_ENV=futago-legacy",
        "-e",
        "HOME=/tmp",
        &image,
    ]);
    let output = run_output(&mut command, "starting the disposable PHP container")?;
    let id = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let short = &id[..id.len().min(12)];
    println!(
        "PHP (legacy) container `{LEGACY_CONTAINER}` started on http://127.0.0.1:{port} ({short})."
    );
    Ok(())
}

fn start_next(root: &Path, database: &str, port: u16) -> anyhow::Result<(Child, PathBuf)> {
    let secret = read_identity_secret(root)?;
    let log_path = root.join(".futago/env/next.log");
    fs::create_dir_all(log_path.parent().context("log path has no parent")?)
        .context("could not create the .futago environment directory")?;
    let log = fs::File::create(&log_path)
        .with_context(|| format!("could not create {}", log_path.display()))?;
    let log_err = log
        .try_clone()
        .with_context(|| format!("could not duplicate {}", log_path.display()))?;

    let user = env::var("POSTGRES_USER").unwrap_or_else(|_| "pingcrm".to_owned());
    let password = env::var("POSTGRES_PASSWORD").unwrap_or_else(|_| "pingcrm".to_owned());
    let pg_port = port_env("FUTAGO_PG_PORT", 5432);
    let database_url = format!("postgres://{user}:{password}@127.0.0.1:{pg_port}/{database}");

    // Run from apps/next so the application loads its own `.env` (APP_KEY, etc.).
    let mut command = Command::new("cargo");
    command
        .current_dir(root.join("apps/next"))
        .args([
            "run",
            "--",
            "serve",
            "--host",
            "127.0.0.1",
            "--port",
            &port.to_string(),
        ])
        .env("APP_ENV", "local")
        .env("DATABASE_URL", &database_url)
        .env("SESSION_DRIVER", "memory")
        .env("FUTAGO_IDENTITY_SECRET", &secret)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err));
    command.process_group(0);
    let child = command
        .spawn()
        .context("could not start `cargo run` for apps/next")?;
    println!(
        "Laravel Rust (next) starting on http://127.0.0.1:{port} (pid {}); log: {}",
        child.id(),
        log_path.display()
    );
    Ok((child, log_path))
}

fn wait_for_http(
    name: &str,
    port: u16,
    path: &str,
    timeout: Duration,
    mut child: Option<&mut Child>,
    log_path: Option<&Path>,
) -> anyhow::Result<Duration> {
    let start = Instant::now();
    loop {
        // Check the child first: a stale listener could answer the probe while the new
        // process already failed to bind the port.
        if let Some(child) = child.as_deref_mut()
            && let Some(status) = child
                .try_wait()
                .context("could not poll the Laravel Rust process")?
        {
            let tail = log_path.map_or_else(String::new, read_tail);
            let signal = status.signal().map_or_else(
                || format!("code {}", status.code().unwrap_or(-1)),
                |signal| format!("signal {signal}"),
            );
            bail!("{name} exited ({signal}) before listening on 127.0.0.1:{port}.\n{tail}");
        }
        if http_status(port, path).is_some_and(|status| status < 500) {
            return Ok(start.elapsed());
        }
        if start.elapsed() >= timeout {
            let hint = log_path
                .map(|path| format!("; see {}", path.display()))
                .unwrap_or_default();
            bail!(
                "{name} did not listen on 127.0.0.1:{port} within {} s{hint}",
                timeout.as_secs()
            );
        }
        sleep(Duration::from_millis(200));
    }
}

fn http_status(port: u16, path: &str) -> Option<u16> {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_millis(300)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .ok()?;
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
    )
    .ok()?;
    let mut buffer = [0_u8; 128];
    let read = stream.read(&mut buffer).ok()?;
    let line = std::str::from_utf8(&buffer[..read]).ok()?.lines().next()?;
    let mut parts = line.split_whitespace();
    parts.next()?;
    parts.next()?.parse().ok()
}

fn read_tail(path: &Path) -> String {
    let Ok(mut file) = fs::File::open(path) else {
        return String::new();
    };
    let length = file.metadata().map_or(0, |metadata| metadata.len());
    let start = length.saturating_sub(4096);
    if start > 0 {
        let _ = file.seek(SeekFrom::Start(start));
    }
    let mut buffer = String::new();
    let _ = file.read_to_string(&mut buffer);
    format!("last lines of {}:\n{}", path.display(), buffer.trim_end())
}

fn write_env_config(root: &Path, legacy_port: u16, next_port: u16) -> anyhow::Result<PathBuf> {
    let source = config_path();
    let input = fs::read_to_string(&source)
        .with_context(|| format!("could not read proxy configuration at {}", source.display()))?;
    let mut document = input
        .parse::<DocumentMut>()
        .context("could not parse the proxy configuration for editing")?;
    document["upstreams"]["legacy"] = value(format!("http://127.0.0.1:{legacy_port}"));
    document["upstreams"]["next"] = value(format!("http://127.0.0.1:{next_port}"));
    let updated = document.to_string();
    futago_proxy::ProxyConfig::from_toml(&updated)
        .context("the generated proxy configuration is invalid")?;

    let path = root.join(".futago/env/futago.toml");
    fs::write(&path, updated).with_context(|| format!("could not write {}", path.display()))?;
    Ok(path)
}

fn save_state(root: &Path, state: &EnvState) -> anyhow::Result<()> {
    let path = root.join(STATE_FILE);
    let contents =
        serde_json::to_vec_pretty(state).context("could not serialize the environment state")?;
    fs::write(&path, contents).with_context(|| format!("could not write {}", path.display()))
}

/// Ports of the running disposable environment, if `futago env up` started one.
pub(crate) fn running_ports(root: &Path) -> Option<(u16, u16)> {
    load_state(root).map(|state| (state.legacy_port, state.next_port))
}

/// Recreates both copies from the template and restarts both applications, for a replayed write.
pub(crate) fn reset_for_replay(root: &Path) -> anyhow::Result<()> {
    let state = load_state(root).context("no disposable environment; run `futago env up` first")?;
    ensure_template(root)?;
    recreate_copies(root)?;
    stop_next(state.next_pid)?;
    restart_apps(root, state.legacy_port, state.next_port)
}

/// Rows of every application table of the template, the PHP copy and the Rust copy.
pub(crate) fn snapshot_databases(
    root: &Path,
) -> anyhow::Result<(serde_json::Value, serde_json::Value, serde_json::Value)> {
    Ok((
        snapshot_database(root, TEMPLATE_DB)?,
        snapshot_database(root, LEGACY_DB)?,
        snapshot_database(root, NEXT_DB)?,
    ))
}

fn snapshot_database(root: &Path, database: &str) -> anyhow::Result<serde_json::Value> {
    let tables = psql(
        root,
        database,
        "SELECT tablename FROM pg_tables WHERE schemaname = 'public' ORDER BY tablename",
    )?;
    let selects = tables
        .lines()
        .map(str::trim)
        .filter(|table| !table.is_empty() && !crate::rows::is_framework_table(table))
        .map(|table| {
            ensure!(
                table
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
                "unexpected table name `{table}` in `{database}`"
            );
            Ok(format!(
                "'{table}', (SELECT coalesce(json_agg(row_to_json(t)), '[]'::json) FROM {table} t)"
            ))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    if selects.is_empty() {
        return Ok(serde_json::Value::Object(serde_json::Map::new()));
    }
    let json = psql(
        root,
        database,
        &format!("SELECT json_build_object({})", selects.join(", ")),
    )?;
    serde_json::from_str(&json).with_context(|| format!("invalid row snapshot of `{database}`"))
}

fn load_state(root: &Path) -> Option<EnvState> {
    let contents = fs::read(root.join(STATE_FILE)).ok()?;
    serde_json::from_slice(&contents).ok()
}

fn stop_legacy_container() {
    let _ = Command::new("docker")
        .args(["rm", "-f", LEGACY_CONTAINER])
        .output();
}

fn stop_next(pid: u32) -> anyhow::Result<()> {
    let proc_dir = PathBuf::from(format!("/proc/{pid}"));
    if !proc_dir.exists() {
        return Ok(());
    }

    // Only signal a process that still looks like our `cargo run ... apps/next` group.
    let command = fs::read_to_string(proc_dir.join("comm")).unwrap_or_default();
    let args = fs::read(proc_dir.join("cmdline")).unwrap_or_default();
    let args = String::from_utf8_lossy(&args);
    let is_ours = matches!(command.trim(), "cargo" | "next") || args.contains("apps/next");
    if !is_ours {
        return Ok(());
    }

    let _ = Command::new("kill")
        .args(["-TERM", "--", &format!("-{pid}")])
        .status();
    let _ = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status();
    for _ in 0..20 {
        if !proc_dir.exists() {
            return Ok(());
        }
        sleep(Duration::from_millis(100));
    }
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .status();
    let _ = Command::new("kill")
        .args(["-KILL", &pid.to_string()])
        .status();
    Ok(())
}

fn database_exists(root: &Path, database: &str) -> anyhow::Result<bool> {
    Ok(psql(
        root,
        "postgres",
        &format!("SELECT 1 FROM pg_database WHERE datname = '{database}'"),
    )? == "1")
}

fn psql(root: &Path, database: &str, sql: &str) -> anyhow::Result<String> {
    let user = env::var("POSTGRES_USER").unwrap_or_else(|_| "pingcrm".to_owned());
    let mut command = Command::new("docker");
    command.current_dir(root).args([
        "compose",
        "exec",
        "-T",
        "postgres",
        "psql",
        "-U",
        &user,
        "-d",
        database,
        "-v",
        "ON_ERROR_STOP=1",
        "-tAc",
        sql,
    ]);
    let output = run_output(&mut command, &format!("psql against `{database}`"))?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn psql_exec(root: &Path, database: &str, sql: &str) -> anyhow::Result<()> {
    psql(root, database, sql).map(|_| ())
}

fn run_output(command: &mut Command, description: &str) -> anyhow::Result<Output> {
    let output = command
        .output()
        .with_context(|| format!("could not run {description}"))?;
    ensure!(
        output.status.success(),
        "{description} failed: {}",
        stderr(&output)
    );
    Ok(output)
}

fn stderr(output: &Output) -> String {
    let text = String::from_utf8_lossy(&output.stderr);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        "(no stderr)".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn port_env(key: &str, default: u16) -> u16 {
    env::var(key)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

fn flag_env(key: &str) -> bool {
    env::var(key).is_ok_and(|value| matches!(value.as_str(), "1" | "true" | "yes"))
}

#[cfg(test)]
mod tests {
    use super::set_env_line;

    #[test]
    fn rewrites_existing_keys_and_appends_missing_ones() {
        let input = "APP_ENV=local\nDB_DATABASE=pingcrm\n# keep this note\n";
        let updated = set_env_line(input, "DB_DATABASE", "pingcrm_legacy");
        assert!(updated.contains("DB_DATABASE=pingcrm_legacy"));
        assert!(updated.contains("APP_ENV=local"));
        assert!(updated.contains("# keep this note"));

        let updated = set_env_line(&updated, "APP_URL", "http://127.0.0.1:8001");
        assert!(updated.contains("APP_URL=http://127.0.0.1:8001"));
        assert!(!updated.contains("DB_DATABASE=pingcrm\n"));
    }
}
