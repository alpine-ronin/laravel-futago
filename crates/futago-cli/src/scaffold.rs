use std::{env, fs, path::Path};

use anyhow::{Context, ensure};

const TEMPLATE_FILES: &[(&str, &str)] = &[
    (
        "Cargo.toml",
        include_str!("../../../templates/laravel-rust-app/Cargo.toml.tmpl"),
    ),
    (
        "README.md",
        include_str!("../../../templates/laravel-rust-app/README.md.tmpl"),
    ),
    (
        "resources/views/errors/403.html",
        include_str!("../../../templates/laravel-rust-app/resources/views/errors/403.html"),
    ),
    (
        "resources/views/errors/4xx.html",
        include_str!("../../../templates/laravel-rust-app/resources/views/errors/4xx.html"),
    ),
    (
        "resources/views/errors/500.html",
        include_str!("../../../templates/laravel-rust-app/resources/views/errors/500.html"),
    ),
    (
        "resources/views/errors/5xx.html",
        include_str!("../../../templates/laravel-rust-app/resources/views/errors/5xx.html"),
    ),
    (
        "resources/views/errors/minimal.html",
        include_str!("../../../templates/laravel-rust-app/resources/views/errors/minimal.html"),
    ),
    (
        "src/main.rs",
        include_str!("../../../templates/laravel-rust-app/src/main.rs"),
    ),
    (
        "src/lib.rs",
        include_str!("../../../templates/laravel-rust-app/src/lib.rs"),
    ),
    (
        "src/app.rs",
        include_str!("../../../templates/laravel-rust-app/src/app.rs"),
    ),
    (
        "src/http/mod.rs",
        include_str!("../../../templates/laravel-rust-app/src/http/mod.rs"),
    ),
    (
        "src/http/requests/mod.rs",
        include_str!("../../../templates/laravel-rust-app/src/http/requests/mod.rs"),
    ),
    (
        "src/http/resources/mod.rs",
        include_str!("../../../templates/laravel-rust-app/src/http/resources/mod.rs"),
    ),
    (
        "src/http/middleware/mod.rs",
        include_str!("../../../templates/laravel-rust-app/src/http/middleware/mod.rs"),
    ),
    (
        "src/http/middleware/handle_inertia_requests.rs",
        include_str!(
            "../../../templates/laravel-rust-app/src/http/middleware/handle_inertia_requests.rs"
        ),
    ),
    (
        "src/routes/mod.rs",
        include_str!("../../../templates/laravel-rust-app/src/routes/mod.rs"),
    ),
    (
        "src/routes/web.rs",
        include_str!("../../../templates/laravel-rust-app/src/routes/web.rs"),
    ),
    (
        "src/testing.rs",
        include_str!("../../../templates/laravel-rust-app/src/testing.rs"),
    ),
    (
        "tests/php/schema.sql",
        include_str!("../../../templates/laravel-rust-app/tests/php/schema.sql"),
    ),
];

pub(crate) fn run(name: &str) -> anyhow::Result<()> {
    let root = env::current_dir().context("could not determine the current directory")?;
    let app_directory = create(&root, name)?;
    println!("Created Laravel Rust app at {}", app_directory.display());
    Ok(())
}

fn create(root: &Path, name: &str) -> anyhow::Result<std::path::PathBuf> {
    ensure!(
        valid_name(name),
        "invalid app name `{name}`; use lowercase ASCII letters, digits, `-`, or `_`, beginning with a letter or digit"
    );

    let app_directory = root.join("apps").join(name);
    ensure!(
        !app_directory.exists(),
        "app directory already exists: {}",
        app_directory.display()
    );
    let apps_directory = app_directory
        .parent()
        .context("app directory has no parent")?;
    fs::create_dir_all(apps_directory)
        .with_context(|| format!("could not create {}", apps_directory.display()))?;
    fs::create_dir(&app_directory)
        .with_context(|| format!("could not create app directory {}", app_directory.display()))?;

    for (relative_path, template) in TEMPLATE_FILES {
        let output = app_directory.join(relative_path);
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("could not create {}", parent.display()))?;
        }
        let contents = template.replace("{{app_name}}", name);
        fs::write(&output, contents)
            .with_context(|| format!("could not write {}", output.display()))?;
    }

    Ok(app_directory)
}

fn valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_lowercase() || first.is_ascii_digit())
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        })
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    use super::{create, valid_name};

    fn test_directory() -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after Unix epoch")
            .as_nanos();
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!(
                "futago-scaffold-test-{}-{unique}",
                std::process::id()
            ))
    }

    #[test]
    fn creates_a_new_app_with_the_shared_compatibility_layer_wired_in() {
        let root = test_directory();
        let app = create(&root, "billing").expect("create scaffold");

        let manifest = fs::read_to_string(app.join("Cargo.toml")).expect("read manifest");
        let middleware =
            fs::read_to_string(app.join("src/http/middleware/handle_inertia_requests.rs"))
                .expect("read Inertia middleware");
        let routes = fs::read_to_string(app.join("src/routes/web.rs")).expect("read routes");
        let bootstrap = fs::read_to_string(app.join("src/app.rs")).expect("read bootstrap");
        let http = fs::read_to_string(app.join("src/http/mod.rs")).expect("read http module");
        let requests =
            fs::read_to_string(app.join("src/http/requests/mod.rs")).expect("read requests");
        let error_view = fs::read_to_string(app.join("resources/views/errors/403.html"))
            .expect("read error view");

        assert!(manifest.contains("name = \"billing\""));
        assert!(manifest.contains("futago-laravel = { path = \"../../crates/futago-laravel\" }"));
        assert!(middleware.contains("futago_laravel::inertia::validation_errors"));
        assert!(middleware.contains("futago_laravel::inertia::version()"));
        assert!(middleware.contains("futago_laravel::inertia::configure(config)"));
        assert!(routes.contains("futago_laravel::routes(route);"));
        assert!(bootstrap.contains("futago_laravel::laravel_redirects"));
        assert!(bootstrap.contains("futago_laravel::legacy_session::legacy_cookies"));
        assert!(bootstrap.contains("futago_laravel::FutagoServiceProvider"));
        assert!(http.contains("pub mod requests;") && http.contains("pub mod resources;"));
        assert!(requests.contains("futago_laravel::form_request::wrapped_input"));
        assert!(error_view.contains("Forbidden"));
        let testing = fs::read_to_string(app.join("src/testing.rs")).expect("read testing");
        assert!(testing.contains("futago_laravel::legacy_schema::create"));
        assert!(app.join("tests/php/schema.sql").is_file());

        fs::remove_dir_all(root).expect("remove test scaffold");
    }

    #[test]
    fn refuses_invalid_names_and_existing_app_directories() {
        assert!(!valid_name("../billing"));
        assert!(!valid_name("Billing"));

        let root = test_directory();
        let existing = root.join("apps/billing");
        fs::create_dir_all(&existing).expect("create existing app");
        fs::write(existing.join("keep.txt"), "keep").expect("write sentinel");

        assert!(create(&root, "billing").is_err());
        assert_eq!(
            fs::read_to_string(existing.join("keep.txt")).expect("read sentinel"),
            "keep"
        );

        fs::remove_dir_all(root).expect("remove test app");
    }
}
