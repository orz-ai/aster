use std::sync::Arc;
use std::time::Instant;

use domain::{AgentRunner, AgentTask, HarnessEvent, RunResult, RunStatus};
use tokio::sync::broadcast;
use tokio::time::{timeout, Duration};
use tracing::instrument;
use uuid::Uuid;

pub struct Runner {
    agent: Arc<dyn AgentRunner>,
    events: broadcast::Sender<HarnessEvent>,
}

impl Runner {
    pub fn new(agent: Arc<dyn AgentRunner>) -> (Self, broadcast::Receiver<HarnessEvent>) {
        let (events, receiver) = broadcast::channel(256);
        (Self { agent, events }, receiver)
    }

    #[instrument(skip(self, task), fields(case_id = %task.case.id))]
    pub async fn run(&self, task: AgentTask) -> RunResult {
        let started_at = time::OffsetDateTime::now_utc();
        let start = Instant::now();
        let timeout_ms = task.case.timeout_ms;
        let run_id = if task.run_id == Uuid::nil() {
            Uuid::new_v4()
        } else {
            task.run_id
        };
        let _ = self.events.send(HarnessEvent::RunStarted {
            run_id,
            case_id: task.case.id.clone(),
        });

        let event_sender = self.events.clone();
        let output_run_id = run_id;
        let on_output = Arc::new(move |chunk| {
            let _ = event_sender.send(HarnessEvent::Output {
                run_id: output_run_id,
                chunk,
            });
        });
        let mut task = task;
        task.run_id = run_id;
        let result = timeout(
            Duration::from_millis(timeout_ms),
            self.agent.run(task.clone(), on_output),
        )
        .await;
        let (status, output, error) = match result {
            Ok(Ok(output)) => (RunStatus::Passed, Some(output), None),
            Ok(Err(error)) => (RunStatus::Error, None, Some(error.to_string())),
            Err(_) => (
                RunStatus::TimedOut,
                None,
                Some(format!("timed out after {timeout_ms}ms")),
            ),
        };
        let result = RunResult {
            run_id,
            case_id: task.case.id,
            status,
            output,
            error,
            started_at,
            duration_ms: start.elapsed().as_millis() as u64,
        };
        let _ = self.events.send(HarnessEvent::RunFinished(result.clone()));
        result
    }
}
