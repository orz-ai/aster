use async_trait::async_trait;
use domain::{AgentRunner, AgentTask, BackendError};
use serde_json::Value;

pub struct MockAgent;

#[async_trait]
impl AgentRunner for MockAgent {
    async fn run(&self, task: AgentTask) -> Result<Value, BackendError> {
        Ok(task.case.input)
    }
}
