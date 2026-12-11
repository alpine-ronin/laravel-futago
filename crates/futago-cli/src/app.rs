//! The application pair a Futago configuration migrates, read from its `[app]` table.
//!
//! Every field defaults to Ping CRM's layout, so a configuration without `[app]` keeps working.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use anyhow::{Context, ensure};
use serde::Deserialize;

/// Where the PHP and Laravel Rust applications live and how the environment runs them.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct AppConfig {
    /// Application name printed by `futago score`.
    pub(crate) name: String,
    /// PHP application directory, relative to the repository root.
    pub(crate) legacy: PathBuf,
    /// Laravel Rust application directory, relative to the repository root.
    pub(crate) next: PathBuf,
    /// Seeded source database; the environment copies it to `<database>_template`,
    /// `<database>_legacy` and `<database>_next`.
    pub(crate) database: String,
    /// Database the Laravel Rust tests refresh during `futago port`, on the compose PostgreSQL;
    /// `FUTAGO_TEST_DATABASE_URL` overrides it.
    pub(crate) test_database: String,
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
    /// What the PHP app answers with: Inertia pages, server-rendered Blade views or JSON.
    pub(crate) frontend: Frontend,
    /// Route file a port edits, relative to `next`.
    pub(crate) routes_file: PathBuf,
    /// Handler names allowed besides the resource actions, such as the PHP controller's own `feed` or `login`.
    pub(crate) handler_actions: Vec<String>,
    /// How replay authenticates a corpus request that carries a `user_id`.
    pub(crate) auth: AuthMode,
    /// With `auth = "bearer"`: PHP expression run in tinker that returns the token of `{user_id}`.
    pub(crate) token_command: Option<String>,
    /// With `auth = "bearer"`: header sent to both apps, `Name: value` holding `{token}`.
    pub(crate) token_header: Option<String>,
    /// Route parameters bound by a column other than the id, as `name = "table.column"`: the corpus
    /// probes the seeded row whose id it would have used.
    pub(crate) route_keys: BTreeMap<String, String>,
    /// Route parameters whose record has an owner, as `name = "table.column"` holding the owner's
    /// user id: a write guarded by `$this->authorize(...)` runs as that owner, and as another user
    /// to probe the `403`.
    pub(crate) owner_keys: BTreeMap<String, String>,
    /// Nested route parameters, as `name = "table.column"` holding the id of the record bound by
    /// the parameter before it: the corpus probes a child that belongs to the seeded parent.
    pub(crate) parent_keys: BTreeMap<String, String>,
    /// Credentials of the seeded users, as `field = "table.column"` read from the seeded row or a
    /// literal value (the factory password): a route whose required fields are exactly these keys
    /// gets a valid login probe.
    pub(crate) seeded_login: BTreeMap<String, String>,
}

/// What the PHP application's routes answer with; it decides the corpus bodies, where `futago score`
/// takes behaviours from and what `futago port` asks the generator to build.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Frontend {
    /// Inertia pages and form posts (Ping CRM): GET ports render an Inertia page.
    #[default]
    Inertia,
    /// Blade views and form posts (Chirper): GET ports render a MiniJinja view.
    Blade,
    /// A JSON API (RealWorld): the corpus sends JSON bodies, no page in the port.
    Json,
}

/// How replay proves who sends an authenticated request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum AuthMode {
    /// The proxy's signed identity header, read by both apps' session layer.
    #[default]
    Identity,
    /// A token the PHP app issues, sent in `token_header` to both apps.
    Bearer,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            name: "Ping CRM".to_owned(),
            legacy: PathBuf::from("apps/legacy"),
            next: PathBuf::from("apps/next"),
            database: "pingcrm".to_owned(),
            test_database: "futago_test".to_owned(),
            ready_path: "/login".to_owned(),
            check_tables: ["users", "contacts", "organizations", "accounts"]
                .map(str::to_owned)
                .to_vec(),
            identity: true,
            php_command: ["docker", "compose", "exec", "-T", "legacy", "php"]
                .map(str::to_owned)
                .to_vec(),
            corpus: PathBuf::from(".futago/corpus"),
            frontend: Frontend::Inertia,
            routes_file: PathBuf::from("src/routes/web.rs"),
            handler_actions: Vec::new(),
            auth: AuthMode::Identity,
            token_command: None,
            token_header: None,
            route_keys: BTreeMap::new(),
            owner_keys: BTreeMap::new(),
            parent_keys: BTreeMap::new(),
            seeded_login: BTreeMap::new(),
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
        ensure!(
            is_identifier(&app.test_database),
            "test_database `{}` must use ASCII letters, digits or `_`",
            app.test_database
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
        if app.auth == AuthMode::Bearer {
            ensure!(
                app.token_command
                    .as_deref()
                    .is_some_and(|command| command.contains("{user_id}")),
                "auth = \"bearer\" needs a token_command holding `{{user_id}}`"
            );
            ensure!(
                app.token_header().is_some(),
                "auth = \"bearer\" needs a token_header `Name: value` holding `{{token}}`"
            );
        }
        for (kind, keys) in [
            ("route key", &app.route_keys),
            ("owner key", &app.owner_keys),
            ("parent key", &app.parent_keys),
        ] {
            for (name, column) in keys {
                ensure!(
                    is_identifier(name),
                    "{kind} `{name}` must use ASCII letters, digits or `_`"
                );
                ensure!(
                    is_table_column(column),
                    "{kind} `{name}` must name `table.column`"
                );
            }
        }
        for field in app.seeded_login.keys() {
            ensure!(
                is_identifier(field),
                "seeded_login field `{field}` must use ASCII letters, digits or `_`"
            );
        }
        Ok(app)
    }

    /// The bearer header's name and value template, split from `token_header`.
    pub(crate) fn token_header(&self) -> Option<(&str, &str)> {
        let (name, value) = self.token_header.as_deref()?.split_once(':')?;
        let (name, value) = (name.trim(), value.trim());
        (!name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            && value.contains("{token}"))
        .then_some((name, value))
    }

    /// Runs `php artisan <arguments>` in the PHP application, on the host or through `php_command`.
    pub(crate) fn artisan(&self, root: &Path, arguments: &[&str]) -> anyhow::Result<Output> {
        let mut command = if php_is_available() {
            let mut command = Command::new("php");
            command.current_dir(root.join(&self.legacy));
            command
        } else {
            let (program, prefix) = self
                .php_command
                .split_first()
                .context("php_command must name a program")?;
            let mut command = Command::new(program);
            command.current_dir(root).args(prefix);
            command
        };
        command
            .arg("artisan")
            .args(arguments)
            .output()
            .with_context(|| {
                format!(
                    "could not run `php artisan {}`; install PHP or make `{}` work",
                    arguments.first().copied().unwrap_or_default(),
                    self.php_command.join(" ")
                )
            })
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

/// `table.column` with both parts identifiers, safe to put in SQL.
pub(crate) fn is_table_column(value: &str) -> bool {
    value
        .split_once('.')
        .is_some_and(|(table, column)| is_identifier(table) && is_identifier(column))
}

fn is_identifier(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn php_is_available() -> bool {
    Command::new("php")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{AppConfig, AuthMode};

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
            "[app]\nname = \"RealWorld\"\nlegacy = \"apps/realworld-legacy\"\ndatabase = \"realworld\"\nidentity = false\n",
        )
        .expect("app");
        assert_eq!(app.name, "RealWorld");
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
        assert!(AppConfig::from_toml("[app]\nroute_keys = { slug = \"articles\" }\n").is_err());
        assert!(AppConfig::from_toml("[app]\nroute_keys = { slug = \"a.b;c\" }\n").is_err());
    }

    #[test]
    fn bearer_auth_needs_a_token_command_and_header() {
        assert!(AppConfig::from_toml("[app]\nauth = \"bearer\"\n").is_err());
        assert!(
            AppConfig::from_toml(
                "[app]\nauth = \"bearer\"\ntoken_command = \"t({user_id})\"\ntoken_header = \"Authorization Token\"\n"
            )
            .is_err()
        );
        let app = AppConfig::from_toml(
            "[app]\nauth = \"bearer\"\ntoken_command = \"t({user_id})\"\ntoken_header = \"Authorization: Token {token}\"\nroute_keys = { slug = \"articles.slug\" }\n",
        )
        .expect("app");
        assert_eq!(app.auth, AuthMode::Bearer);
        assert_eq!(app.token_header(), Some(("Authorization", "Token {token}")));
        assert_eq!(app.route_keys["slug"], "articles.slug");
    }

    #[test]
    fn owner_parent_and_login_keys_are_checked() {
        let app = AppConfig::from_toml(
            "[app]\nowner_keys = { slug = \"articles.author_id\" }\nparent_keys = { id = \"comments.article_id\" }\nseeded_login = { email = \"users.email\", password = \"password\" }\n",
        )
        .expect("app");
        assert_eq!(app.owner_keys["slug"], "articles.author_id");
        assert_eq!(app.parent_keys["id"], "comments.article_id");
        assert_eq!(app.seeded_login["password"], "password");
        assert!(AppConfig::from_toml("[app]\nowner_keys = { slug = \"articles\" }\n").is_err());
        assert!(AppConfig::from_toml("[app]\nparent_keys = { id = \"a.b c\" }\n").is_err());
        assert!(AppConfig::from_toml("[app]\nseeded_login = { \"e-mail\" = \"x\" }\n").is_err());
    }
}
