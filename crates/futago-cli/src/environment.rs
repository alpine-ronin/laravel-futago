use std::{
    env, fs,
    io::{Read, Seek, SeekFrom, Write},
    net::{SocketAddr, TcpStream},
    os::unix::{fs::MetadataExt, process::ExitStatusExt},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use anyhow::{Context, bail, ensure};
use serde::{Deserialize, Serialize};
use toml_edit::{DocumentMut, value};

use crate::{app::AppConfig, commands::config_path};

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
    /// Write the Rust app's `.env.testing` and `tests/php/schema.sql` from the config.
    Testing,
}

/// Runs one `futago env` action from the repository root.
pub(crate) fn run(action: EnvAction, root: &Path) -> anyhow::Result<()> {
    let app = AppConfig::load()?;
    match action {
        EnvAction::Up => up(root, &app),
        EnvAction::Reset => reset(root, &app),
        EnvAction::Down => down(root, &app),
        EnvAction::Check => check(root, &app),
        EnvAction::Testing => write_testing_setup(root, &app, &root.join(&app.next)),
    }
}

/// What `cargo test` in the Rust app needs without `futago port`: `.env.testing` naming the test
/// database (laravel-rust reads it under `for_testing`), and the PHP database's schema, which
/// the tests load with `futago_laravel::legacy_schema` instead of creating their own tables.
/// `next` is where they go: the app, or a scratch folder for `futago port --dry-run`.
pub(crate) fn write_testing_setup(root: &Path, app: &AppConfig, next: &Path) -> anyhow::Result<()> {
    let url = crate::port::test_database_url(root, app)?;
    fs::create_dir_all(next).with_context(|| format!("could not create {}", next.display()))?;
    let env_path = next.join(".env.testing");
    fs::write(
        &env_path,
        format!("DATABASE_URL={url}\nFUTAGO_TEST_DATABASE_URL={url}\n"),
    )
    .with_context(|| format!("could not write {}", env_path.display()))?;

    let user = env::var("POSTGRES_USER").unwrap_or_else(|_| "pingcrm".to_owned());
    let mut command = Command::new("docker");
    command.current_dir(root).args([
        "compose",
        "exec",
        "-T",
        "postgres",
        "pg_dump",
        "-U",
        &user,
        "--no-owner",
        "--no-privileges",
        "--schema-only",
        // laravel-rust keeps its own `migrations` table in the test database.
        "--exclude-table=public.migrations",
        "--exclude-table=public.migrations_id_seq",
        &app.database,
    ]);
    let output = run_output(&mut command, &format!("pg_dump of `{}`", app.database))?;
    let schema_path = next.join("tests/php/schema.sql");
    if let Some(parent) = schema_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("could not create {}", parent.display()))?;
    }
    fs::write(
        &schema_path,
        clean_schema_dump(&String::from_utf8_lossy(&output.stdout)),
    )
    .with_context(|| format!("could not write {}", schema_path.display()))?;
    println!(
        "Wrote {} (test database) and {} (schema of `{}`)",
        env_path.display(),
        schema_path.display(),
        app.database
    );
    Ok(())
}

/// The statements of a `pg_dump --schema-only`, without what would outlive the load on the
/// test's connection: `SET`, the empty `search_path` and psql's `\restrict` lines. Every name
/// in the dump is qualified with its schema.
fn clean_schema_dump(dump: &str) -> String {
    let mut cleaned = String::new();
    let mut blank = true;
    for line in dump.lines() {
        let skipped = line.starts_with("--")
            || line.starts_with('\\')
            || line.starts_with("SET ")
            || line.starts_with("SELECT pg_catalog.set_config(");
        if skipped {
            continue;
        }
        if line.trim().is_empty() {
            if !blank {
                cleaned.push('\n');
            }
            blank = true;
            continue;
        }
        cleaned.push_str(line);
        cleaned.push('\n');
        blank = false;
    }
    cleaned.trim_end().to_owned() + "\n"
}

#[derive(Debug, Serialize, Deserialize)]
struct EnvState {
    legacy_port: u16,
    next_port: u16,
    next_pid: u32,
}

fn up(root: &Path, app: &AppConfig) -> anyhow::Result<()> {
    // Before anything stops or copies: the Rust app starts with `cargo run`.
    cargo_program()?;
    fs::create_dir_all(root.join(".futago/env"))
        .context("could not create the .futago environment directory")?;

    stop_legacy_container();
    if let Some(state) = load_state(root) {
        stop_next(app, state.next_pid)?;
    }

    start_postgres(root)?;
    ensure_template(root, app)?;
    let elapsed = recreate_copies(root, app)?;
    report_copy_time(app, elapsed);

    let legacy_port = port_env("FUTAGO_ENV_LEGACY_PORT", DEFAULT_LEGACY_PORT);
    let next_port = port_env("FUTAGO_ENV_NEXT_PORT", DEFAULT_NEXT_PORT);
    ensure!(
        legacy_port != next_port,
        "FUTAGO_ENV_LEGACY_PORT and FUTAGO_ENV_NEXT_PORT must differ"
    );

    restart_apps(root, app, legacy_port, next_port)?;
    let proxy_config = write_env_config(root, legacy_port, next_port)?;

    println!("\nDisposable environment ready:");
    println!(
        "  PHP:   http://127.0.0.1:{legacy_port}  (database {})",
        app.legacy_database()
    );
    println!(
        "  Rust:  http://127.0.0.1:{next_port}  (database {})",
        app.next_database()
    );
    println!(
        "  Proxy: FUTAGO_CONFIG={} cargo run -p futago-proxy",
        proxy_config.display()
    );
    println!("  Stop:  cargo run -p futago-cli -- env down");
    Ok(())
}

fn reset(root: &Path, app: &AppConfig) -> anyhow::Result<()> {
    ensure_template(root, app)?;
    let elapsed = recreate_copies(root, app)?;
    report_copy_time(app, elapsed);

    // Dropping a database terminates its connections; restart the applications so their
    // pools do not serve a stale connection on the first request after the reset.
    if let Some(state) = load_state(root) {
        stop_next(app, state.next_pid)?;
        restart_apps(root, app, state.legacy_port, state.next_port)?;
        println!("Restarted both applications on the fresh copies.");
    }
    Ok(())
}

fn restart_apps(
    root: &Path,
    app: &AppConfig,
    legacy_port: u16,
    next_port: u16,
) -> anyhow::Result<()> {
    ensure_port_free("Laravel Rust (next)", next_port)?;
    restart_legacy(root, app, legacy_port)?;

    let (mut child, log_path) = start_next(root, app, next_port)?;
    let next_pid = child.id();
    let next_ready = match wait_for_http(
        "Laravel Rust (next)",
        next_port,
        "/",
        Duration::from_secs(300),
        Some(&mut child),
        Some(&log_path),
    ) {
        Ok(elapsed) => elapsed,
        Err(error) => {
            // No state is saved for a failed start: stop its group now, or it keeps the port and
            // the next `env up` refuses it.
            if let Err(stop_error) = stop_next(app, next_pid) {
                return Err(error.context(stop_error));
            }
            return Err(error);
        }
    };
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

fn restart_legacy(root: &Path, app: &AppConfig, legacy_port: u16) -> anyhow::Result<()> {
    write_legacy_env(root, app, legacy_port)?;
    stop_legacy_container();
    ensure_port_free("PHP (legacy)", legacy_port)?;
    start_legacy(root, app, legacy_port)?;
    let legacy_ready = wait_for_http(
        "PHP (legacy)",
        legacy_port,
        &app.ready_path,
        Duration::from_secs(30),
        None,
        None,
    )?;
    println!("PHP ready in {:.2} s.", legacy_ready.as_secs_f64());
    Ok(())
}

fn down(root: &Path, app: &AppConfig) -> anyhow::Result<()> {
    stop_legacy_container();
    if let Some(state) = load_state(root) {
        stop_next(app, state.next_pid)?;
    }
    let state_path = root.join(STATE_FILE);
    if state_path.exists() {
        fs::remove_file(&state_path)
            .with_context(|| format!("could not remove {}", state_path.display()))?;
    }
    println!("Disposable environment stopped.");
    Ok(())
}

fn check(root: &Path, app: &AppConfig) -> anyhow::Result<()> {
    let (legacy_db, next_db, template_db) = (
        app.legacy_database(),
        app.next_database(),
        app.template_database(),
    );
    for database in [&legacy_db, &next_db, &template_db] {
        ensure!(
            database_exists(root, database)?,
            "database `{database}` does not exist; run `futago env up` first"
        );
    }

    println!("Comparing seeded tables:");
    for table in &app.check_tables {
        let legacy = psql(root, &legacy_db, &format!("SELECT count(*) FROM {table}"))?;
        let next = psql(root, &next_db, &format!("SELECT count(*) FROM {table}"))?;
        ensure!(
            legacy == next,
            "`{table}` differs: {legacy_db}={legacy}, {next_db}={next}"
        );
        println!("  {table}: {legacy} rows in both copies");
    }

    psql_exec(
        root,
        &legacy_db,
        "CREATE TABLE futago_env_probe (id integer)",
    )?;
    let isolation = (|| -> anyhow::Result<()> {
        psql_exec(root, &legacy_db, "INSERT INTO futago_env_probe VALUES (1)")?;
        let next_has = psql(
            root,
            &next_db,
            "SELECT to_regclass('public.futago_env_probe') IS NOT NULL",
        )?;
        let template_has = psql(
            root,
            &template_db,
            "SELECT to_regclass('public.futago_env_probe') IS NOT NULL",
        )?;
        ensure!(next_has == "f", "the probe table leaked into `{next_db}`");
        ensure!(
            template_has == "f",
            "the probe table leaked into `{template_db}`"
        );
        Ok(())
    })();
    let cleanup = psql_exec(root, &legacy_db, "DROP TABLE futago_env_probe");
    isolation?;
    cleanup?;

    println!(
        "Isolation OK: a write in `{legacy_db}` is absent from `{next_db}` and `{template_db}`."
    );
    Ok(())
}

/// Starts the compose `postgres` service and waits for its health check: after a host restart
/// the volume is there but the service is stopped.
fn start_postgres(root: &Path) -> anyhow::Result<()> {
    let mut command = Command::new("docker");
    command
        .current_dir(root)
        .args(["compose", "up", "-d", "--wait", "postgres"]);
    run_output(&mut command, "starting the compose `postgres` service").map(|_| ())
}

/// Refuses a port that already answers: a stale server would pass the readiness probe in place
/// of the app about to start.
fn ensure_port_free(name: &str, port: u16) -> anyhow::Result<()> {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    ensure!(
        TcpStream::connect_timeout(&address, Duration::from_millis(300)).is_err(),
        "port {port} already answers on 127.0.0.1 before {name} starts; stop the process holding it \
         (`ss -ltnp 'sport = :{port}'` names it) or choose another port"
    );
    Ok(())
}

fn ensure_template(root: &Path, app: &AppConfig) -> anyhow::Result<()> {
    let template = app.template_database();
    let source = &app.database;
    let refresh = flag_env("FUTAGO_ENV_REFRESH_TEMPLATE");
    let exists = database_exists(root, &template)?;
    if exists && !refresh {
        return Ok(());
    }
    if exists {
        psql_exec(
            root,
            "postgres",
            &format!("DROP DATABASE IF EXISTS {template} WITH (FORCE)"),
        )?;
    }

    println!("Creating Postgres template database `{template}` from `{source}`...");
    psql_exec(root, "postgres", &format!("CREATE DATABASE {template}"))?;
    let script = format!(
        "set -e; pg_dump -U \"$POSTGRES_USER\" --no-owner --no-privileges {source} > /tmp/futago_template.sql; \
         psql -q -U \"$POSTGRES_USER\" -v ON_ERROR_STOP=1 -d {template} -f /tmp/futago_template.sql > /dev/null; \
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

fn recreate_copies(root: &Path, app: &AppConfig) -> anyhow::Result<Duration> {
    recreate_databases(root, app, &[app.legacy_database(), app.next_database()])
}

fn recreate_databases(root: &Path, app: &AppConfig, copies: &[String]) -> anyhow::Result<Duration> {
    let template = app.template_database();
    // `CREATE DATABASE ... TEMPLATE` refuses to run while another session uses the template.
    psql_exec(
        root,
        "postgres",
        &format!(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
             WHERE datname = '{template}' AND pid <> pg_backend_pid()"
        ),
    )?;

    let start = Instant::now();
    for database in copies {
        psql_exec(
            root,
            "postgres",
            &format!("DROP DATABASE IF EXISTS {database} WITH (FORCE)"),
        )?;
    }
    for database in copies {
        psql_exec(
            root,
            "postgres",
            &format!("CREATE DATABASE {database} TEMPLATE {template}"),
        )?;
    }
    Ok(start.elapsed())
}

fn report_copy_time(app: &AppConfig, elapsed: Duration) {
    let seconds = elapsed.as_secs_f64();
    let verdict = if elapsed < COPY_BUDGET {
        "under 10 s"
    } else {
        "OVER 10 s"
    };
    println!(
        "Created `{}` and `{}` from `{}` in {seconds:.2} s ({verdict}).",
        app.legacy_database(),
        app.next_database(),
        app.template_database()
    );
}

fn write_legacy_env(root: &Path, app: &AppConfig, port: u16) -> anyhow::Result<PathBuf> {
    let source = root.join(&app.legacy).join(".env");
    let input = fs::read_to_string(&source).with_context(|| {
        format!(
            "could not read {}; run the app's setup script first",
            source.display()
        )
    })?;
    let output = legacy_env(&input, &app.legacy_database(), port);

    let path = root.join(&app.legacy).join(".env.futago-legacy");
    fs::write(&path, output).with_context(|| format!("could not write {}", path.display()))?;
    Ok(path)
}

/// Compared like production: with `APP_DEBUG=true`, Laravel adds the exception class, file,
/// line and trace to every error it renders, which no port reproduces.
fn legacy_env(input: &str, database: &str, port: u16) -> String {
    let mut output = set_env_line(input, "APP_ENV", "futago-legacy");
    output = set_env_line(&output, "APP_DEBUG", "false");
    output = set_env_line(&output, "DB_DATABASE", database);
    set_env_line(&output, "APP_URL", &format!("http://127.0.0.1:{port}"))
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

fn read_identity_secret(root: &Path, app: &AppConfig) -> anyhow::Result<String> {
    let path = root.join(&app.legacy).join(".env");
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

fn start_legacy(root: &Path, app: &AppConfig, port: u16) -> anyhow::Result<()> {
    let app_dir = root.join(&app.legacy);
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

fn start_next(root: &Path, app: &AppConfig, port: u16) -> anyhow::Result<(Child, PathBuf)> {
    let secret = if app.identity {
        Some(read_identity_secret(root, app)?)
    } else {
        None
    };
    let database = app.next_database();
    let log_path = root.join(".futago/env/next.log");
    fs::create_dir_all(log_path.parent().context("log path has no parent")?)
        .context("could not create the .futago environment directory")?;
    let log = fs::File::create(&log_path)
        .with_context(|| format!("could not create {}", log_path.display()))?;
    let log_err = log
        .try_clone()
        .with_context(|| format!("could not duplicate {}", log_path.display()))?;

    let database_url = postgres_url(&database);

    // Run from the app directory so it loads its own `.env` (APP_KEY, etc.); the PHP app's
    // session settings come from `[app] legacy`, not the `../legacy` default. `setsid` puts the
    // server in its own session and process group: it outlives the caller's terminal or pipe, and
    // `stop_next` kills the group, the `serve` child of `cargo run` included.
    let mut command = Command::new("setsid");
    command
        .current_dir(root.join(&app.next))
        .arg(cargo_program()?)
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
        .env("FUTAGO_LEGACY_ENV", root.join(&app.legacy).join(".env"))
        .env(
            "FUTAGO_LEGACY_STORAGE",
            root.join(&app.legacy).join("storage"),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err));
    if let Some(secret) = &secret {
        command.env("FUTAGO_IDENTITY_SECRET", secret);
    }
    let child = command
        .spawn()
        .with_context(|| format!("could not start `cargo run` for {}", app.next.display()))?;
    println!(
        "Laravel Rust (next) starting on http://127.0.0.1:{port} (pid {}); log: {}",
        child.id(),
        log_path.display()
    );
    Ok((child, log_path))
}

/// The URL of `database` on the compose PostgreSQL, with its configured user and port.
pub(crate) fn postgres_url(database: &str) -> String {
    let user = env::var("POSTGRES_USER").unwrap_or_else(|_| "pingcrm".to_owned());
    let password = env::var("POSTGRES_PASSWORD").unwrap_or_else(|_| "pingcrm".to_owned());
    let pg_port = port_env("FUTAGO_PG_PORT", 5432);
    format!("postgres://{user}:{password}@127.0.0.1:{pg_port}/{database}")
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
    let app = AppConfig::load()?;
    let state = load_state(root).context("no disposable environment; run `futago env up` first")?;
    ensure_template(root, &app)?;
    recreate_copies(root, &app)?;
    stop_next(&app, state.next_pid)?;
    restart_apps(root, &app, state.legacy_port, state.next_port)
}

/// Recreates the PHP copy from the template and restarts the PHP app, for a stored PHP answer
/// to a write. The Rust app and its copy are left alone.
pub(crate) fn reset_legacy_for_answers(root: &Path) -> anyhow::Result<()> {
    let app = AppConfig::load()?;
    let state = load_state(root).context("no disposable environment; run `futago env up` first")?;
    ensure_template(root, &app)?;
    recreate_databases(root, &app, &[app.legacy_database()])?;
    restart_legacy(root, &app, state.legacy_port)
}

/// Rows of every application table of the template and of the PHP copy.
pub(crate) fn snapshot_legacy(
    root: &Path,
) -> anyhow::Result<(serde_json::Value, serde_json::Value)> {
    let app = AppConfig::load()?;
    Ok((
        snapshot_database(root, &app.template_database())?,
        snapshot_database(root, &app.legacy_database())?,
    ))
}

/// Rows of every application table of the template, the PHP copy and the Rust copy.
pub(crate) fn snapshot_databases(
    root: &Path,
) -> anyhow::Result<(serde_json::Value, serde_json::Value, serde_json::Value)> {
    let app = AppConfig::load()?;
    Ok((
        snapshot_database(root, &app.template_database())?,
        snapshot_database(root, &app.legacy_database())?,
        snapshot_database(root, &app.next_database())?,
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

/// The cargo to run the Rust app and its checks with: rustup's proxy, which reads the toolchain
/// file, even when `~/.cargo/bin` is not on `PATH` (a background or non-login shell); then the
/// cargo running Futago; then `cargo` from `PATH`. Fails naming `cargo` when there is none, rather
/// than leaving a later command to fail with a bare "No such file".
pub(crate) fn cargo_program() -> anyhow::Result<PathBuf> {
    let cargo_home = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".cargo")));
    find_cargo(
        cargo_home.as_deref(),
        env::var_os("CARGO").as_deref(),
        env::var_os("PATH").as_deref(),
    )
}

fn find_cargo(
    cargo_home: Option<&Path>,
    cargo: Option<&std::ffi::OsStr>,
    path: Option<&std::ffi::OsStr>,
) -> anyhow::Result<PathBuf> {
    cargo_home
        .map(|home| home.join("bin/cargo"))
        .into_iter()
        .chain(cargo.map(PathBuf::from))
        .chain(path.into_iter().flat_map(|path| {
            env::split_paths(path)
                .map(|directory| directory.join("cargo"))
                .collect::<Vec<_>>()
        }))
        .find(|candidate| candidate.is_file())
        .context(
            "`cargo` not found: not in $CARGO_HOME/bin or ~/.cargo/bin, not in $CARGO, not on PATH; install Rust with rustup or add `~/.cargo/bin` to PATH",
        )
}

/// Runs `php artisan <arguments>` in the environment's PHP container when it serves this app, so
/// replay asks the app and database copy it compares; otherwise on the host or through `php_command`.
pub(crate) fn legacy_artisan(
    root: &Path,
    app: &AppConfig,
    arguments: &[&str],
) -> anyhow::Result<Output> {
    if !legacy_container_serves(&root.join(&app.legacy)) {
        return app.artisan(root, arguments);
    }
    Command::new("docker")
        .args([
            "exec",
            "-w",
            "/var/www/html",
            LEGACY_CONTAINER,
            "php",
            "artisan",
        ])
        .args(arguments)
        .output()
        .with_context(|| format!("could not run `php artisan` in `{LEGACY_CONTAINER}`"))
}

fn legacy_container_serves(app_dir: &Path) -> bool {
    let Ok(output) = Command::new("docker")
        .args([
            "inspect",
            "-f",
            "{{.State.Running}} {{range .Mounts}}{{if eq .Destination \"/var/www/html\"}}{{.Source}}{{end}}{{end}}",
            LEGACY_CONTAINER,
        ])
        .output()
    else {
        return false;
    };
    let inspected = String::from_utf8_lossy(&output.stdout);
    let Some(source) = inspected.trim().strip_prefix("true ") else {
        return false;
    };
    match (fs::canonicalize(source), fs::canonicalize(app_dir)) {
        (Ok(source), Ok(app_dir)) => source == app_dir,
        _ => false,
    }
}

fn stop_legacy_container() {
    let _ = Command::new("docker")
        .args(["rm", "-f", LEGACY_CONTAINER])
        .output();
}

/// Stops the server's process group (its session, started by `setsid`), `cargo run` and the
/// `serve` child alike, even when `cargo` already exited and left the child behind.
fn stop_next(app: &AppConfig, group: u32) -> anyhow::Result<()> {
    // Only signal a group that still holds our `cargo run` or the Rust app's binary: the id
    // may have been reused since the state file was written.
    if !group_members(group)
        .into_iter()
        .any(|pid| is_next_process(app, pid))
    {
        return Ok(());
    }
    for signal in ["-TERM", "-KILL"] {
        let _ = Command::new("kill")
            .args([signal, "--", &format!("-{group}")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        for _ in 0..50 {
            if group_members(group).is_empty() {
                return Ok(());
            }
            sleep(Duration::from_millis(100));
        }
    }
    bail!("the Laravel Rust process group {group} survived SIGKILL")
}

/// Live processes (zombies left out) whose process group is `group`.
fn group_members(group: u32) -> Vec<u32> {
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| {
            fs::read_to_string(format!("/proc/{pid}/stat"))
                .ok()
                .and_then(|stat| process_group_of(&stat))
                .is_some_and(|(state, pgrp)| pgrp == group && state != 'Z')
        })
        .collect()
}

/// The state and process group of a `/proc/<pid>/stat` line: the fields after the command name,
/// which can itself hold spaces and parentheses.
fn process_group_of(stat: &str) -> Option<(char, u32)> {
    let mut fields = stat.get(stat.rfind(')')? + 1..)?.split_whitespace();
    let state = fields.next()?.chars().next()?;
    fields.next()?;
    Some((state, fields.next()?.parse().ok()?))
}

fn is_next_process(app: &AppConfig, pid: u32) -> bool {
    let command = fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
    let command = command.trim();
    let args = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let args = String::from_utf8_lossy(&args);
    let binary = app
        .next
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    command == "cargo"
        || (!command.is_empty() && !binary.is_empty() && binary.starts_with(command))
        || args.contains(app.next.to_string_lossy().as_ref())
}

pub(crate) fn database_exists(root: &Path, database: &str) -> anyhow::Result<bool> {
    Ok(psql(
        root,
        "postgres",
        &format!("SELECT 1 FROM pg_database WHERE datname = '{database}'"),
    )? == "1")
}

/// `table.column` of the seeded rows with the given ids, read from the source database. The caller
/// validates the names (`[app] route_keys`); ids are numbers. A table keyed by a UUID or ULID has
/// no row `1`: there an id is the row's rank in primary-key order (`1` is the first row).
pub(crate) fn seeded_column(
    root: &Path,
    app: &AppConfig,
    table: &str,
    column: &str,
    ids: &[u64],
) -> anyhow::Result<std::collections::BTreeMap<u64, String>> {
    let ids = ids
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let key_type = psql(
        root,
        &app.database,
        &format!(
            "SELECT data_type FROM information_schema.columns \
             WHERE table_schema = current_schema() AND table_name = '{table}' AND column_name = 'id'"
        ),
    )?;
    let output = psql(
        root,
        &app.database,
        &seeded_column_sql(table, column, &ids, &key_type),
    )?;
    Ok(output
        .lines()
        .filter_map(|line| {
            let (id, value) = line.split_once('|')?;
            Some((id.parse().ok()?, value.to_owned()))
        })
        .collect())
}

fn seeded_column_sql(table: &str, column: &str, ids: &str, key_type: &str) -> String {
    if matches!(key_type, "integer" | "bigint" | "smallint") {
        format!("SELECT id, {column} FROM {table} WHERE id IN ({ids})")
    } else {
        format!(
            "SELECT seeded_rank, {column} FROM (SELECT row_number() OVER (ORDER BY id) AS seeded_rank, {column} \
             FROM {table}) ranked WHERE seeded_rank IN ({ids})"
        )
    }
}

/// Lowest id of a `table` row whose `parent_column` holds `parent_id`.
pub(crate) fn first_child(
    root: &Path,
    app: &AppConfig,
    table: &str,
    parent_column: &str,
    parent_id: u64,
) -> anyhow::Result<Option<u64>> {
    let output = psql(
        root,
        &app.database,
        &format!("SELECT min(id) FROM {table} WHERE {parent_column} = {parent_id}"),
    )?;
    Ok(output.trim().parse().ok())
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
    use super::{
        clean_schema_dump, find_cargo, legacy_env, process_group_of, seeded_column_sql,
        set_env_line,
    };

    #[test]
    fn seeded_rows_of_a_string_keyed_table_are_ranked_by_primary_key() {
        assert_eq!(
            seeded_column_sql("articles", "slug", "1, 2", "bigint"),
            "SELECT id, slug FROM articles WHERE id IN (1, 2)"
        );
        let sql = seeded_column_sql("songs", "id", "1, 2", "character varying");
        assert!(
            sql.contains("row_number() OVER (ORDER BY id) AS seeded_rank"),
            "{sql}"
        );
        assert!(sql.ends_with("WHERE seeded_rank IN (1, 2)"), "{sql}");
    }

    #[test]
    fn finds_cargo_off_path_or_names_it_when_missing() {
        let directory = std::env::temp_dir().join(format!("futago-cargo-{}", std::process::id()));
        let bin = directory.join("home/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let empty_path = std::ffi::OsString::from(directory.as_os_str());

        let error = find_cargo(Some(&directory.join("home")), None, Some(&empty_path)).unwrap_err();
        assert!(
            error.to_string().starts_with("`cargo` not found"),
            "{error}"
        );
        assert!(find_cargo(None, None, None).is_err());

        std::fs::write(bin.join("cargo"), "").unwrap();
        assert_eq!(
            find_cargo(Some(&directory.join("home")), None, None).unwrap(),
            bin.join("cargo")
        );
        let on_path = std::ffi::OsString::from(bin.as_os_str());
        assert_eq!(
            find_cargo(None, None, Some(&on_path)).unwrap(),
            bin.join("cargo")
        );
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn keeps_only_the_statements_of_a_schema_dump() {
        let dump = "--\n-- PostgreSQL database dump\n--\n\n\\restrict abc\n\nSET statement_timeout = 0;\nSELECT pg_catalog.set_config('search_path', '', false);\n\nCREATE TABLE public.users (\n    id bigint NOT NULL\n);\n\n\n-- Name: users_id_seq\nCREATE SEQUENCE public.users_id_seq;\n\n\\unrestrict abc\n\n";
        assert_eq!(
            clean_schema_dump(dump),
            "CREATE TABLE public.users (\n    id bigint NOT NULL\n);\n\nCREATE SEQUENCE public.users_id_seq;\n"
        );
    }

    #[test]
    fn reads_the_state_and_group_of_a_proc_stat_line() {
        let stat = "4242 (realworld (next)) S 1 4200 4200 0 -1 4194560 0 0";
        assert_eq!(process_group_of(stat), Some(('S', 4200)));
        assert_eq!(process_group_of("4242 (cargo) Z 1"), None);
    }

    #[test]
    fn legacy_env_turns_debug_off() {
        let input = "APP_ENV=local\nAPP_DEBUG=true\nDB_DATABASE=realworld\n";
        let updated = legacy_env(input, "realworld_legacy", 8001);
        assert!(updated.contains("APP_DEBUG=false\n"));
        assert!(!updated.contains("APP_DEBUG=true"));
        assert!(updated.contains("APP_ENV=futago-legacy\n"));
        assert!(updated.contains("DB_DATABASE=realworld_legacy\n"));
        assert!(updated.contains("APP_URL=http://127.0.0.1:8001\n"));
    }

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
