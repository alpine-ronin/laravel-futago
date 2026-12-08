use std::{collections::HashSet, fs, path::Path, process::Command};

use anyhow::{Context, ensure};
use futago_proxy::{ProxyConfig, RouteMode, RoutePattern};
use serde::Deserialize;
use toml_edit::{ArrayOfTables, DocumentMut, Table, value};

use crate::{app::AppConfig, commands::mode_name};

#[derive(Debug, Deserialize)]
struct LaravelRoute {
    method: String,
    uri: String,
    domain: Option<String>,
}

impl LaravelRoute {
    fn pattern(&self) -> String {
        let path = if self.uri == "/" {
            "/".to_owned()
        } else {
            format!("/{}", self.uri.trim_start_matches('/'))
        };
        format!("{} {path}", self.method)
    }
}

pub(crate) fn run_sync(config_path: &Path, root: &Path) -> anyhow::Result<()> {
    let json = laravel_route_list(root)?;
    let patterns = patterns_from_route_list(&json)?;
    let input = fs::read_to_string(config_path)
        .with_context(|| format!("could not read config at {}", config_path.display()))?;
    let updated = sync_toml(&input, &patterns)?;
    crate::commands::write_config_atomically(config_path, updated.as_bytes())?;

    let config = ProxyConfig::from_toml(&updated)
        .with_context(|| format!("invalid config at {}", config_path.display()))?;
    let shadow = config
        .routes
        .iter()
        .filter(|route| route.mode == RouteMode::Shadow)
        .count();
    let rust = config
        .routes
        .iter()
        .filter(|route| route.mode == RouteMode::Rust)
        .count();
    println!(
        "Synced {} routes into {} ({shadow} shadow, {rust} rust, {} legacy).",
        patterns.len(),
        config_path.display(),
        patterns.len() - shadow - rust
    );
    Ok(())
}

fn patterns_from_route_list(json: &str) -> anyhow::Result<Vec<String>> {
    let routes: Vec<LaravelRoute> =
        serde_json::from_str(json).context("invalid `route:list --json` output")?;
    ensure!(!routes.is_empty(), "`route:list --json` returned no routes");

    let mut patterns = Vec::with_capacity(routes.len());
    let mut seen = HashSet::new();
    for route in routes {
        ensure!(
            route.domain.is_none(),
            "routes bound to a domain are not supported: `{} {}`",
            route.method,
            route.uri
        );
        let pattern = route.pattern();
        RoutePattern::parse(&pattern)
            .with_context(|| format!("Laravel reported an unsupported route `{pattern}`"))?;
        if seen.insert(pattern.clone()) {
            patterns.push(pattern);
        }
    }
    Ok(patterns)
}

fn sync_toml(input: &str, patterns: &[String]) -> anyhow::Result<String> {
    let config = ProxyConfig::from_toml(input).context("current configuration is invalid")?;
    let existing = config
        .routes
        .iter()
        .filter_map(|route| {
            RoutePattern::parse(&route.pattern)
                .ok()
                .map(|pattern| (pattern, route.mode, route.keep_legacy))
        })
        .collect::<Vec<_>>();

    let mut document = input
        .parse::<DocumentMut>()
        .context("could not parse Futago TOML for editing")?;
    let decor = document
        .get("routes")
        .and_then(toml_edit::Item::as_array_of_tables)
        .and_then(|tables| tables.iter().next())
        .map(|table| table.decor().clone());
    let mut tables = ArrayOfTables::new();
    for pattern in patterns {
        let candidate = RoutePattern::parse(pattern)
            .with_context(|| format!("invalid generated route pattern `{pattern}`"))?;
        let (mode, keep_legacy) = existing
            .iter()
            .find(|(previous, _, _)| previous.overlaps(&candidate))
            .map_or((RouteMode::Legacy, false), |(_, mode, keep)| (*mode, *keep));
        let mut table = Table::new();
        table["pattern"] = value(pattern);
        table["mode"] = value(mode_name(mode));
        if keep_legacy {
            table["keep_legacy"] = value(true);
        }
        tables.push(table);
    }

    let mut item = toml_edit::Item::ArrayOfTables(tables);
    if let (Some(decor), Some(first)) = (
        decor,
        item.as_array_of_tables_mut()
            .and_then(|tables| tables.get_mut(0)),
    ) {
        *first.decor_mut() = decor;
    }
    document["routes"] = item;

    let updated = document.to_string();
    ProxyConfig::from_toml(&updated).context("updated configuration failed validation")?;
    Ok(updated)
}

fn laravel_route_list(root: &Path) -> anyhow::Result<String> {
    let app = AppConfig::load()?;
    let output = if php_is_available() {
        Command::new("php")
            .current_dir(root.join(&app.legacy))
            .args(["artisan", "route:list", "--json"])
            .output()
    } else {
        let (program, arguments) = app
            .php_command
            .split_first()
            .context("php_command must name a program")?;
        Command::new(program)
            .current_dir(root)
            .args(arguments)
            .args(["artisan", "route:list", "--json"])
            .output()
    }
    .with_context(|| {
        format!(
            "could not run `php artisan route:list --json`; install PHP or make `{}` work",
            app.php_command.join(" ")
        )
    })?;

    ensure!(
        output.status.success(),
        "`php artisan route:list --json` failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    String::from_utf8(output.stdout).context("`route:list --json` output is not UTF-8")
}

fn php_is_available() -> bool {
    Command::new("php")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

#[cfg(test)]
mod tests {
    use super::{patterns_from_route_list, sync_toml};

    const ROUTE_LIST: &str = r#"[
        {"method": "GET|HEAD", "uri": "/", "name": "dashboard", "action": "DashboardController@index"},
        {"method": "GET|HEAD", "uri": "login", "name": "login", "action": "AuthController@create"},
        {"method": "POST", "uri": "login", "name": "login.store", "action": "AuthController@store"},
        {"method": "GET|HEAD", "uri": "contacts/{contact}/edit", "name": "contacts.edit", "action": "ContactsController@edit"},
        {"method": "PUT", "uri": "contacts/{contact}", "name": "contacts.update", "action": "ContactsController@update"},
        {"method": "GET|HEAD", "uri": "users/{user?}", "name": "users.show", "action": "UsersController@show"}
    ]"#;

    const CONFIG: &str = r#"[upstreams]
legacy = "http://127.0.0.1:8000"
next = "http://127.0.0.1:8080"

# route modes below
[[routes]]
pattern = "GET /"
mode = "shadow"

[[routes]]
pattern = "GET /login"
mode = "shadow"

[[routes]]
pattern = "GET /stale"
mode = "rust"
"#;

    #[test]
    fn builds_laravel_patterns_with_method_lists_and_bindings() {
        let patterns = patterns_from_route_list(ROUTE_LIST).expect("valid route list");

        assert_eq!(
            patterns,
            [
                "GET|HEAD /",
                "GET|HEAD /login",
                "POST /login",
                "GET|HEAD /contacts/{contact}/edit",
                "PUT /contacts/{contact}",
                "GET|HEAD /users/{user?}",
            ]
        );
    }

    #[test]
    fn sync_keeps_modes_for_equivalent_patterns_and_drops_stale_routes() {
        let patterns = patterns_from_route_list(ROUTE_LIST).expect("valid route list");
        let updated = sync_toml(CONFIG, &patterns).expect("valid sync");
        let config = futago_proxy::ProxyConfig::from_toml(&updated).expect("updated config");

        assert!(updated.contains("# route modes below"));
        assert!(!updated.contains("/stale"));
        let mode = |pattern: &str| {
            config
                .routes
                .iter()
                .find(|route| route.pattern == pattern)
                .map(|route| route.mode)
        };
        assert_eq!(mode("GET|HEAD /"), Some(futago_proxy::RouteMode::Shadow));
        assert_eq!(
            mode("GET|HEAD /login"),
            Some(futago_proxy::RouteMode::Shadow)
        );
        assert_eq!(mode("POST /login"), Some(futago_proxy::RouteMode::Legacy));
        assert_eq!(
            mode("PUT /contacts/{contact}"),
            Some(futago_proxy::RouteMode::Legacy)
        );
    }

    #[test]
    fn sync_keeps_keep_legacy_marker() {
        let input = format!(
            "{CONFIG}\n[[routes]]\npattern = \"POST /login\"\nmode = \"legacy\"\nkeep_legacy = true\n"
        );
        let patterns = patterns_from_route_list(ROUTE_LIST).expect("valid route list");
        let updated = sync_toml(&input, &patterns).expect("valid sync");
        let config = futago_proxy::ProxyConfig::from_toml(&updated).expect("updated config");
        let keep = |pattern: &str| {
            config
                .routes
                .iter()
                .find(|route| route.pattern == pattern)
                .map(|route| route.keep_legacy)
        };

        assert_eq!(keep("POST /login"), Some(true));
        assert_eq!(keep("GET|HEAD /login"), Some(false));
    }

    #[test]
    fn rejects_invalid_route_lists() {
        assert!(patterns_from_route_list("[]").is_err());
        assert!(patterns_from_route_list("{}").is_err());
        assert!(patterns_from_route_list(r#"[{"method": "GET", "uri": "x?y"}]"#).is_err());
        assert!(
            patterns_from_route_list(r#"[{"method": "GET", "uri": "x", "domain": "example.com"}]"#)
                .is_err()
        );
    }
}
