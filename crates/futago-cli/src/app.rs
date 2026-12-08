//! The application pair a Futago configuration migrates, read from its `[app]` table.
//!
//! Every field defaults to Ping CRM's layout, so a configuration without `[app]` keeps working.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, ensure};
use serde::Deserialize;

/// Where the PHP and Laravel Rust applications live and how the environment runs them.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct AppConfig {
    /// PHP application directory, relative to the repository root.
    pub(crate) legacy: PathBuf,
    /// Laravel Rust application directory, relative to the repository root.
    pub(crate) next: PathBuf,
    /// Seeded source database; the environment copies it to `<database>_template`,
    /// `<database>_legacy` and `<database>_next`.
    pub(crate) database: String,
    /// Path probed on the PHP application to know it is ready.
    pub(crate) ready_path: String,
    /// Tables whose row counts `futago env check` compares between the copies.
    pub(crate) check_tables: Vec<String>,
    /// Whether the PHP `.env` must hold `FUTAGO_IDENTITY_SECRET` (session apps behind the proxy).
    pub(crate) identity: bool,
    /// Command that runs PHP in the application directory when `php` is not on the host.
    pub(crate) php_command: Vec<String>,
    /// Default corpus directory of `futago corpus`, `replay` and `score`.
    pub(crate) corpus: PathBuf,
    /// Whether GET routes render Inertia pages; `false` for JSON APIs, whose port has no frontend page.
    pub(crate) inertia: bool,
    /// Route file a port edits, relative to `next`.
    pub(crate) routes_file: PathBuf,
    /// Handler names allowed besides the resource actions, such as the PHP controller's own `feed` or `login`.
    pub(crate) handler_actions: Vec<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            legacy: PathBuf::from("apps/legacy"),
            next: PathBuf::from("apps/next"),
            database: "pingcrm".to_owned(),
            ready_path: "/login".to_owned(),
            check_tables: ["users", "contacts", "organizations", "accounts"]
                .map(str::to_owned)
                .to_vec(),
            identity: true,
            php_command: ["docker", "compose", "exec", "-T", "legacy", "php"]
                .map(str::to_owned)
                .to_vec(),
            corpus: PathBuf::from(".futago/corpus"),
            inertia: true,
            routes_file: PathBuf::from("src/routes/web.rs"),
            handler_actions: Vec::new(),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct ConfigFile {
    #[serde(default)]
    app: AppConfig,
}

impl AppConfig {
    /// Reads `[app]` from the active configuration (`FUTAGO_CONFIG` or `futago.toml`).
    pub(crate) fn load() -> anyhow::Result<Self> {
        Self::from_path(&crate::commands::config_path())
    }

    fn from_path(path: &Path) -> anyhow::Result<Self> {
        let source = match fs::read_to_string(path) {
            Ok(source) => source,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => {
                return Err(error).with_context(|| format!("could not read {}", path.display()));
            }
        };
        Self::from_toml(&source).with_context(|| format!("invalid [app] in {}", path.display()))
    }

    fn from_toml(source: &str) -> anyhow::Result<Self> {
        let app = toml::from_str::<ConfigFile>(source)?.app;
        ensure!(
            !app.database.is_empty()
                && app
                    .database
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'),
            "database `{}` must use lowercase ASCII letters, digits or `_`",
            app.database
        );
        for table in &app.check_tables {
            ensure!(
                !table.is_empty()
                    && table
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
                "check table `{table}` must use ASCII letters, digits or `_`"
            );
        }
        ensure!(
            !app.php_command.is_empty(),
            "php_command must name a program"
        );
        ensure!(
            app.ready_path.starts_with('/'),
            "ready_path must start with `/`"
        );
        ensure!(
            app.routes_file.starts_with("src/routes")
                && app
                    .routes_file
                    .extension()
                    .is_some_and(|extension| extension == "rs")
                && app
                    .routes_file
                    .components()
                    .all(|component| matches!(component, std::path::Component::Normal(_))),
            "routes_file must be a `.rs` file under `src/routes`"
        );
        for action in &app.handler_actions {
            ensure!(
                action.starts_with(|first: char| first.is_ascii_lowercase())
                    && action.bytes().all(|byte| byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || byte == b'_'),
                "handler action `{action}` must use lower snake_case"
            );
        }
        Ok(app)
    }

    /// The phpgraph output directory of the PHP application.
    pub(crate) fn graph_directory(&self) -> PathBuf {
        self.legacy.join("phpgraph-out")
    }

    /// The phpgraph output file of the PHP application.
    pub(crate) fn graph_file(&self) -> PathBuf {
        self.graph_directory().join("graph.json")
    }

    /// The template database cloned into both copies.
    pub(crate) fn template_database(&self) -> String {
        format!("{}_template", self.database)
    }

    /// The database copy the PHP application uses.
    pub(crate) fn legacy_database(&self) -> String {
        format!("{}_legacy", self.database)
    }

    /// The database copy the Laravel Rust application uses.
    pub(crate) fn next_database(&self) -> String {
        format!("{}_next", self.database)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::AppConfig;

    #[test]
    fn missing_app_table_keeps_ping_crm_layout() {
        let app = AppConfig::from_toml("[upstreams]\nlegacy = \"x\"\nnext = \"y\"\n").expect("app");
        assert_eq!(app, AppConfig::default());
        assert_eq!(
            app.graph_file(),
            PathBuf::from("apps/legacy/phpgraph-out/graph.json")
        );
        assert_eq!(app.legacy_database(), "pingcrm_legacy");
        assert_eq!(app.corpus, PathBuf::from(".futago/corpus"));
    }

    #[test]
    fn app_table_overrides_only_given_fields() {
        let app = AppConfig::from_toml(
            "[app]\nlegacy = \"apps/realworld-legacy\"\ndatabase = \"realworld\"\nidentity = false\n",
        )
        .expect("app");
        assert_eq!(app.legacy, PathBuf::from("apps/realworld-legacy"));
        assert_eq!(app.next, PathBuf::from("apps/next"));
        assert_eq!(app.next_database(), "realworld_next");
        assert!(!app.identity);
    }

    #[test]
    fn rejects_unsafe_names_and_unknown_keys() {
        assert!(AppConfig::from_toml("[app]\ndatabase = \"x; drop\"\n").is_err());
        assert!(AppConfig::from_toml("[app]\ncheck_tables = [\"a b\"]\n").is_err());
        assert!(AppConfig::from_toml("[app]\nlegacy_dir = \"x\"\n").is_err());
        assert!(AppConfig::from_toml("[app]\nroutes_file = \"src/routes/../app.rs\"\n").is_err());
        assert!(AppConfig::from_toml("[app]\nhandler_actions = [\"Feed\"]\n").is_err());
    }
}
