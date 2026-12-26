//! The coding agent `futago port` runs, read from the configuration's `[agent]` table.
//!
//! Without `[agent]` it is Claude Code with the flags the port has always used. Each agent has its
//! own runner; all of them return an [`AgentResult`], which the port classifies by its final line.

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

    /// The name the port report records.
    pub(crate) fn name(&self) -> String {
        match self {
            Self::Claude => "claude".to_owned(),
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
        Agent, AgentRequest, AgentResult, claude_command, claude_result, command_line,
        parse_claude_response,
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
}
