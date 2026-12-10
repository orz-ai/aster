use std::collections::HashSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use anyhow::{bail, Context, Result};
use domain::{
    AgentEvent, ContentBlock, Message, ModelProvider, ModelRequest, OutputHandler, ToolCall,
    ToolResult,
};
use serde_json::Value;
use storage::session::Session;

use crate::tools;
use crate::FileAccess;

pub use domain::AgentEventHandler;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalPolicy {
    Ask,
    Allow,
    Deny,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalDecision {
    AllowOnce,
    AllowSession,
    Deny,
}

#[derive(Clone, Debug)]
pub struct ApprovalRequest {
    pub cwd: PathBuf,
    pub tool: String,
    pub arguments: Value,
    pub shell_sandbox: crate::ShellSandbox,
}

pub type ApprovalHandler = Arc<
    dyn Fn(ApprovalRequest) -> Pin<Box<dyn Future<Output = ApprovalDecision> + Send>> + Send + Sync,
>;

/// Coordinates model requests, tool calls, and session persistence for a conversation.
pub struct CodingAgent {
    provider: Arc<dyn ModelProvider>,
    pub session: Session,
    session_dir: Option<PathBuf>,
    session_path: Option<PathBuf>,
    selected_tools: Vec<String>,
    on_event: AgentEventHandler,
    approval_policy: ApprovalPolicy,
    approval_handler: Option<ApprovalHandler>,
    approved_operations: HashSet<(String, String)>,
    file_access: Result<FileAccess, String>,
    shell_sandbox: crate::ShellSandbox,
}

impl CodingAgent {
    pub fn new(
        provider: Arc<dyn ModelProvider>,
        session: Session,
        session_dir: Option<PathBuf>,
        session_path: Option<PathBuf>,
        selected_tools: Vec<String>,
    ) -> Self {
        let file_access =
            FileAccess::new(&session.cwd, &[], &[]).map_err(|error| format!("{error:#}"));
        Self {
            provider,
            session,
            session_dir,
            session_path,
            selected_tools,
            on_event: Arc::new(|_| {}),
            approval_policy: ApprovalPolicy::Ask,
            approval_handler: None,
            approved_operations: HashSet::new(),
            file_access,
            shell_sandbox: crate::ShellSandbox::Off,
        }
    }

    pub fn set_event_handler(&mut self, on_event: AgentEventHandler) {
        self.on_event = on_event;
    }
    pub fn set_approval_policy(&mut self, policy: ApprovalPolicy) {
        self.approval_policy = policy;
        self.approved_operations.clear();
    }
    pub fn set_approval_handler(&mut self, handler: ApprovalHandler) {
        self.approval_handler = Some(handler);
    }
    pub fn set_file_access(&mut self, access: FileAccess) {
        self.file_access = Ok(access);
        self.approved_operations.clear();
    }
    pub fn set_shell_sandbox(&mut self, sandbox: crate::ShellSandbox) {
        self.shell_sandbox = sandbox;
        self.approved_operations.clear();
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
        self.approved_operations.clear();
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
        self.approved_operations.clear();
        Ok(())
    }

    pub async fn turn(&mut self, prompt: &str) -> Result<()> {
        let (_sender, mut cancel) = tokio::sync::watch::channel(false);
        self.turn_cancellable(prompt, &mut cancel).await.map(|_| ())
    }

    /// Returns false when the current turn was cancelled.
    pub async fn turn_cancellable(
        &mut self,
        prompt: &str,
        cancel: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<bool> {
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
            match message {
                Message::Assistant { content } => {
                    pending = content
                        .iter()
                        .filter_map(|block| match block {
                            ContentBlock::ToolCall { call } => Some(call.id.clone()),
                            _ => None,
                        })
                        .collect()
                }
                Message::ToolResult { result } => pending.retain(|id| id != &result.call_id),
                _ => {}
            }
        }
        for id in pending {
            self.record_message(Message::ToolResult {
                result: ToolResult {
                    call_id: id,
                    output: "Tool execution was interrupted; its result is unknown.".into(),
                    is_error: true,
                },
            })?;
        }
        self.record_message(Message::User {
            text: prompt.into(),
        })?;
        self.run_turn(cancel).await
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

    fn record_message(&mut self, message: Message) -> Result<()> {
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

    fn interrupt_pending(
        &mut self,
        calls: &[ToolCall],
        index: usize,
        executing: bool,
        detail: Option<&str>,
    ) -> Result<()> {
        for (offset, pending) in calls[index..].iter().enumerate() {
            let output = if offset == 0 && executing {
                detail.unwrap_or("Tool execution was interrupted; its result is unknown.")
            } else {
                "Tool was not executed because the response was stopped."
            };
            if offset == 0 {
                (self.on_event)(AgentEvent::ToolEnd {
                    id: pending.id.clone(),
                    name: pending.name.clone(),
                    error: true,
                    output: output.into(),
                });
            }
            self.record_message(Message::ToolResult {
                result: ToolResult {
                    call_id: pending.id.clone(),
                    output: output.into(),
                    is_error: true,
                },
            })?;
        }
        Ok(())
    }

    async fn run_turn(&mut self, cancel: &mut tokio::sync::watch::Receiver<bool>) -> Result<bool> {
        for _ in 0..50 {
            if *cancel.borrow() {
                return Ok(false);
            }
            let mut messages = vec![Message::System {
                text: system_prompt(&self.session.cwd, self.file_access.as_ref().ok()),
            }];
            messages.extend(self.session.messages.iter().cloned());
            let definitions = tools::definitions()
                .into_iter()
                .filter(|definition| self.selected_tools.contains(&definition.name))
                .collect();
            let event_handler = self.on_event.clone();
            let partial = Arc::new(Mutex::new(String::new()));
            let streamed = partial.clone();
            let on_output: OutputHandler = Arc::new(move |text| {
                streamed.lock().unwrap().push_str(&text);
                event_handler(AgentEvent::TextDelta(text));
            });
            let response = tokio::select! {
                biased;
                _ = wait_for_cancel(cancel) => {
                    let text = partial.lock().unwrap().clone();
                    if !text.is_empty() {
                        self.record_message(Message::Assistant { content: vec![ContentBlock::Text { text }] })?;
                    }
                    return Ok(false);
                }
                response = self.provider.complete(
                    ModelRequest {
                        messages,
                        tools: definitions,
                    },
                    on_output,
                ) => response?,
            };
            let text = response.output.text();
            let calls: Vec<_> = response
                .output
                .content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::ToolCall { call } => Some(call.clone()),
                    _ => None,
                })
                .collect();
            self.record_message(Message::Assistant {
                content: response.output.content,
            })?;
            (self.on_event)(AgentEvent::AssistantMessage {
                text,
                streamed: response.streamed,
                final_message: calls.is_empty(),
            });
            if calls.is_empty() {
                return Ok(true);
            }
            for (index, call) in calls.iter().enumerate() {
                let id = &call.id;
                let name = &call.name;
                let raw = &call.arguments;
                (self.on_event)(AgentEvent::ToolStart {
                    id: id.clone(),
                    name: name.clone(),
                    arguments: raw.clone(),
                });
                let result = match serde_json::from_str::<Value>(raw) {
                    Ok(args) if self.selected_tools.iter().any(|tool| tool == name) => {
                        let access = self.file_access.as_ref().map_err(|error| {
                            anyhow::anyhow!("file access configuration unavailable: {error}")
                        });
                        let check = match &access {
                            Ok(access) => {
                                tools::check_file_access(access, &self.session.cwd, name, &args)
                            }
                            Err(error) => Err(anyhow::anyhow!("{error:#}")),
                        };
                        if let Err(error) = check {
                            Err(anyhow::anyhow!("file access denied: {error:#}"))
                        } else {
                            let access = access.unwrap().clone();
                            let needs_approval = matches!(name.as_str(), "write" | "edit" | "bash");
                            let key = (name.clone(), serde_json::to_string(&args)?);
                            let approved = if !needs_approval
                                || self.approved_operations.contains(&key)
                            {
                                true
                            } else {
                                match self.approval_policy {
                                    ApprovalPolicy::Allow => true,
                                    ApprovalPolicy::Deny => false,
                                    ApprovalPolicy::Ask => {
                                        if let Some(handler) = self.approval_handler.clone() {
                                            let request = ApprovalRequest {
                                                cwd: self.session.cwd.clone(),
                                                tool: name.clone(),
                                                arguments: args.clone(),
                                                shell_sandbox: self.shell_sandbox,
                                            };
                                            let decision = tokio::select! {
                                                biased;
                                                _ = wait_for_cancel(cancel) => {
                                                    self.interrupt_pending(&calls, index, false, None)?;
                                                    return Ok(false);
                                                }
                                                decision = handler(request) => decision,
                                            };
                                            match decision {
                                                ApprovalDecision::AllowOnce => true,
                                                ApprovalDecision::AllowSession => {
                                                    self.approved_operations.insert(key);
                                                    true
                                                }
                                                ApprovalDecision::Deny => false,
                                            }
                                        } else {
                                            false
                                        }
                                    }
                                }
                            };
                            if !approved {
                                Err(anyhow::anyhow!("Tool execution denied by approval policy; no action was performed."))
                            } else {
                                let result = tools::execute_cancellable(
                                    &access,
                                    &self.session.cwd,
                                    name,
                                    &args,
                                    self.shell_sandbox,
                                    cancel,
                                )
                                .await;
                                if *cancel.borrow() {
                                    let detail = result.as_ref().err().map(|e| format!("{e:#}"));
                                    self.interrupt_pending(&calls, index, true, detail.as_deref())?;
                                    return Ok(false);
                                }
                                result
                            }
                        }
                    }
                    Ok(_) => Err(anyhow::anyhow!("tool is not enabled: {name}")),
                    Err(error) => Err(error.into()),
                };
                let error = result.is_err();
                let output = result.unwrap_or_else(|error| format!("Error: {error:#}"));
                (self.on_event)(AgentEvent::ToolEnd {
                    id: id.clone(),
                    name: name.clone(),
                    error,
                    output: output.clone(),
                });
                self.record_message(Message::ToolResult {
                    result: ToolResult {
                        call_id: id.clone(),
                        output,
                        is_error: error,
                    },
                })?;
            }
        }
        bail!("tool call limit reached (50 model requests)")
    }
}

async fn wait_for_cancel(cancel: &mut tokio::sync::watch::Receiver<bool>) {
    loop {
        if *cancel.borrow_and_update() {
            return;
        }
        if cancel.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

fn system_prompt(cwd: &Path, file_access: Option<&FileAccess>) -> String {
    let mut prompt = format!("You are aster, a coding assistant working in {}. The current execution environment is {} ({}). The bash tool executes commands using {}; write commands for that shell and environment. File tools are restricted to configured directories; do not use shell commands to bypass these restrictions. Inspect relevant files before changing them. Use tools to complete the user's task, run appropriate checks, and explain results.", cwd.display(), std::env::consts::OS, std::env::consts::ARCH, tools::shell_description());
    if let Some(instructions) = file_access.and_then(|access| access.read(cwd, "AGENTS.md").ok()) {
        prompt.push_str("\n\nProject instructions (AGENTS.md):\n");
        prompt.push_str(&instructions);
    }
    prompt
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain::{AssistantMessage, BackendError, ModelResponse, ToolCall};
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    struct ApprovalTestProvider {
        calls: Mutex<VecDeque<ToolCall>>,
    }

    #[async_trait::async_trait]
    impl ModelProvider for ApprovalTestProvider {
        async fn complete(
            &self,
            request: ModelRequest,
            _: OutputHandler,
        ) -> Result<ModelResponse, BackendError> {
            let content = if matches!(request.messages.last(), Some(Message::User { .. })) {
                vec![ContentBlock::ToolCall {
                    call: self.calls.lock().unwrap().pop_front().unwrap(),
                }]
            } else {
                vec![ContentBlock::Text {
                    text: "done".into(),
                }]
            };
            Ok(ModelResponse {
                output: AssistantMessage { content },
                streamed: false,
            })
        }
    }

    fn approval_call(id: usize, name: &str, args: Value) -> ToolCall {
        ToolCall {
            id: format!("call-{id}"),
            name: name.into(),
            arguments: args.to_string(),
        }
    }

    #[tokio::test]
    async fn approval_is_exact_and_reset_with_a_new_session() {
        let dir = std::env::temp_dir().join(format!("aster-approval-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let original = serde_json::json!({"path":"file.txt","content":"allowed"});
        let changed = serde_json::json!({"path":"file.txt","content":"changed"});
        let calls = [
            original.clone(),
            original.clone(),
            original.clone(),
            changed,
            original.clone(),
            original,
        ]
        .into_iter()
        .enumerate()
        .map(|(i, args)| approval_call(i, "write", args))
        .collect();
        let provider = Arc::new(ApprovalTestProvider {
            calls: Mutex::new(calls),
        });
        let mut agent = CodingAgent::new(
            provider,
            Session::new(dir.clone()),
            None,
            None,
            vec!["write".into()],
        );
        let decisions = Arc::new(Mutex::new(VecDeque::from([
            ApprovalDecision::AllowOnce,
            ApprovalDecision::AllowSession,
            ApprovalDecision::Deny,
            ApprovalDecision::Deny,
            ApprovalDecision::Deny,
        ])));
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let answers = decisions.clone();
        let requests = prompts.clone();
        agent.set_approval_handler(Arc::new(move |request| {
            requests.lock().unwrap().push(request);
            let decision = answers.lock().unwrap().pop_front().unwrap();
            Box::pin(async move { decision })
        }));
        for _ in 0..4 {
            agent.turn("test").await.unwrap();
        }
        assert_eq!(prompts.lock().unwrap().len(), 3);
        assert_eq!(
            std::fs::read_to_string(dir.join("file.txt")).unwrap(),
            "allowed"
        );
        assert!(agent.session.messages.iter().any(|m| matches!(m, Message::ToolResult { result } if result.call_id == "call-3" && result.is_error && result.output.contains("denied"))));
        agent.clear();
        agent.turn("new session").await.unwrap();
        assert_eq!(prompts.lock().unwrap().len(), 4);
        let path = dir.join("other.jsonl");
        Session::new(dir.clone()).create_log(&path).unwrap();
        agent.switch_session(&path).unwrap();
        agent.turn("switched session").await.unwrap();
        assert_eq!(prompts.lock().unwrap().len(), 5);
        assert_eq!(prompts.lock().unwrap()[0].cwd, dir);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn explicit_policies_deny_or_allow_without_prompting() {
        let dir = std::env::temp_dir().join(format!("aster-policy-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let args = serde_json::json!({"path":"new","content":"allowed"});
        let provider = Arc::new(ApprovalTestProvider {
            calls: Mutex::new(
                vec![
                    approval_call(1, "write", args.clone()),
                    approval_call(2, "write", args),
                ]
                .into(),
            ),
        });
        let mut agent = CodingAgent::new(
            provider,
            Session::new(dir.clone()),
            None,
            None,
            vec!["write".into()],
        );
        agent.set_approval_handler(Arc::new(|_| panic!("explicit policy must not prompt")));
        agent.set_approval_policy(ApprovalPolicy::Deny);
        agent.turn("denied").await.unwrap();
        assert!(!dir.join("new").exists());
        agent.set_approval_policy(ApprovalPolicy::Allow);
        agent.turn("allowed").await.unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("new")).unwrap(), "allowed");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn approval_defaults_to_deny_without_a_handler() {
        let dir = std::env::temp_dir().join(format!("aster-deny-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("existing"), "original").unwrap();
        let calls = vec![
            approval_call(
                1,
                "write",
                serde_json::json!({"path":"new","content":"bad"}),
            ),
            approval_call(
                2,
                "edit",
                serde_json::json!({"path":"existing","old_text":"original","new_text":"bad"}),
            ),
            approval_call(
                3,
                "bash",
                serde_json::json!({"command":"echo bad > shell-file"}),
            ),
            approval_call(4, "read", serde_json::json!({"path":"existing"})),
        ]
        .into();
        let provider = Arc::new(ApprovalTestProvider {
            calls: Mutex::new(calls),
        });
        let mut agent = CodingAgent::new(
            provider,
            Session::new(dir.clone()),
            None,
            None,
            vec!["write".into(), "edit".into(), "bash".into(), "read".into()],
        );
        for _ in 0..4 {
            agent.turn("test").await.unwrap();
        }
        assert!(!dir.join("new").exists());
        assert!(!dir.join("shell-file").exists());
        assert_eq!(
            std::fs::read_to_string(dir.join("existing")).unwrap(),
            "original"
        );
        let results: Vec<_> = agent
            .session
            .messages
            .iter()
            .filter_map(|m| match m {
                Message::ToolResult { result } => Some(result),
                _ => None,
            })
            .collect();
        assert_eq!(results.len(), 4);
        assert!(results[..3]
            .iter()
            .all(|result| result.is_error && result.output.contains("denied")));
        assert!(!results[3].is_error);
        assert_eq!(results[3].output, "original");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn outside_file_is_denied_before_approval_even_in_allow_mode() {
        let base = std::env::temp_dir().join(format!("aster-scope-{}", uuid::Uuid::new_v4()));
        let dir = base.join("project");
        std::fs::create_dir_all(&dir).unwrap();
        let outside = base.join("outside.txt");
        let call = approval_call(
            1,
            "write",
            serde_json::json!({"path":outside, "content":"bad"}),
        );
        let provider = Arc::new(ApprovalTestProvider {
            calls: Mutex::new(vec![call].into()),
        });
        let mut agent = CodingAgent::new(
            provider,
            Session::new(dir),
            None,
            None,
            vec!["write".into()],
        );
        agent.set_approval_policy(ApprovalPolicy::Allow);
        agent.set_approval_handler(Arc::new(|_| {
            panic!("out-of-scope operation must not prompt")
        }));
        agent.turn("test").await.unwrap();
        assert!(!outside.exists());
        assert!(agent.session.messages.iter().any(|message| matches!(message,
            Message::ToolResult { result } if result.is_error && result.output.contains("outside allowed write directories"))));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn restored_session_cannot_expand_file_roots_or_read_external_instructions() {
        let base =
            std::env::temp_dir().join(format!("aster-restored-scope-{}", uuid::Uuid::new_v4()));
        let work = base.join("project");
        let outside = base.join("outside");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret"), "private").unwrap();
        std::fs::write(outside.join("AGENTS.md"), "external instruction").unwrap();
        let call = approval_call(1, "read", serde_json::json!({"path":"secret"}));
        let provider = Arc::new(ApprovalTestProvider {
            calls: Mutex::new(vec![call].into()),
        });
        let mut agent = CodingAgent::new(
            provider,
            Session::new(outside.clone()),
            None,
            None,
            vec!["read".into()],
        );
        agent.set_file_access(FileAccess::new(&work, &[], &[]).unwrap());
        assert!(!system_prompt(&outside, agent.file_access.as_ref().ok())
            .contains("external instruction"));
        agent.turn("test").await.unwrap();
        assert!(agent.session.messages.iter().any(|message| matches!(message,
            Message::ToolResult { result } if result.is_error && result.output.contains("outside allowed read directories"))));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn cancelling_while_approval_pending_never_executes() {
        let dir = std::env::temp_dir().join(format!("aster-pending-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let call = approval_call(
            1,
            "write",
            serde_json::json!({"path":"new","content":"bad"}),
        );
        let provider = Arc::new(ApprovalTestProvider {
            calls: Mutex::new(vec![call].into()),
        });
        let mut agent = CodingAgent::new(
            provider,
            Session::new(dir.clone()),
            None,
            None,
            vec!["write".into()],
        );
        let ready = Arc::new(tokio::sync::Notify::new());
        let notify = ready.clone();
        agent.set_approval_handler(Arc::new(move |_| {
            notify.notify_one();
            Box::pin(std::future::pending())
        }));
        let (sender, mut cancel) = tokio::sync::watch::channel(false);
        let (result, ()) = tokio::join!(agent.turn_cancellable("test", &mut cancel), async {
            ready.notified().await;
            sender.send(true).unwrap();
        });
        assert!(!result.unwrap());
        assert!(!dir.join("new").exists());
        assert!(
            matches!(agent.session.messages.last(), Some(Message::ToolResult { result }) if result.is_error && result.output.contains("not executed"))
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    struct CancelTestProvider {
        count: AtomicUsize,
        started: Arc<tokio::sync::Notify>,
        tool_command: Option<String>,
    }

    #[async_trait::async_trait]
    impl ModelProvider for CancelTestProvider {
        async fn complete(
            &self,
            _: ModelRequest,
            output: OutputHandler,
        ) -> Result<ModelResponse, BackendError> {
            if self.count.fetch_add(1, Ordering::SeqCst) == 0 {
                if let Some(command) = &self.tool_command {
                    return Ok(ModelResponse {
                        output: AssistantMessage {
                            content: vec![ContentBlock::ToolCall {
                                call: ToolCall {
                                    id: "call-1".into(),
                                    name: "bash".into(),
                                    arguments: serde_json::json!({"command": command}).to_string(),
                                },
                            }],
                        },
                        streamed: false,
                    });
                }
                output("部分回复".into());
                self.started.notify_one();
                std::future::pending().await
            } else {
                Ok(ModelResponse {
                    output: AssistantMessage {
                        content: vec![ContentBlock::Text {
                            text: "继续完成".into(),
                        }],
                    },
                    streamed: false,
                })
            }
        }
    }

    #[tokio::test]
    async fn cancellation_preserves_partial_reply_and_allows_next_turn() {
        let dir = std::env::temp_dir().join(format!("aster-cancel-{}", uuid::Uuid::new_v4()));
        let started = Arc::new(tokio::sync::Notify::new());
        let provider = Arc::new(CancelTestProvider {
            count: AtomicUsize::new(0),
            started: started.clone(),
            tool_command: None,
        });
        let mut agent = CodingAgent::new(
            provider,
            Session::new(dir.clone()),
            Some(dir.clone()),
            None,
            vec![],
        );
        let (sender, mut cancel) = tokio::sync::watch::channel(false);
        let (result, ()) = tokio::join!(agent.turn_cancellable("first", &mut cancel), async {
            started.notified().await;
            sender.send(true).unwrap();
        });
        assert!(!result.unwrap());
        assert!(
            matches!(agent.session.messages.last(), Some(Message::Assistant { content }) if matches!(&content[..], [ContentBlock::Text { text }] if text == "部分回复"))
        );
        let path = agent.session_path().unwrap().to_owned();
        assert_eq!(
            Session::load(&path).unwrap().messages,
            agent.session.messages
        );
        agent.turn("next").await.unwrap();
        assert!(
            matches!(agent.session.messages.last(), Some(Message::Assistant { content }) if matches!(&content[..], [ContentBlock::Text { text }] if text == "继续完成"))
        );
        assert_eq!(
            Session::load(&path).unwrap().messages,
            agent.session.messages
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_during_tool_records_interruption_without_rerunning() {
        let dir = std::env::temp_dir().join(format!("aster-cancel-tool-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let provider = Arc::new(CancelTestProvider {
            count: AtomicUsize::new(0),
            started: Arc::new(tokio::sync::Notify::new()),
            tool_command: Some(
                "(sleep 1; echo finished > finished) & echo started >> runs; wait".into(),
            ),
        });
        let mut agent = CodingAgent::new(
            provider,
            Session::new(dir.clone()),
            Some(dir.clone()),
            None,
            vec!["bash".into()],
        );
        agent.set_approval_policy(ApprovalPolicy::Allow);
        let (sender, mut cancel) = tokio::sync::watch::channel(false);
        let (result, ()) = tokio::join!(agent.turn_cancellable("first", &mut cancel), async {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while !dir.join("runs").exists() {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            sender.send(true).unwrap();
        });
        assert!(!result.unwrap());
        assert!(
            matches!(agent.session.messages.last(), Some(Message::ToolResult { result }) if result.is_error && result.output.contains("interrupted"))
        );
        let path = agent.session_path().unwrap().to_owned();
        agent.turn("next").await.unwrap();
        assert_eq!(
            Session::load(&path).unwrap().messages,
            agent.session.messages
        );
        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        assert!(!dir.join("finished").exists());
        assert_eq!(
            std::fs::read_to_string(dir.join("runs")).unwrap(),
            "started\n"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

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
                output: AssistantMessage {
                    content: vec![ContentBlock::Text {
                        text: "hello".into(),
                    }],
                },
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
        let Message::System { text } = &requests[0].messages[0] else {
            panic!("expected system prompt");
        };
        assert!(text.contains(std::env::consts::OS));
        assert!(text.contains(std::env::consts::ARCH));
        assert!(text.contains(tools::shell_description()));
        let shell_tool = tools::definitions()
            .into_iter()
            .find(|tool| tool.name == "bash")
            .unwrap();
        assert!(shell_tool.description.contains(tools::shell_description()));
        assert_eq!(requests[0].tools.len(), 1);
        assert_eq!(requests[0].tools[0].name, "read");
        assert_eq!(
            requests[0].messages.last().unwrap(),
            &Message::User {
                text: "question".into()
            }
        );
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
        session.messages.push(Message::User { text: "run".into() });
        session.messages.push(Message::Assistant {
            content: vec![ContentBlock::ToolCall {
                call: ToolCall {
                    id: "call-1".into(),
                    name: "bash".into(),
                    arguments: "{}".into(),
                },
            }],
        });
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
        assert!(
            matches!(&messages[3], Message::ToolResult { result } if result.call_id == "call-1" && result.output.contains("unknown"))
        );
        assert_eq!(
            messages[4],
            Message::User {
                text: "continue".into()
            }
        );
        assert_eq!(Session::load(&path).unwrap().messages.len(), 5);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn switching_session_changes_model_context() {
        let dir = std::env::temp_dir().join(format!("aster-switch-{}", uuid::Uuid::new_v4()));
        let mut saved = Session::new(dir.clone());
        saved.messages.push(Message::User {
            text: "old task".into(),
        });
        saved.messages.push(Message::Assistant {
            content: vec![ContentBlock::Text {
                text: "old answer".into(),
            }],
        });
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
        assert_eq!(
            requests[0].messages[1],
            Message::User {
                text: "old task".into()
            }
        );
        assert_eq!(
            requests[0].messages[2],
            Message::Assistant {
                content: vec![ContentBlock::Text {
                    text: "old answer".into()
                }]
            }
        );
        assert_eq!(
            requests[0].messages[3],
            Message::User {
                text: "next".into()
            }
        );
        assert_eq!(Session::load(&path).unwrap().messages.len(), 4);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
