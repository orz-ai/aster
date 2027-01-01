use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::{event::AgentEvent, model::AgentTask};

pub type OutputHandler = Arc<dyn Fn(String) + Send + Sync>;
pub type AgentEventHandler = Arc<dyn Fn(AgentEvent) + Send + Sync>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelRequest {
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDefinition>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelResponse {
    pub output: AssistantMessage,
    #[serde(default)]
    pub usage: Option<ModelUsage>,
    /// Whether text was already delivered through the output handler.
    pub streamed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ModelUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    /// Already included in input_tokens.
    pub cached_tokens: Option<u64>,
    pub nano_usd: Option<u64>,
    pub estimated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Message {
    System {
        text: String,
    },
    User {
        text: String,
    },
    UserImages {
        text: String,
        images: Vec<ImageAttachment>,
    },
    Assistant {
        content: Vec<ContentBlock>,
    },
    ToolResult {
        result: ToolResult,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageAttachment {
    pub media_type: String,
    pub data_base64: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContentBlock {
    Text { text: String },
    ToolCall { call: ToolCall },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// The model's raw arguments; invalid JSON must remain available to the tool loop.
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolResult {
    pub call_id: String,
    pub output: String,
    pub is_error: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssistantMessage {
    pub content: Vec<ContentBlock>,
}

impl AssistantMessage {
    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }
}

#[derive(Debug, Error)]
pub enum BackendError {
    #[error("backend request failed: {0}")]
    Request(String),
    #[error("backend is not configured: {0}")]
    NotConfigured(String),
    #[error("model context window exceeded")]
    ContextLimit,
    #[error("model request timed out: {0}")]
    Timeout(String),
    #[error("model rate limit (HTTP {status}): {detail}")]
    RateLimited { status: u16, detail: String },
    #[error("model authentication or permission denied (HTTP {status})")]
    Authentication { status: u16 },
    #[error("model server error (HTTP {status}): {detail}")]
    Server { status: u16, detail: String },
    #[error("model network error: {0}")]
    Network(String),
    #[error("model request rejected (HTTP {status})")]
    Http { status: u16 },
}

#[async_trait]
pub trait ModelProvider: Send + Sync {
    /// Stable non-secret identity for derived context caches; None disables
    /// persistence and reuse across provider replacements or restarts.
    fn context_cache_identity(&self) -> Option<String> {
        None
    }

    async fn complete(
        &self,
        request: ModelRequest,
        on_output: OutputHandler,
    ) -> Result<ModelResponse, BackendError>;
}

#[async_trait]
pub trait AgentRunner: Send + Sync {
    async fn run(&self, task: AgentTask, on_output: OutputHandler) -> Result<Value, BackendError>;

    async fn run_with_events(
        &self,
        task: AgentTask,
        on_event: AgentEventHandler,
    ) -> Result<Value, BackendError> {
        self.run(
            task,
            Arc::new(move |text| on_event(AgentEvent::TextDelta(text))),
        )
        .await
    }
}
