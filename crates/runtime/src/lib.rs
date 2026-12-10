use std::sync::Arc;
use std::time::Instant;

use domain::evaluator::EvaluationError;
use domain::{AgentRunner, AgentTask, Evaluator, HarnessEvent, RunResult, RunStatus, TestCase};
use serde_json::Value;
use tokio::sync::broadcast;
use tokio::time::{timeout, Duration};
use tracing::instrument;
use uuid::Uuid;

pub mod agent;
pub mod coding_runner;
pub mod file_access;
pub mod tools;

pub use agent::{
    AgentEventHandler, ApprovalDecision, ApprovalHandler, ApprovalPolicy, ApprovalRequest,
    CodingAgent,
};
pub use coding_runner::CodingAgentRunner;
pub use file_access::FileAccess;
pub use tools::ShellSandbox;

pub struct Runner {
    agent: Arc<dyn AgentRunner>,
    events: broadcast::Sender<HarnessEvent>,
    evaluator: Arc<dyn Evaluator>,
}

/// Compares output with the expected JSON value when a case defines one.
pub struct ExactMatchEvaluator;

#[async_trait::async_trait]
impl Evaluator for ExactMatchEvaluator {
    async fn evaluate(&self, case: &TestCase, output: &Value) -> Result<bool, EvaluationError> {
        Ok(case
            .expected
            .as_ref()
            .is_none_or(|expected| expected == output))
    }
}

impl Runner {
    pub fn new(agent: Arc<dyn AgentRunner>) -> (Self, broadcast::Receiver<HarnessEvent>) {
        Self::with_evaluator(agent, Arc::new(ExactMatchEvaluator))
    }

    pub fn with_evaluator(
        agent: Arc<dyn AgentRunner>,
        evaluator: Arc<dyn Evaluator>,
    ) -> (Self, broadcast::Receiver<HarnessEvent>) {
        let (events, receiver) = broadcast::channel(256);
        (
            Self {
                agent,
                events,
                evaluator,
            },
            receiver,
        )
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
        let on_event = Arc::new(move |event: domain::AgentEvent| {
            let text = match &event {
                domain::AgentEvent::TextDelta(text) => Some(text.clone()),
                domain::AgentEvent::AssistantMessage {
                    text,
                    streamed: false,
                    ..
                } if !text.is_empty() => Some(text.clone()),
                _ => None,
            };
            if let Some(chunk) = text {
                let _ = event_sender.send(HarnessEvent::Output {
                    run_id: output_run_id,
                    chunk,
                });
            }
            if !matches!(event, domain::AgentEvent::TextDelta(_)) {
                let _ = event_sender.send(HarnessEvent::Agent {
                    run_id: output_run_id,
                    event,
                });
            }
        });
        let mut task = task;
        task.run_id = run_id;
        let result = timeout(
            Duration::from_millis(timeout_ms),
            self.agent.run_with_events(task.clone(), on_event),
        )
        .await;
        let (status, output, error) = match result {
            Ok(Ok(output)) => {
                let remaining = Duration::from_millis(timeout_ms).saturating_sub(start.elapsed());
                match timeout(remaining, self.evaluator.evaluate(&task.case, &output)).await {
                    Ok(Ok(true)) => (RunStatus::Passed, Some(output), None),
                    Ok(Ok(false)) => (RunStatus::Failed, Some(output), None),
                    Ok(Err(error)) => (RunStatus::Error, Some(output), Some(error.to_string())),
                    Err(_) => (
                        RunStatus::TimedOut,
                        Some(output),
                        Some(format!("timed out after {timeout_ms}ms")),
                    ),
                }
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use domain::{BackendError, OutputHandler};
    use serde_json::json;

    struct FixedAgent;
    #[async_trait::async_trait]
    impl AgentRunner for FixedAgent {
        async fn run(&self, _: AgentTask, _: OutputHandler) -> Result<Value, BackendError> {
            Ok(json!({"answer": 42}))
        }
    }

    struct SlowEvaluator;
    #[async_trait::async_trait]
    impl Evaluator for SlowEvaluator {
        async fn evaluate(&self, _: &TestCase, _: &Value) -> Result<bool, EvaluationError> {
            tokio::time::sleep(Duration::from_millis(100)).await;
            Ok(true)
        }
    }

    fn task(expected: Option<Value>) -> AgentTask {
        AgentTask {
            run_id: Uuid::new_v4(),
            case: TestCase {
                id: "case".into(),
                input: json!({}),
                expected,
                timeout_ms: 1000,
                tags: vec![],
            },
        }
    }

    #[tokio::test]
    async fn runner_evaluates_expected_output() {
        let (runner, _) = Runner::new(Arc::new(FixedAgent));
        assert!(matches!(
            runner.run(task(Some(json!({"answer":42})))).await.status,
            RunStatus::Passed
        ));
        let failed = runner.run(task(Some(json!({"answer":0})))).await;
        assert!(matches!(failed.status, RunStatus::Failed));
        assert_eq!(failed.output, Some(json!({"answer":42})));
        assert!(matches!(
            runner.run(task(None)).await.status,
            RunStatus::Passed
        ));
    }

    #[tokio::test]
    async fn evaluation_respects_the_run_timeout() {
        let (runner, _) = Runner::with_evaluator(Arc::new(FixedAgent), Arc::new(SlowEvaluator));
        let mut case = task(Some(json!({"answer": 42})));
        case.case.timeout_ms = 10;
        let result = runner.run(case).await;
        assert!(matches!(result.status, RunStatus::TimedOut));
        assert_eq!(result.output, Some(json!({"answer": 42})));
    }
}
