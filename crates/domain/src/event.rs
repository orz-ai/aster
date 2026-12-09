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
    RunFinished(RunResult),
    Log {
        run_id: Option<RunId>,
        message: String,
    },
}

/// Presentation-independent events from an interactive agent turn.
#[derive(Debug, Clone)]
pub enum AgentEvent {
    TextDelta(String),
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
