use serde::{Deserialize, Serialize};

use crate::model::{RunId, RunResult};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum HarnessEvent {
    RunStarted {
        run_id: RunId,
        case_id: String,
    },
    Output {
        run_id: RunId,
        chunk: String,
    },
    Agent {
        run_id: RunId,
        event: AgentEvent,
    },
    RunFinished(RunResult),
    Log {
        run_id: Option<RunId>,
        message: String,
    },
}

/// Presentation-independent events from an interactive agent turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum AgentEvent {
    TextDelta(String),
    ContextCompacting(bool),
    PlanUpdated(crate::Plan),
    ContextUsage {
        #[serde(default)]
        billing: crate::Billing,
        estimated_tokens: usize,
        window: Option<usize>,
        window_is_fallback: bool,
        last_input_tokens: Option<u64>,
        last_output_tokens: Option<u64>,
        compacted: bool,
    },
    AssistantMessage {
        text: String,
        streamed: bool,
        final_message: bool,
    },
    ToolStart {
        id: String,
        name: String,
        arguments: String,
    },
    ToolEnd {
        id: String,
        name: String,
        error: bool,
        output: String,
    },
}
