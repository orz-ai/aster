use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;
use uuid::Uuid;

pub type RunId = Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestCase {
    pub id: String,
    pub input: Value,
    #[serde(default)]
    pub expected: Option<Value>,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default)]
    pub tags: Vec<String>,
}

fn default_timeout_ms() -> u64 {
    60_000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentTask {
    pub run_id: RunId,
    pub case: TestCase,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum RunStatus {
    Passed,
    Failed,
    TimedOut,
    Cancelled,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunResult {
    pub run_id: RunId,
    pub case_id: String,
    pub status: RunStatus,
    pub output: Option<Value>,
    pub error: Option<String>,
    pub started_at: OffsetDateTime,
    pub duration_ms: u64,
}
