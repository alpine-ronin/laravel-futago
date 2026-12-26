//! The coding agent `futago port` runs, read from the configuration's `[agent]` table.
//!
//! Without `[agent]` it is Claude Code with the flags the port has always used. Each agent has its
//! own runner (`claude`, `codex`, `cursor-agent` or a `command`); all of them return an [`AgentResult`], which the port classifies by its final line.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use anyhow::{Context, ensure};
use serde::Deserialize;

const PROMPT: &str = "{prompt}";
const PROMPT_FILE: &str = "{prompt_file}";
const MCP_CONFIG: &str = "{mcp_config}";

/// The agent `futago port` runs for each attempt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Agent {
    /// Claude Code (`claude --print`), the default.
    #[default]
    Claude,
    /// OpenAI Codex (`codex exec --json`).
    Codex,
    /// Cursor's agent CLI (`cursor-agent --print`).
    Cursor,
    /// Any other command line, given the prompt through `{prompt}` or `{prompt_file}`.
    Command(Vec<String>),
}

/// The `[agent]` table: a built-in `preset`, or a `command` for any other CLI.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct AgentSection {
    preset: Option<Preset>,
    command: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Preset {
    Claude,
    Codex,
    CursorAgent,
}

#[derive(Debug, Default, Deserialize)]
struct ConfigFile {
    #[serde(default)]
    agent: AgentSection,
}

/// What one attempt gives the agent.
pub(crate) struct AgentRequest<'a> {
    pub(crate) root: &'a Path,
    pub(crate) prompt: &'a str,
    /// Where a `command` agent's `{prompt_file}` is written.
    pub(crate) prompt_file: &'a Path,
    pub(crate) mcp_config: &'a Path,
    pub(crate) test_database_url: &'a str,
    pub(crate) path: OsString,
}

/// How one agent call ended, the same for every agent.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AgentResult {
    /// The agent's final answer, whose last line carries the `FUTAGO_PORT_*` marker.
    pub(crate) text: String,
    /// The process exited successfully and the agent reported no error.
    pub(crate) answered: bool,
    /// Spend of the call, when the agent reports it.
    pub(crate) cost_usd: Option<f64>,
    /// Tools the agent's own permission layer refused.
    pub(crate) refused_tools: Vec<String>,
    /// The agent answered with its usage-limit message instead of working.
    pub(crate) usage_limit: bool,
    /// The agent's error output, kept for the report when the call failed.
    pub(crate) error_detail: Option<String>,
}

impl Agent {
    /// Reads `[agent]` from the active configuration (`FUTAGO_CONFIG` or `futago.toml`).
    pub(crate) fn load() -> anyhow::Result<Self> {
        let path = crate::commands::config_path();
        let source = match fs::read_to_string(&path) {
            Ok(source) => source,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => {
                return Err(error).with_context(|| format!("could not read {}", path.display()));
            }
        };
        Self::from_toml(&source).with_context(|| format!("invalid [agent] in {}", path.display()))
    }

    fn from_toml(source: &str) -> anyhow::Result<Self> {
        let section = toml::from_str::<ConfigFile>(source)?.agent;
        match (section.preset, section.command) {
            (Some(_), Some(_)) => {
                anyhow::bail!("give either `preset` or `command`, not both")
            }
            (Some(Preset::Claude) | None, None) => Ok(Self::Claude),
            (Some(Preset::Codex), None) => Ok(Self::Codex),
            (Some(Preset::CursorAgent), None) => Ok(Self::Cursor),
            (None, Some(command)) => {
                ensure!(
                    command.first().is_some_and(|program| !program.is_empty()),
                    "`command` must start with the program to run"
                );
                ensure!(
                    command
                        .iter()
                        .any(|arg| arg.contains(PROMPT) || arg.contains(PROMPT_FILE)),
                    "`command` must pass the prompt with `{PROMPT}` or `{PROMPT_FILE}`"
                );
                Ok(Self::Command(command))
            }
        }
    }

    /// Only Claude Code reports its cost in USD.
    pub(crate) fn reports_cost(&self) -> bool {
        matches!(self, Self::Claude)
    }

    /// The name the port report records.
    pub(crate) fn name(&self) -> String {
        match self {
            Self::Claude => "claude".to_owned(),
            Self::Codex => "codex".to_owned(),
            Self::Cursor => "cursor-agent".to_owned(),
            Self::Command(command) => format!("command: {}", command[0]),
        }
    }

    pub(crate) fn run(&self, request: &AgentRequest<'_>) -> anyhow::Result<AgentResult> {
        match self {
            Self::Claude => {
                let output = with_environment(claude_command(request), request)
                    .output()
                    .context("could not run Claude Code; install `claude` and authenticate it")?;
                let response = parse_claude_response(&String::from_utf8_lossy(&output.stdout))?;
                Ok(claude_result(output.status.success(), response))
            }
            Self::Codex => {
                let servers = mcp_servers(request.mcp_config)?;
                let cargo_home = cargo_home();
                let command = codex_command(request, &servers, cargo_home.as_deref())?;
                let output = with_environment(command, request)
                    .output()
                    .context("could not run Codex; install `codex` and log in")?;
                Ok(codex_result(
                    output.status.success(),
                    &String::from_utf8_lossy(&output.stdout),
                    &String::from_utf8_lossy(&output.stderr),
                ))
            }
            Self::Cursor => {
                let files = write_cursor_files(request.root, request.mcp_config)?;
                let output = with_environment(cursor_command(request), request).output();
                files.remove()?;
                let output =
                    output.context("could not run Cursor; install `cursor-agent` and log in")?;
                Ok(cursor_result(
                    output.status.success(),
                    &String::from_utf8_lossy(&output.stdout),
                    &String::from_utf8_lossy(&output.stderr),
                ))
            }
            Self::Command(command) => {
                if command.iter().any(|arg| arg.contains(PROMPT_FILE)) {
                    fs::write(request.prompt_file, request.prompt).with_context(|| {
                        format!("could not write {}", request.prompt_file.display())
                    })?;
                }
                let output = with_environment(command_line(command, request), request)
                    .output()
                    .with_context(|| format!("could not run the agent `{}`", command[0]))?;
                Ok(command_result(&output))
            }
        }
    }
}

fn with_environment(mut command: Command, request: &AgentRequest<'_>) -> Command {
    command
        .current_dir(request.root)
        .env("DATABASE_URL", request.test_database_url)
        .env("FUTAGO_TEST_DATABASE_URL", request.test_database_url)
        .env("PATH", &request.path);
    command
}

fn claude_command(request: &AgentRequest<'_>) -> Command {
    let mut command = Command::new("claude");
    command
        .arg("--print")
        .arg(request.prompt)
        .arg("--mcp-config")
        .arg(request.mcp_config)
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
        ]);
    command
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

fn parse_claude_response(output: &str) -> anyhow::Result<ClaudeResponse> {
    let json_start = output
        .find('{')
        .context("Claude Code did not return JSON output")?;
    serde_json::from_str(&output[json_start..]).context("could not parse Claude Code JSON output")
}

fn claude_result(process_succeeded: bool, response: ClaudeResponse) -> AgentResult {
    let answered = process_succeeded && !response.is_error;
    AgentResult {
        usage_limit: is_usage_limit(answered, &response.result),
        refused_tools: response
            .permission_denials
            .iter()
            .map(|denial| {
                denial
                    .get("tool_name")
                    .and_then(|name| name.as_str())
                    .unwrap_or("unknown tool")
                    .to_owned()
            })
            .collect(),
        text: response.result,
        answered,
        cost_usd: response.total_cost_usd,
        error_detail: None,
    }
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

/// The `mcpServers` futago wrote for this port (phpgraph, bento, kekkai), in Claude Code's format.
fn mcp_servers(path: &Path) -> anyhow::Result<serde_json::Map<String, serde_json::Value>> {
    let source =
        fs::read_to_string(path).with_context(|| format!("could not read {}", path.display()))?;
    let mut config: serde_json::Value = serde_json::from_str(&source)
        .with_context(|| format!("could not parse {}", path.display()))?;
    match config.get_mut("mcpServers").map(serde_json::Value::take) {
        Some(serde_json::Value::Object(servers)) => Ok(servers),
        _ => anyhow::bail!("{} has no `mcpServers`", path.display()),
    }
}

/// Cargo writes its registry and locks under `CARGO_HOME`, outside Codex's writable workspace.
fn cargo_home() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".cargo")))
        .filter(|path| path.is_dir())
}

/// `codex exec` has no MCP config file flag: each server becomes `-c mcp_servers.<name>.*` overrides.
/// The workspace-write sandbox keeps edits in the repository; network access is on because the app's
/// tests reach Postgres on `127.0.0.1`.
fn codex_command(
    request: &AgentRequest<'_>,
    servers: &serde_json::Map<String, serde_json::Value>,
    cargo_home: Option<&Path>,
) -> anyhow::Result<Command> {
    let mut command = Command::new("codex");
    command
        .args(["exec", "--json", "--sandbox", "workspace-write"])
        .args(["-c", "sandbox_workspace_write.network_access=true"])
        .arg("--cd")
        .arg(request.root);
    if let Some(cargo_home) = cargo_home {
        command.arg("--add-dir").arg(cargo_home);
    }
    for (name, server) in servers {
        ensure!(
            !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
            "MCP server name `{name}` cannot be a Codex config key"
        );
        let program = server
            .get("command")
            .and_then(serde_json::Value::as_str)
            .with_context(|| format!("MCP server `{name}` has no `command`"))?;
        let mut overrides = vec![format!(
            "mcp_servers.{name}.command={}",
            toml_edit::Value::from(program)
        )];
        let strings = |key: &str| -> Vec<String> {
            server
                .get(key)
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|value| value.as_str().map(str::to_owned))
                .collect()
        };
        let args = strings("args");
        if !args.is_empty() {
            overrides.push(format!(
                "mcp_servers.{name}.args={}",
                toml_edit::Value::Array(args.into_iter().collect())
            ));
        }
        if let Some(env) = server.get("env").and_then(serde_json::Value::as_object)
            && !env.is_empty()
        {
            let table: toml_edit::InlineTable = env
                .iter()
                .filter_map(|(key, value)| Some((key.as_str(), value.as_str()?)))
                .collect();
            overrides.push(format!(
                "mcp_servers.{name}.env={}",
                toml_edit::Value::InlineTable(table)
            ));
        }
        // `codex exec` cancels approval prompts, and skips a server that fails to start unless
        // it is required.
        overrides.push(format!(
            "mcp_servers.{name}.default_tools_approval_mode=\"approve\""
        ));
        overrides.push(format!("mcp_servers.{name}.required=true"));
        for value in overrides {
            command.arg("-c").arg(value);
        }
    }
    command.arg(request.prompt);
    Ok(command)
}

/// Reads `codex exec --json` events: the last `agent_message` item is the answer, and a
/// `turn.failed` (or an `error` event with no later answer) is the failure.
fn codex_result(process_succeeded: bool, stdout: &str, stderr: &str) -> AgentResult {
    let mut text = String::new();
    let mut failure = None;
    let mut last_error = None;
    for line in stdout.lines() {
        let Ok(event) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let message = |value: &serde_json::Value| {
            value
                .get("message")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        };
        match event.get("type").and_then(serde_json::Value::as_str) {
            Some("item.completed") => {
                let item = &event["item"];
                let kind = item.get("type").or_else(|| item.get("item_type"));
                if kind.and_then(serde_json::Value::as_str) == Some("agent_message")
                    && let Some(answer) = item.get("text").and_then(serde_json::Value::as_str)
                {
                    answer.clone_into(&mut text);
                }
            }
            Some("turn.failed") => {
                failure =
                    Some(message(&event["error"]).unwrap_or_else(|| "turn failed".to_owned()));
            }
            Some("error") => last_error = message(&event),
            _ => {}
        }
    }
    let answered = process_succeeded && failure.is_none();
    let stderr = stderr.trim();
    let error_detail = (!answered)
        .then(|| {
            failure
                .or(last_error)
                .or_else(|| (!stderr.is_empty()).then(|| stderr.to_owned()))
        })
        .flatten();
    AgentResult {
        usage_limit: is_usage_limit(answered, error_detail.as_deref().unwrap_or(&text)),
        text,
        answered,
        cost_usd: None,
        refused_tools: Vec::new(),
        error_detail,
    }
}

/// The tools the cursor-agent preset allows, as `.cursor/cli.json` permissions: the same set as
/// Claude Code's allow-list, where a shell rule names a whole command (so no `git`).
const CURSOR_PERMISSIONS: &str = r#"{
  "permissions": {
    "allow": [
      "Read(**)",
      "Write(**)",
      "Shell(cargo)",
      "Shell(kekkai)",
      "Shell(phpgraph)",
      "Shell(npm)",
      "Mcp(phpgraph:*)",
      "Mcp(bento:*)",
      "Mcp(kekkai:*)"
    ],
    "deny": []
  }
}
"#;

/// `cursor-agent` reads MCP servers and permissions only from `.cursor/` in the workspace (or the
/// user's home): futago writes both for the call and removes them after. It refuses to replace
/// the user's own files.
struct CursorFiles {
    written: Vec<PathBuf>,
    /// `.cursor/` when futago created it, removed with the files.
    created_directory: Option<PathBuf>,
}

impl CursorFiles {
    fn remove(&self) -> anyhow::Result<()> {
        for file in &self.written {
            fs::remove_file(file)
                .with_context(|| format!("could not remove {}", file.display()))?;
        }
        if let Some(directory) = &self.created_directory {
            fs::remove_dir(directory)
                .with_context(|| format!("could not remove {}", directory.display()))?;
        }
        Ok(())
    }
}

fn write_cursor_files(root: &Path, mcp_config: &Path) -> anyhow::Result<CursorFiles> {
    let directory = root.join(".cursor");
    let mcp = directory.join("mcp.json");
    let cli = directory.join("cli.json");
    for path in [&mcp, &cli] {
        ensure!(
            !path.exists(),
            "{} exists; the cursor-agent preset writes its own for each call, move it aside",
            path.display()
        );
    }
    let created_directory = (!directory.exists()).then(|| directory.clone());
    fs::create_dir_all(&directory)
        .with_context(|| format!("could not create {}", directory.display()))?;
    fs::copy(mcp_config, &mcp).with_context(|| format!("could not write {}", mcp.display()))?;
    if let Err(error) = fs::write(&cli, CURSOR_PERMISSIONS) {
        fs::remove_file(&mcp).with_context(|| format!("could not remove {}", mcp.display()))?;
        return Err(error).with_context(|| format!("could not write {}", cli.display()));
    }
    Ok(CursorFiles {
        written: vec![mcp, cli],
        created_directory,
    })
}

fn cursor_command(request: &AgentRequest<'_>) -> Command {
    let mut command = Command::new("cursor-agent");
    command
        .args([
            "--print",
            "--output-format",
            "json",
            "--trust",
            "--approve-mcps",
        ])
        .arg("--workspace")
        .arg(request.root)
        .arg(request.prompt);
    command
}

/// Reads `cursor-agent --print --output-format json`: one `{"type":"result", ...}` object, whose
/// `result` is the answer. Without it the call failed, and its output explains why.
fn cursor_result(process_succeeded: bool, stdout: &str, stderr: &str) -> AgentResult {
    #[derive(Deserialize)]
    struct CursorResponse {
        #[serde(rename = "type")]
        kind: String,
        #[serde(default)]
        result: String,
        #[serde(default)]
        is_error: bool,
    }
    let response = stdout
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<CursorResponse>(line.trim()).ok())
        .find(|response| response.kind == "result");
    let detail = || {
        let output = if stderr.trim().is_empty() {
            stdout
        } else {
            stderr
        };
        Some(output.trim().to_owned()).filter(|output| !output.is_empty())
    };
    let (text, answered, error_detail) = match response {
        Some(response) => {
            let answered = process_succeeded && !response.is_error;
            let error_detail = if answered { None } else { detail() };
            (response.result, answered, error_detail)
        }
        None => (String::new(), false, detail()),
    };
    AgentResult {
        usage_limit: is_usage_limit(answered, error_detail.as_deref().unwrap_or(&text)),
        text,
        answered,
        cost_usd: None,
        refused_tools: Vec::new(),
        error_detail,
    }
}

fn command_line(command: &[String], request: &AgentRequest<'_>) -> Command {
    let prompt_file = request.prompt_file.display().to_string();
    let mcp_config = request.mcp_config.display().to_string();
    let mut line = Command::new(&command[0]);
    line.args(command[1..].iter().map(|arg| {
        arg.replace(PROMPT_FILE, &prompt_file)
            .replace(MCP_CONFIG, &mcp_config)
            .replace(PROMPT, request.prompt)
    }));
    line
}

/// Any other CLI: its standard output is the answer; no cost, no refusals of its own.
fn command_result(output: &Output) -> AgentResult {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    AgentResult {
        text: String::from_utf8_lossy(&output.stdout).into_owned(),
        answered: output.status.success(),
        cost_usd: None,
        refused_tools: Vec::new(),
        usage_limit: false,
        error_detail: (!output.status.success() && !stderr.is_empty()).then_some(stderr),
    }
}

/// Where a `command` agent's prompt file goes for one port run.
pub(crate) fn prompt_file(directory: &Path, slug: &str, run_id: &str) -> PathBuf {
    directory.join(format!("{slug}-{run_id}.prompt.md"))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{
        env, fs,
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
        time::{SystemTime, UNIX_EPOCH},
    };

    use super::{
        Agent, AgentRequest, AgentResult, CURSOR_PERMISSIONS, claude_command, claude_result,
        codex_command, codex_result, command_line, cursor_command, cursor_result, mcp_servers,
        parse_claude_response, write_cursor_files,
    };
    use crate::port::{AgentOutcome, agent_outcome};

    /// A Claude Code JSON answer, as `claude --output-format json` prints it.
    pub(crate) fn claude(
        process_succeeded: bool,
        result: &str,
        is_error: bool,
        denials: serde_json::Value,
    ) -> AgentResult {
        let response = parse_claude_response(
            &serde_json::json!({
                "result": result,
                "total_cost_usd": 1.0,
                "is_error": is_error,
                "permission_denials": denials,
            })
            .to_string(),
        )
        .expect("parse Claude response");
        claude_result(process_succeeded, response)
    }

    fn request<'a>(root: &'a Path, prompt_file: &'a Path) -> AgentRequest<'a> {
        AgentRequest {
            root,
            prompt: "Port GET /chirps.",
            prompt_file,
            mcp_config: Path::new("/repo/.futago/ports/mcp.json"),
            test_database_url: "postgres://futago:futago@127.0.0.1:5432/futago_test",
            path: env::var_os("PATH").unwrap_or_default(),
        }
    }

    #[test]
    fn without_agent_section_runs_claude_with_the_previous_flags() {
        let agent = Agent::from_toml("[app]\nname = \"Chirper\"\n").unwrap();
        assert_eq!(agent, Agent::Claude);
        assert_eq!(agent.name(), "claude");
        assert_eq!(
            Agent::from_toml("[agent]\npreset = \"claude\"\n").unwrap(),
            Agent::Claude
        );

        let prompt_file = PathBuf::from("/repo/.futago/ports/prompt.md");
        let command = claude_command(&request(Path::new("/repo"), &prompt_file));
        assert_eq!(command.get_program(), "claude");
        let args: Vec<_> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "--print",
                "Port GET /chirps.",
                "--mcp-config",
                "/repo/.futago/ports/mcp.json",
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
            ]
        );
    }

    #[test]
    fn checks_the_agent_section() {
        for invalid in [
            "[agent]\npreset = \"claude\"\ncommand = [\"my-agent\", \"{prompt}\"]\n",
            "[agent]\ncommand = []\n",
            "[agent]\ncommand = [\"my-agent\", \"--mcp\", \"{mcp_config}\"]\n",
            "[agent]\npreset = \"gemini\"\n",
            "[agent]\nmodel = \"opus\"\n",
        ] {
            assert!(Agent::from_toml(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn fills_the_command_placeholders() {
        let agent = Agent::from_toml(
            "[agent]\ncommand = [\"my-agent\", \"run\", \"--mcp={mcp_config}\", \"{prompt_file}\", \"{prompt}\"]\n",
        )
        .unwrap();
        let Agent::Command(command) = &agent else {
            panic!("expected a command agent");
        };
        assert_eq!(agent.name(), "command: my-agent");
        let prompt_file = PathBuf::from("/repo/.futago/ports/prompt.md");
        let line = command_line(command, &request(Path::new("/repo"), &prompt_file));
        assert_eq!(line.get_program(), "my-agent");
        let args: Vec<_> = line
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "run",
                "--mcp=/repo/.futago/ports/mcp.json",
                "/repo/.futago/ports/prompt.md",
                "Port GET /chirps.",
            ]
        );
    }

    fn stub_agent(script: &str) -> (PathBuf, PathBuf) {
        let directory = env::temp_dir().join(format!(
            "futago-agent-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("agent.sh");
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        (directory, path)
    }

    #[test]
    fn runs_a_command_agent_with_the_prompt_file_and_database() {
        let (directory, script) = stub_agent(
            "cat \"$1\"; echo; echo \"database: $FUTAGO_TEST_DATABASE_URL\"; echo FUTAGO_PORT_READY",
        );
        let agent = Agent::Command(vec![
            script.display().to_string(),
            "{prompt_file}".to_owned(),
        ]);
        let prompt_file = directory.join("prompt.md");
        let result = agent.run(&request(&directory, &prompt_file)).unwrap();

        assert!(result.answered);
        assert_eq!(
            result.text,
            "Port GET /chirps.\ndatabase: postgres://futago:futago@127.0.0.1:5432/futago_test\nFUTAGO_PORT_READY\n"
        );
        assert_eq!(result.cost_usd, None);
        assert!(result.refused_tools.is_empty() && !result.usage_limit);
        assert_eq!(result.error_detail, None);
        assert_eq!(agent_outcome(&result), AgentOutcome::Ready);

        let (directory, script) =
            stub_agent("echo 'Kekkai refused the edit.'; echo FUTAGO_PORT_BLOCKED");
        let agent = Agent::Command(vec![script.display().to_string(), "{prompt}".to_owned()]);
        let result = agent.run(&request(&directory, &prompt_file)).unwrap();
        assert_eq!(agent_outcome(&result), AgentOutcome::Blocked);

        let (directory, script) = stub_agent("echo 'model crashed' >&2; exit 3");
        let agent = Agent::Command(vec![script.display().to_string(), "{prompt}".to_owned()]);
        let result = agent.run(&request(&directory, &prompt_file)).unwrap();
        assert!(!result.answered);
        assert_eq!(result.error_detail.as_deref(), Some("model crashed"));
        assert_eq!(agent_outcome(&result), AgentOutcome::AgentError);
    }

    fn args(command: &std::process::Command) -> Vec<String> {
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    /// The MCP config `futago port` writes, in Claude Code's format.
    const MCP_CONFIG: &str = r#"{"mcpServers": {
        "phpgraph": {"command": "phpgraph", "args": ["serve", "/repo/apps/chirper-legacy"]},
        "kekkai": {"command": "sh", "args": ["-c", "kekkai serve"]},
        "bento": {"type": "stdio", "command": "bento-mcp", "args": ["--project", "/repo/apps/chirper-next"], "env": {"RUST_LOG": "warn"}}
    }}"#;

    #[test]
    fn reads_the_codex_and_cursor_presets() {
        let codex = Agent::from_toml("[agent]\npreset = \"codex\"\n").unwrap();
        assert_eq!(
            (codex.clone(), codex.name().as_str()),
            (Agent::Codex, "codex")
        );
        let cursor = Agent::from_toml("[agent]\npreset = \"cursor-agent\"\n").unwrap();
        assert_eq!(
            (cursor.clone(), cursor.name().as_str()),
            (Agent::Cursor, "cursor-agent")
        );
    }

    #[test]
    fn gives_codex_the_mcp_servers_as_config_overrides() {
        let directory = env::temp_dir().join(format!("futago-codex-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let mcp_config = directory.join("mcp.json");
        fs::write(&mcp_config, MCP_CONFIG).unwrap();
        let servers = mcp_servers(&mcp_config).unwrap();
        let prompt_file = PathBuf::from("/repo/.futago/ports/prompt.md");
        let command = codex_command(
            &request(Path::new("/repo"), &prompt_file),
            &servers,
            Some(Path::new("/home/dev/.cargo")),
        )
        .unwrap();
        assert_eq!(command.get_program(), "codex");
        assert_eq!(
            args(&command),
            [
                "exec",
                "--json",
                "--sandbox",
                "workspace-write",
                "-c",
                "sandbox_workspace_write.network_access=true",
                "--cd",
                "/repo",
                "--add-dir",
                "/home/dev/.cargo",
                "-c",
                "mcp_servers.phpgraph.command=\"phpgraph\"",
                "-c",
                "mcp_servers.phpgraph.args=[\"serve\", \"/repo/apps/chirper-legacy\"]",
                "-c",
                "mcp_servers.phpgraph.default_tools_approval_mode=\"approve\"",
                "-c",
                "mcp_servers.phpgraph.required=true",
                "-c",
                "mcp_servers.kekkai.command=\"sh\"",
                "-c",
                "mcp_servers.kekkai.args=[\"-c\", \"kekkai serve\"]",
                "-c",
                "mcp_servers.kekkai.default_tools_approval_mode=\"approve\"",
                "-c",
                "mcp_servers.kekkai.required=true",
                "-c",
                "mcp_servers.bento.command=\"bento-mcp\"",
                "-c",
                "mcp_servers.bento.args=[\"--project\", \"/repo/apps/chirper-next\"]",
                "-c",
                "mcp_servers.bento.env={ RUST_LOG = \"warn\" }",
                "-c",
                "mcp_servers.bento.default_tools_approval_mode=\"approve\"",
                "-c",
                "mcp_servers.bento.required=true",
                "Port GET /chirps.",
            ]
        );

        let mut odd = servers.clone();
        odd.insert("my server".to_owned(), serde_json::json!({"command": "x"}));
        assert!(codex_command(&request(Path::new("/repo"), &prompt_file), &odd, None).is_err());
        fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn reads_the_codex_json_events() {
        // `codex exec --json` events, in the shapes of codex-cli 0.180.0 (`exec/src/exec_events.rs`).
        let ready = [
            r#"{"type":"thread.started","thread_id":"0199a213-81c0-7800-8aa1-bbab2a035a53"}"#,
            r#"{"type":"turn.started"}"#,
            r#"{"type":"item.completed","item":{"id":"item_0","type":"reasoning","text":"**Reading the route**"}}"#,
            r#"{"type":"item.started","item":{"id":"item_1","type":"command_execution","command":"bash -lc 'cargo test'","aggregated_output":"","exit_code":null,"status":"in_progress"}}"#,
            r#"{"type":"error","message":"Reconnecting... 1/5"}"#,
            r#"{"type":"item.completed","item":{"id":"item_1","type":"command_execution","command":"bash -lc 'cargo test'","aggregated_output":"test result: ok","exit_code":0,"status":"completed"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_2","type":"agent_message","text":"Running the tests now.","phase":"commentary"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_3","type":"agent_message","text":"Ported GET /chirps.\nFUTAGO_PORT_READY","phase":"final_answer"}}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":24763,"cached_input_tokens":24448,"cache_write_input_tokens":0,"output_tokens":122,"reasoning_output_tokens":64}}"#,
        ]
        .join("\n");
        let result = codex_result(true, &ready, "");
        assert_eq!(result.text, "Ported GET /chirps.\nFUTAGO_PORT_READY");
        assert!(result.answered && !result.usage_limit);
        assert_eq!(
            (result.cost_usd, result.error_detail.as_deref()),
            (None, None)
        );
        assert_eq!(agent_outcome(&result), AgentOutcome::Ready);

        let limited = [
            r#"{"type":"thread.started","thread_id":"0199a213-81c0-7800-8aa1-bbab2a035a53"}"#,
            r#"{"type":"turn.started"}"#,
            r#"{"type":"error","message":"You’ve hit your usage limit. Upgrade to Pro (https://chatgpt.com/explore/pro), visit https://chatgpt.com/settings/usage to purchase more credits or try again at 3:05 PM."}"#,
            r#"{"type":"turn.failed","error":{"message":"You’ve hit your usage limit. Upgrade to Pro (https://chatgpt.com/explore/pro), visit https://chatgpt.com/settings/usage to purchase more credits or try again at 3:05 PM."}}"#,
        ]
        .join("\n");
        let result = codex_result(false, &limited, "");
        assert!(!result.answered && result.usage_limit);
        assert_eq!(
            result.error_detail.as_deref(),
            Some(
                "You’ve hit your usage limit. Upgrade to Pro (https://chatgpt.com/explore/pro), visit https://chatgpt.com/settings/usage to purchase more credits or try again at 3:05 PM."
            )
        );

        let result = codex_result(false, "", "Error: Not logged in\n");
        assert!(!result.answered && !result.usage_limit);
        assert_eq!(result.error_detail.as_deref(), Some("Error: Not logged in"));
        assert_eq!(agent_outcome(&result), AgentOutcome::AgentError);
    }

    #[test]
    fn runs_cursor_with_its_result_object() {
        let prompt_file = PathBuf::from("/repo/.futago/ports/prompt.md");
        let command = cursor_command(&request(Path::new("/repo"), &prompt_file));
        assert_eq!(command.get_program(), "cursor-agent");
        assert_eq!(
            args(&command),
            [
                "--print",
                "--output-format",
                "json",
                "--trust",
                "--approve-mcps",
                "--workspace",
                "/repo",
                "Port GET /chirps.",
            ]
        );

        // The object cursor-agent 2026.11.13 writes for `--output-format json`.
        let ready = r#"{"type":"result","subtype":"success","is_error":false,"duration_ms":81234,"duration_api_ms":81234,"result":"Ported GET /chirps.\nFUTAGO_PORT_BLOCKED","session_id":"c6b62c6f-7ead-4fd6-9922-e952131177ff","request_id":"9f3b1a52-2d0c-4a4e-8d0e-5f2c1c7d9a10"}"#;
        let result = cursor_result(true, &format!("{ready}\n"), "");
        assert_eq!(result.text, "Ported GET /chirps.\nFUTAGO_PORT_BLOCKED");
        assert!(result.answered && result.error_detail.is_none());
        assert_eq!(agent_outcome(&result), AgentOutcome::Blocked);

        let result = cursor_result(false, "", "Error: You've hit your usage limit\n");
        assert!(!result.answered && result.usage_limit);
        let result = cursor_result(
            false,
            "",
            "Authentication required. Run `cursor-agent login`.\n",
        );
        assert!(!result.answered && !result.usage_limit);
        assert_eq!(
            result.error_detail.as_deref(),
            Some("Authentication required. Run `cursor-agent login`.")
        );
        assert_eq!(agent_outcome(&result), AgentOutcome::AgentError);
    }

    #[test]
    fn writes_the_cursor_files_and_keeps_the_users_own() {
        let (directory, _) = stub_agent("true");
        let mcp_config = directory.join("mcp.json");
        fs::write(&mcp_config, MCP_CONFIG).unwrap();
        let cursor_files = write_cursor_files(&directory, &mcp_config).unwrap();
        let files = &cursor_files.written;
        assert_eq!(
            files,
            &[
                directory.join(".cursor/mcp.json"),
                directory.join(".cursor/cli.json")
            ]
        );
        assert_eq!(
            cursor_files.created_directory,
            Some(directory.join(".cursor"))
        );
        assert_eq!(fs::read_to_string(&files[0]).unwrap(), MCP_CONFIG);
        assert_eq!(fs::read_to_string(&files[1]).unwrap(), CURSOR_PERMISSIONS);
        serde_json::from_str::<serde_json::Value>(CURSOR_PERMISSIONS).unwrap();

        assert!(write_cursor_files(&directory, &mcp_config).is_err());
        assert_eq!(fs::read_to_string(&files[0]).unwrap(), MCP_CONFIG);

        cursor_files.remove().unwrap();
        assert!(!directory.join(".cursor").exists());

        // A `.cursor/` the user already has is kept, with its other files.
        fs::create_dir(directory.join(".cursor")).unwrap();
        fs::write(directory.join(".cursor/rules.md"), "mine").unwrap();
        let cursor_files = write_cursor_files(&directory, &mcp_config).unwrap();
        assert_eq!(cursor_files.created_directory, None);
        cursor_files.remove().unwrap();
        assert!(directory.join(".cursor/rules.md").exists());
        assert!(!directory.join(".cursor/mcp.json").exists());
        fs::remove_dir_all(&directory).unwrap();
    }
}
