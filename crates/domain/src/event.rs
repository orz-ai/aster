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
