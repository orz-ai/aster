mod agent;
mod chatgpt;
mod markdown;
mod model_catalog;
mod providers;
mod terminal_backend;
mod tui;

use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use backends::{MockAgent, OpenAiProvider};
use clap::{Parser, Subcommand};
use domain::{AgentTask, TestCase};
use runtime::{CodingAgentRunner, Runner};
use serde_json::json;
use storage::session;
use tracing_subscriber::EnvFilter;
use uuid::Uuid;

#[derive(Debug, Parser)]
#[command(name = "aster", version, about = "Local coding assistant")]
struct Cli {
    /// Run once and print the final response.
    #[arg(short, long)]
    print: bool,
    /// Output format for non-interactive runs.
    #[arg(long, default_value = "text", value_parser = ["text", "json"])]
    mode: String,
    /// OpenAI-compatible model ID (defaults to OPENAI_MODEL).
    #[arg(long)]
    model: Option<String>,
    /// Continue the most recently saved session for this directory.
    #[arg(short = 'c', long = "continue", conflicts_with = "session")]
    continue_session: bool,
    /// Open a session file.
    #[arg(long)]
    session: Option<PathBuf>,
    /// Directory for session files (default: .aster/sessions).
    #[arg(long)]
    session_dir: Option<PathBuf>,
    /// Do not save this session.
    #[arg(long, conflicts_with_all = ["continue_session", "session"])]
    no_session: bool,
    /// Disable file and shell tools.
    #[arg(long)]
    no_tools: bool,
    /// Approval policy for write, edit, and shell tools. In non-interactive mode, ask denies them.
    #[arg(long, global = true, default_value = "ask", value_parser = ["ask", "allow", "deny"])]
    approval: String,
    /// Set allowed file-tool read directories (repeatable; default: working directory).
    #[arg(long, global = true, value_name = "DIR")]
    read_dir: Vec<PathBuf>,
    /// Set allowed file-tool write directories (repeatable; default: working directory).
    #[arg(long, global = true, value_name = "DIR")]
    write_dir: Vec<PathBuf>,
    /// Shell mode: off runs locally with user permissions (default); restricted uses Linux isolation.
    #[arg(long, global = true, default_value = "off", value_parser = ["off", "restricted"])]
    sandbox: String,
    /// Allow IPv4/IPv6 networking in restricted mode (Unix sockets remain disabled).
    #[arg(long, global = true, requires = "sandbox", value_parser = ["off", "on"])]
    sandbox_network: Option<String>,
    /// Estimated model context window in tokens (set to match your model).
    #[arg(long, global = true)]
    context_window: Option<usize>,
    /// Enable only the listed tools: read, write, edit, bash.
    #[arg(short = 't', long, value_delimiter = ',', conflicts_with = "no_tools")]
    tools: Option<Vec<String>>,
    /// Prompt text; @path includes a UTF-8 file.
    #[arg(value_name = "MESSAGE")]
    prompt: Vec<String>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Open the desktop application.
    #[cfg(feature = "desktop")]
    Ui,
    /// Run the built-in smoke case.
    Run,
    /// Send a message through the configured OpenAI-compatible backend.
    Ask { message: String },
}

fn main() -> Result<()> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    if cli.context_window.is_some_and(|n| n < 1024) {
        anyhow::bail!("--context-window must be at least 1024");
    }

    let sandbox = shell_sandbox(&cli)?;

    match cli.command {
        #[cfg(feature = "desktop")]
        Some(Command::Ui) => ui::run(),
        Some(Command::Run) => {
            let (runner, mut events) = Runner::new(Arc::new(MockAgent));
            let task = AgentTask {
                run_id: Uuid::new_v4(),
                case: TestCase {
                    id: "smoke".into(),
                    input: json!({ "message": "hello" }),
                    expected: None,
                    timeout_ms: 1_000,
                    tags: vec!["smoke".into()],
                },
            };
            let runtime = tokio::runtime::Runtime::new()?;
            let result = runtime.block_on(runner.run(task));
            while events.try_recv().is_ok() {}
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        Some(Command::Ask { message }) => {
            let config = providers::Config::load()?;
            let mut metadata_window = None;
            let provider = if let Some(mut selection) = config.default.clone() {
                if let Some(model) = cli.model {
                    selection.model = model;
                }
                metadata_window = config.context_window(&selection);
                agent::provider_for(&config, &selection)?
            } else {
                Arc::new(OpenAiProvider::from_env(cli.model)?)
            };
            let selected_tools = select_tools(cli.tools, cli.no_tools)?;
            let cwd = std::env::current_dir()?;
            let access = runtime::FileAccess::new(&cwd, &cli.read_dir, &cli.write_dir)?;
            let agent = CodingAgentRunner::new(provider, cwd, selected_tools)
                .with_approval_policy(approval_policy(&cli.approval))
                .with_file_access(access)
                .with_shell_sandbox(sandbox)
                .with_context_window(cli.context_window.or(metadata_window));
            let (runner, mut events) = Runner::new(Arc::new(agent));
            let task = AgentTask {
                run_id: Uuid::new_v4(),
                case: TestCase {
                    id: "ask".into(),
                    input: json!({ "message": message }),
                    expected: None,
                    timeout_ms: 120_000,
                    tags: vec!["chat".into()],
                },
            };
            let runtime = tokio::runtime::Runtime::new()?;
            let result = runtime.block_on(async {
                let run = runner.run(task);
                tokio::pin!(run);
                loop {
                    tokio::select! {
                        result = &mut run => break result,
                        event = events.recv() => {
                            if let Ok(event) = event { print_harness_event(event); }
                        }
                    }
                }
            });
            while let Ok(event) = events.try_recv() {
                print_harness_event(event);
            }
            println!();
            if let Some(error) = result.error {
                anyhow::bail!(error);
            }
        }
        None => run_agent(cli)?,
    }

    Ok(())
}

fn run_agent(cli: Cli) -> Result<()> {
    let sandbox = shell_sandbox(&cli)?;
    let cwd = std::env::current_dir()?;
    let access = runtime::FileAccess::new(&cwd, &cli.read_dir, &cli.write_dir)?;
    let dir = cli
        .session_dir
        .unwrap_or_else(|| cwd.join(".aster").join("sessions"));
    let session_path = if let Some(path) = cli.session {
        Some(path)
    } else if cli.continue_session {
        Some(
            session::latest(&dir)?
                .ok_or_else(|| anyhow::anyhow!("no saved session in {}", dir.display()))?,
        )
    } else {
        None
    };
    let session = match &session_path {
        Some(path) => session::Session::load(path)?,
        None => session::Session::new(cwd.clone()),
    };
    let mut parts = Vec::new();
    if !std::io::stdin().is_terminal() {
        let mut input = String::new();
        std::io::stdin().read_to_string(&mut input)?;
        if !input.is_empty() {
            parts.push(input);
        }
    }
    for part in cli.prompt {
        if let Some(path) = part.strip_prefix('@') {
            let content = std::fs::read_to_string(path)
                .map_err(|error| anyhow::anyhow!("read {path}: {error}"))?;
            parts.push(format!("File: {path}\n{content}"));
        } else {
            parts.push(part);
        }
    }
    let prompt = parts.join("\n");
    let one_shot = cli.print
        || cli.mode == "json"
        || !std::io::stdin().is_terminal()
        || !std::io::stdout().is_terminal();
    if one_shot && prompt.trim().is_empty() {
        anyhow::bail!("a prompt or piped input is required in print mode");
    }
    let runtime = tokio::runtime::Runtime::new()?;
    let selected_tools = select_tools(cli.tools, cli.no_tools)?;
    let mut agent = agent::Agent::new(
        cli.model,
        session,
        (!cli.no_session).then_some(dir),
        session_path,
        cli.mode == "json",
        selected_tools,
    )?;
    agent.set_approval_policy(approval_policy(&cli.approval));
    agent.set_file_access(access);
    agent.set_shell_sandbox(sandbox);
    agent.set_context_window(cli.context_window);
    if one_shot {
        runtime.block_on(async {
            let mut agent = agent;
            agent.turn(&prompt).await
        })
    } else {
        tui::interactive(
            agent,
            runtime,
            (!prompt.trim().is_empty()).then_some(prompt),
        )
    }
}

fn shell_sandbox(cli: &Cli) -> Result<runtime::ShellSandbox> {
    if cli.sandbox == "off" {
        if cli.sandbox_network.is_some() {
            anyhow::bail!("--sandbox-network requires --sandbox restricted");
        }
        Ok(runtime::ShellSandbox::Off)
    } else {
        Ok(runtime::ShellSandbox::Restricted {
            network: cli.sandbox_network.as_deref() == Some("on"),
        })
    }
}

fn approval_policy(value: &str) -> runtime::ApprovalPolicy {
    match value {
        "allow" => runtime::ApprovalPolicy::Allow,
        "deny" => runtime::ApprovalPolicy::Deny,
        _ => runtime::ApprovalPolicy::Ask,
    }
}

fn select_tools(tools: Option<Vec<String>>, no_tools: bool) -> Result<Vec<String>> {
    let selected = tools.unwrap_or_else(|| {
        if no_tools {
            Vec::new()
        } else {
            vec!["read".into(), "write".into(), "edit".into(), "bash".into()]
        }
    });
    for tool in &selected {
        if !["read", "write", "edit", "bash"].contains(&tool.as_str()) {
            anyhow::bail!("unknown tool: {tool}");
        }
    }
    Ok(selected)
}

fn print_harness_event(event: domain::HarnessEvent) {
    match event {
        domain::HarnessEvent::Output { chunk, .. } => {
            print!("{chunk}");
            let _ = std::io::stdout().flush();
        }
        domain::HarnessEvent::Agent {
            event: domain::AgentEvent::ToolStart {
                name, arguments, ..
            },
            ..
        } => eprintln!("\n▶ {name}: {arguments}"),
        domain::HarnessEvent::Agent {
            event:
                domain::AgentEvent::ToolEnd {
                    error: true,
                    output,
                    ..
                },
            ..
        } => eprintln!("{output}"),
        _ => {}
    }
}

#[cfg(test)]
mod cli_sandbox_tests {
    use super::*;

    #[test]
    fn shell_runs_without_sandbox_by_default() {
        let cli = Cli::try_parse_from(["aster"]).unwrap();
        assert_eq!(shell_sandbox(&cli).unwrap(), runtime::ShellSandbox::Off);
        assert_eq!(approval_policy(&cli.approval), runtime::ApprovalPolicy::Ask);
    }
}
