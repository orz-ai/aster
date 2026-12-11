use std::path::PathBuf;
use std::sync::Arc;

use domain::{
    AgentEvent, AgentEventHandler, AgentRunner, AgentTask, BackendError, ModelProvider,
    OutputHandler,
};
use serde_json::{json, Value};
use storage::session::Session;

use crate::{ApprovalPolicy, CodingAgent, FileAccess};

/// Runs each evaluation in a fresh in-memory conversation. The caller chooses
/// the working directory and enabled tools, including any filesystem isolation.
pub struct CodingAgentRunner {
    provider: Arc<dyn ModelProvider>,
    cwd: PathBuf,
    selected_tools: Vec<String>,
    approval_policy: ApprovalPolicy,
    file_access: Option<FileAccess>,
    shell_sandbox: crate::ShellSandbox,
    context_window: Option<usize>,
}

impl CodingAgentRunner {
    pub fn new(
        provider: Arc<dyn ModelProvider>,
        cwd: PathBuf,
        selected_tools: Vec<String>,
    ) -> Self {
        Self {
            provider,
            cwd,
            selected_tools,
            approval_policy: ApprovalPolicy::Ask,
            file_access: None,
            shell_sandbox: crate::ShellSandbox::Off,
            context_window: None,
        }
    }

    pub fn with_approval_policy(mut self, policy: ApprovalPolicy) -> Self {
        self.approval_policy = policy;
        self
    }
    pub fn with_file_access(mut self, access: FileAccess) -> Self {
        self.file_access = Some(access);
        self
    }

    pub fn with_context_window(mut self, tokens: Option<usize>) -> Self {
        self.context_window = tokens;
        self
    }
    pub fn with_shell_sandbox(mut self, sandbox: crate::ShellSandbox) -> Self {
        self.shell_sandbox = sandbox;
        self
    }

    async fn execute(
        &self,
        task: AgentTask,
        on_event: AgentEventHandler,
    ) -> Result<Value, BackendError> {
        let prompt = task
            .case
            .input
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| task.case.input.to_string());
        let mut agent = CodingAgent::new(
            self.provider.clone(),
            Session::new(self.cwd.clone()),
            None,
            None,
            self.selected_tools.clone(),
        );
        agent.set_event_handler(on_event);
        agent.set_approval_policy(self.approval_policy);
        agent.set_shell_sandbox(self.shell_sandbox);
        agent.set_context_window(self.context_window);
        if let Some(access) = &self.file_access {
            agent.set_file_access(access.clone());
        }
        agent
            .turn(&prompt)
            .await
            .map_err(|error| BackendError::Request(format!("{error:#}")))?;
        let content = match agent.session.messages.last() {
            Some(domain::Message::Assistant { content }) => domain::AssistantMessage {
                content: content.clone(),
            }
            .text(),
            _ => String::new(),
        };
        Ok(json!({"message":content}))
    }
}

#[async_trait::async_trait]
impl AgentRunner for CodingAgentRunner {
    async fn run(&self, task: AgentTask, on_output: OutputHandler) -> Result<Value, BackendError> {
        self.execute(
            task,
            Arc::new(move |event| match event {
                AgentEvent::TextDelta(text) => on_output(text),
                AgentEvent::AssistantMessage {
                    text,
                    streamed: false,
                    ..
                } if !text.is_empty() => on_output(text),
                _ => {}
            }),
        )
        .await
    }

    async fn run_with_events(
        &self,
        task: AgentTask,
        on_event: AgentEventHandler,
    ) -> Result<Value, BackendError> {
        self.execute(task, on_event).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain::{
        AssistantMessage, ContentBlock, HarnessEvent, Message, ModelRequest, ModelResponse,
        RunStatus, TestCase, ToolCall,
    };
    use std::sync::Mutex;
    use uuid::Uuid;

    struct Provider {
        requests: Mutex<Vec<ModelRequest>>,
    }
    #[async_trait::async_trait]
    impl ModelProvider for Provider {
        async fn complete(
            &self,
            request: ModelRequest,
            _: OutputHandler,
        ) -> Result<ModelResponse, BackendError> {
            let is_first = matches!(request.messages.last(), Some(Message::User { .. }));
            self.requests.lock().unwrap().push(request);
            let output = if is_first {
                AssistantMessage {
                    content: vec![ContentBlock::ToolCall {
                        call: ToolCall {
                            id: "call".into(),
                            name: "read".into(),
                            arguments: "{\"path\":\"note.txt\"}".into(),
                        },
                    }],
                }
            } else {
                AssistantMessage {
                    content: vec![ContentBlock::Text {
                        text: "done".into(),
                    }],
                }
            };
            Ok(ModelResponse {
                output,
                streamed: false,
                usage: None,
            })
        }
    }

    #[tokio::test]
    async fn runner_reports_tool_events_and_isolates_conversations() {
        let dir = std::env::temp_dir().join(format!("aster-eval-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("note.txt"), "contents").unwrap();
        let provider = Arc::new(Provider {
            requests: Mutex::new(Vec::new()),
        });
        let agent = CodingAgentRunner::new(provider.clone(), dir.clone(), vec!["read".into()]);
        let (runner, mut events) = crate::Runner::new(Arc::new(agent));
        let task = AgentTask {
            run_id: Uuid::new_v4(),
            case: TestCase {
                id: "test".into(),
                input: json!({"message":"read"}),
                expected: Some(json!({"message":"done"})),
                timeout_ms: 1000,
                tags: vec![],
            },
        };
        for _ in 0..2 {
            let result = runner.run(task.clone()).await;
            assert!(matches!(result.status, RunStatus::Passed));
            assert_eq!(result.output, Some(json!({"message":"done"})));
        }
        let recorded: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
        assert_eq!(
            recorded
                .iter()
                .filter(|event| matches!(
                    event,
                    HarnessEvent::Agent {
                        event: AgentEvent::ToolStart { .. },
                        ..
                    }
                ))
                .count(),
            2
        );
        assert_eq!(
            recorded
                .iter()
                .filter(|event| matches!(
                    event,
                    HarnessEvent::Agent {
                        event: AgentEvent::ToolEnd { .. },
                        ..
                    }
                ))
                .count(),
            2
        );
        assert_eq!(
            recorded
                .iter()
                .filter(
                    |event| matches!(event, HarnessEvent::Output { chunk, .. } if chunk == "done")
                )
                .count(),
            2
        );
        let requests = provider.requests.lock().unwrap();
        assert_eq!(requests.len(), 4);
        assert_eq!(requests[0].messages.len(), 2);
        assert_eq!(requests[2].messages.len(), 2);
        assert!(
            matches!(requests[1].messages.last(), Some(Message::ToolResult { result }) if result.output == "contents")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
