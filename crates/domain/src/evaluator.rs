use async_trait::async_trait;
use serde_json::Value;
use thiserror::Error;

use crate::model::TestCase;

#[derive(Debug, Error)]
pub enum EvaluationError {
    #[error("evaluation failed: {0}")]
    Failed(String),
}

#[async_trait]
pub trait Evaluator: Send + Sync {
    async fn evaluate(&self, case: &TestCase, output: &Value) -> Result<bool, EvaluationError>;
}
