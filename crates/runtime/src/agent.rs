use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use domain::{AgentEvent, ModelProvider, ModelRequest, OutputHandler};
use serde_json::{json, Value};
use storage::session::Session;

use crate::tools;

pub type AgentEventHandler = Arc<dyn Fn(AgentEvent) + Send + Sync>;

/// Coordinates model requests, tool calls, and session persistence for a conversation.
pub struct CodingAgent {
    provider: Arc<dyn ModelProvider>,
    pub session: Session,
    session_dir: Option<PathBuf>,
    session_path: Option<PathBuf>,
    selected_tools: Vec<String>,
    on_event: AgentEventHandler,
}

impl CodingAgent {
    pub fn new(
        provider: Arc<dyn ModelProvider>,
        session: Session,
        session_dir: Option<PathBuf>,
        session_path: Option<PathBuf>,
        selected_tools: Vec<String>,
    ) -> Self {
        Self {
            provider,
            session,
            session_dir,
            session_path,
            selected_tools,
            on_event: Arc::new(|_| {}),
        }
    }

    pub fn set_event_handler(&mut self, on_event: AgentEventHandler) {
        self.on_event = on_event;
    }
    pub fn set_provider(
        &mut self,
        provider: Arc<dyn ModelProvider>,
        selection: Value,
    ) -> Result<()> {
        if let Some(path) = &self.session_path {
            if path.extension().is_some_and(|ext| ext == "jsonl") {
                Session::repair_tail(path)?;
                Session::append_selection(path, &selection)?;
            }
        }
        self.session.model_selection = Some(selection);
        self.provider = provider;
        Ok(())
    }
    pub fn set_untracked_provider(&mut self, provider: Arc<dyn ModelProvider>) {
        self.provider = provider;
        self.session.model_selection = None;
    }
    pub fn cwd(&self) -> &Path {
        &self.session.cwd
    }
    pub fn clear(&mut self) {
        self.session = Session::new(self.session.cwd.clone());
        self.session_path = None;
    }

    pub fn session_dir(&self) -> Option<&Path> {
        self.session_dir.as_deref()
    }

    pub fn session_path(&self) -> Option<&Path> {
        self.session_path.as_deref()
    }

    pub fn switch_session(&mut self, path: &Path) -> Result<()> {
        let session = Session::load(path)?;
        self.session = session;
        self.session_path = Some(path.to_owned());
        Ok(())
    }

    pub async fn turn(&mut self, prompt: &str) -> Result<()> {
        self.prepare_log()?;
        if let (Some(path), Some(selection)) = (&self.session_path, &self.session.model_selection) {
            if self.session_dir.is_some() {
                Session::append_selection(path, selection)?;
            }
        }
        // A process may have stopped between a tool call and its result. Complete
        // those protocol messages without executing the tool a second time.
        let mut pending = Vec::new();
        for message in &self.session.messages {
            if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
                pending = calls
                    .iter()
                    .filter_map(|call| call["id"].as_str().map(str::to_owned))
                    .collect();
            } else if let Some(id) = message.get("tool_call_id").and_then(Value::as_str) {
                pending.retain(|item| item != id);
            }
        }
        for id in pending {
            self.record_message(json!({"role":"tool","tool_call_id":id,"content":"Tool execution was interrupted; its result is unknown."}))?;
        }
        self.record_message(json!({"role":"user","content":prompt}))?;
        self.run_turn().await
    }

    fn prepare_log(&mut self) -> Result<()> {
        let Some(dir) = &self.session_dir else {
            return Ok(());
        };
        let path = match &self.session_path {
            Some(path) if path.extension().is_some_and(|ext| ext == "jsonl") => {
                Session::repair_tail(path)?;
                return Ok(());
            }
            Some(path) => path.with_extension("jsonl"),
            None => dir.join(format!("{}.jsonl", self.session.id)),
        };
        self.session.create_log(&path)?;
        self.session_path = Some(path);
        Ok(())
    }

    fn record_message(&mut self, message: Value) -> Result<()> {
        if self.session_dir.is_some() {
            Session::append(
                self.session_path
                    .as_deref()
                    .context("session log is not initialized")?,
                &message,
            )?;
        }
        self.session.messages.push(message);
        Ok(())
    }

    async fn run_turn(&mut self) -> Result<()> {
        for _ in 0..50 {
            let mut messages =
                vec![json!({"role":"system","content":system_prompt(&self.session.cwd)})];
            messages.extend(self.session.messages.iter().cloned());
            let definitions = tools::definitions()
                .into_iter()
                .filter(|definition| self.selected_tools.contains(&definition.name))
                .collect();
            let event_handler = self.on_event.clone();
            let on_output: OutputHandler =
                Arc::new(move |text| event_handler(AgentEvent::TextDelta(text)));
            let response = self
                .provider
                .complete(
                    ModelRequest {
                        messages,
                        tools: definitions,
                    },
                    on_output,
                )
                .await?;
            let message = response
                .output
                .as_object()
                .context("model response has no assistant message")?
                .clone();
            let calls = message
                .get("tool_calls")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let text = message
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            self.record_message(Value::Object(message))?;
            (self.on_event)(AgentEvent::AssistantMessage {
                text,
                streamed: response.streamed,
                final_message: calls.is_empty(),
            });
            if calls.is_empty() {
                return Ok(());
            }
            for call in calls {
                let id = call
                    .get("id")
                    .and_then(Value::as_str)
                    .context("tool call missing id")?;
                let function = call.get("function").context("tool call missing function")?;
                let name = function
                    .get("name")
                    .and_then(Value::as_str)
                    .context("tool call missing name")?;
                let raw = function
                    .get("arguments")
                    .and_then(Value::as_str)
                    .context("tool call missing arguments")?;
                (self.on_event)(AgentEvent::ToolStart {
                    id: id.into(),
                    name: name.into(),
                    arguments: raw.into(),
                });
                let result = match serde_json::from_str::<Value>(raw) {
                    Ok(args) if self.selected_tools.iter().any(|tool| tool == name) => {
                        tools::execute(&self.session.cwd, name, &args).await
                    }
                    Ok(_) => Err(anyhow::anyhow!("tool is not enabled: {name}")),
                    Err(error) => Err(error.into()),
                };
                let error = result.is_err();
                let output = result.unwrap_or_else(|error| format!("Error: {error:#}"));
                (self.on_event)(AgentEvent::ToolEnd {
                    id: id.into(),
                    name: name.into(),
                    error,
                    output: output.clone(),
                });
                self.record_message(json!({"role":"tool","tool_call_id":id,"content":output}))?;
            }
        }
        bail!("tool call limit reached (50 model requests)")
    }
}

fn system_prompt(cwd: &Path) -> String {
    let mut prompt = format!("You are aster, a coding assistant working in {}. Inspect relevant files before changing them. Use tools to complete the user's task, run appropriate checks, and explain results. Use PowerShell on Windows.", cwd.display());
    if let Ok(instructions) = std::fs::read_to_string(cwd.join("AGENTS.md")) {
        prompt.push_str("\n\nProject instructions (AGENTS.md):\n");
        prompt.push_str(&instructions);
    }
    prompt
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain::{BackendError, ModelResponse};
    use std::sync::Mutex;

    struct FakeProvider {
        requests: Mutex<Vec<ModelRequest>>,
    }

    #[async_trait::async_trait]
    impl ModelProvider for FakeProvider {
        async fn complete(
            &self,
            request: ModelRequest,
            on_output: OutputHandler,
        ) -> Result<ModelResponse, BackendError> {
            self.requests.lock().unwrap().push(request);
            on_output("hello".into());
            Ok(ModelResponse {
                output: json!({"role":"assistant","content":"hello"}),
                streamed: true,
            })
        }
    }

    #[tokio::test]
    async fn coding_agent_uses_injected_provider_and_emits_events() {
        let provider = Arc::new(FakeProvider {
            requests: Mutex::new(Vec::new()),
        });
        let session = Session::new(std::env::current_dir().unwrap());
        let mut agent =
            CodingAgent::new(provider.clone(), session, None, None, vec!["read".into()]);
        let events = Arc::new(Mutex::new(Vec::new()));
        let collected = events.clone();
        agent.set_event_handler(Arc::new(move |event| collected.lock().unwrap().push(event)));
        agent.turn("question").await.unwrap();
        let requests = provider.requests.lock().unwrap();
        assert_eq!(requests[0].tools.len(), 1);
        assert_eq!(requests[0].tools[0].name, "read");
        assert_eq!(requests[0].messages.last().unwrap()["content"], "question");
        assert!(events
            .lock()
            .unwrap()
            .iter()
            .any(|event| matches!(event, AgentEvent::TextDelta(text) if text == "hello")));
        assert_eq!(agent.session.messages.len(), 2);
    }

    #[tokio::test]
    async fn interrupted_tool_call_is_recorded_without_reexecution() {
        let dir = std::env::temp_dir().join(format!("aster-recovery-{}", uuid::Uuid::new_v4()));
        let mut session = Session::new(dir.clone());
        session
            .messages
            .push(json!({"role":"user","content":"run"}));
        session.messages.push(json!({"role":"assistant","content":null,"tool_calls":[{"id":"call-1","type":"function","function":{"name":"bash","arguments":"{}"}}]}));
        let path = dir.join("session.jsonl");
        session.create_log(&path).unwrap();
        let provider = Arc::new(FakeProvider {
            requests: Mutex::new(Vec::new()),
        });
        let mut agent = CodingAgent::new(
            provider.clone(),
            session,
            Some(dir.clone()),
            Some(path.clone()),
            vec![],
        );
        agent.turn("continue").await.unwrap();
        let requests = provider.requests.lock().unwrap();
        let messages = &requests[0].messages;
        assert_eq!(messages[3]["tool_call_id"], "call-1");
        assert!(messages[3]["content"].as_str().unwrap().contains("unknown"));
        assert_eq!(messages[4]["content"], "continue");
        assert_eq!(Session::load(&path).unwrap().messages.len(), 5);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn switching_session_changes_model_context() {
        let dir = std::env::temp_dir().join(format!("aster-switch-{}", uuid::Uuid::new_v4()));
        let mut saved = Session::new(dir.clone());
        saved
            .messages
            .push(json!({"role":"user","content":"old task"}));
        saved
            .messages
            .push(json!({"role":"assistant","content":"old answer"}));
        let path = dir.join("old.jsonl");
        saved.create_log(&path).unwrap();
        let provider = Arc::new(FakeProvider {
            requests: Mutex::new(Vec::new()),
        });
        let mut agent = CodingAgent::new(
            provider.clone(),
            Session::new(dir.clone()),
            Some(dir.clone()),
            None,
            vec![],
        );
        agent.switch_session(&path).unwrap();
        agent.turn("next").await.unwrap();
        let requests = provider.requests.lock().unwrap();
        assert_eq!(requests[0].messages[1]["content"], "old task");
        assert_eq!(requests[0].messages[2]["content"], "old answer");
        assert_eq!(requests[0].messages[3]["content"], "next");
        assert_eq!(Session::load(&path).unwrap().messages.len(), 4);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
