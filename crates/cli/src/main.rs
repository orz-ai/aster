use std::sync::Arc;

use anyhow::Result;
use clap::{Parser, Subcommand};
use backends::MockAgent;
use domain::{AgentTask, TestCase};
use runtime::Runner;
use serde_json::json;
use tracing_subscriber::EnvFilter;
use uuid::Uuid;

#[derive(Debug, Parser)]
#[command(name = "harness", version, about = "Local LLM/Agent harness")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Open the desktop dashboard.
    Ui,
    /// Run the built-in smoke case.
    Run,
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();
    let cli = Cli::parse();

    match cli.command {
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
        None => {
            println!("Run `harness --help` for available commands.");
        }
    }

    Ok(())
}
