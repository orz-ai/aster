use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{mpsc::Sender, Arc};

use anyhow::Result;
use backends::OpenAiProvider;
use domain::AgentEvent;
use runtime::{AgentEventHandler, CodingAgent};
use serde_json::json;
use storage::session::Session;

use crate::tui::UiEvent;

/// Connects the application layer to terminal-specific output.
pub struct Agent {
    inner: CodingAgent,
    model: String,
}

impl Agent {
    pub fn new(
        model: Option<String>,
        session: Session,
        session_dir: Option<PathBuf>,
        session_path: Option<PathBuf>,
        json_mode: bool,
        selected_tools: Vec<String>,
    ) -> Result<Self> {
        let provider = OpenAiProvider::from_env(model)?;
        let model = provider.model().to_owned();
        let mut inner = CodingAgent::new(
            Arc::new(provider),
            session,
            session_dir,
            session_path,
            selected_tools,
        );
        inner.set_event_handler(terminal_events(json_mode, None));
        Ok(Self { inner, model })
    }

    pub async fn turn(&mut self, prompt: &str) -> Result<()> {
        self.inner.turn(prompt).await
    }
    pub fn clear(&mut self) {
        self.inner.clear();
    }
    pub fn set_ui(&mut self, sender: Sender<UiEvent>) {
        self.inner
            .set_event_handler(terminal_events(false, Some(sender)));
    }
    pub fn model(&self) -> &str {
        &self.model
    }
    pub fn cwd(&self) -> &Path {
        self.inner.cwd()
    }
    pub fn session(&self) -> &Session {
        &self.inner.session
    }

    pub fn session_dir(&self) -> Option<&Path> { self.inner.session_dir() }
    pub fn session_path(&self) -> Option<&Path> { self.inner.session_path() }
    pub fn switch_session(&mut self, path: &Path) -> Result<()> { self.inner.switch_session(path) }
}

fn terminal_events(json_mode: bool, ui: Option<Sender<UiEvent>>) -> AgentEventHandler {
    Arc::new(move |event| match event {
        AgentEvent::TextDelta(text) => {
            if let Some(ui) = &ui {
                let _ = ui.send(UiEvent::Delta(text));
            } else if json_mode {
                println!("{}", json!({"type":"message_update","delta":text}));
            } else {
                print!("{text}");
                let _ = io::stdout().flush();
            }
        }
        AgentEvent::AssistantMessage {
            text,
            streamed,
            final_message,
        } => {
            if let Some(ui) = &ui {
                if !streamed && !text.is_empty() {
                    let _ = ui.send(UiEvent::Delta(text));
                }
            } else if json_mode {
                if final_message {
                    println!(
                        "{}",
                        json!({"type":"message_end","message":{"role":"assistant","content":text}})
                    );
                }
            } else if streamed {
                if !text.is_empty() {
                    println!();
                }
            } else if final_message {
                println!("{text}");
            } else if !text.is_empty() {
                eprintln!("{text}");
            }
        }
        AgentEvent::ToolStart {
            id,
            name,
            arguments,
        } => {
            if let Some(ui) = &ui {
                let _ = ui.send(UiEvent::ToolStart { name, arguments });
            } else if json_mode {
                println!(
                    "{}",
                    json!({"type":"tool_execution_start","tool_call_id":id,"tool_name":name,"arguments":arguments})
                );
            } else {
                eprintln!("\n▶ {name}: {arguments}");
            }
        }
        AgentEvent::ToolEnd {
            id,
            name,
            error,
            output,
        } => {
            if let Some(ui) = &ui {
                let _ = ui.send(UiEvent::ToolEnd { error, output });
            } else if json_mode {
                println!(
                    "{}",
                    json!({"type":"tool_execution_end","tool_call_id":id,"tool_name":name,"is_error":error,"output":output})
                );
            } else if error {
                eprintln!("{output}");
            }
        }
    })
}
