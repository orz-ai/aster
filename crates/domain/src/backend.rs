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
    pub messages: Vec<Value>,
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
    pub output: Value,
    /// Whether text was already delivered through the output handler.
    pub streamed: bool,
}

#[derive(Debug, Error)]
pub enum BackendError {
    #[error("backend request failed: {0}")]
    Request(String),
    #[error("backend is not configured: {0}")]
    NotConfigured(String),
}

#[async_trait]
pub trait ModelProvider: Send + Sync {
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
