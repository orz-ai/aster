use std::sync::Arc;

use gpui::{div, rgb, Context, IntoElement, Render, Window};
use gpui::prelude::*;
use backends::{MockAgent, OpenAiCompatibleAgent};
use domain::{AgentRunner, AgentTask, RunResult, RunStatus, TestCase};
use runtime::Runner;
use serde_json::json;
use uuid::Uuid;

use crate::{components, events::describe_event, theme};

#[derive(Default)]
pub(crate) struct Dashboard {
    pub(crate) is_running: bool,
    pub(crate) completed_runs: u32,
    pub(crate) passed_runs: u32,
    pub(crate) latest_result: Option<RunResult>,
    pub(crate) event_lines: Vec<String>,
    pub(crate) persistence_error: Option<String>,
}

impl Dashboard {
    pub(crate) fn run_smoke(&mut self, cx: &mut Context<Self>) {
        self.run_task(
            Arc::new(MockAgent),
            AgentTask {
                run_id: Uuid::new_v4(),
                case: TestCase {
                    id: "smoke".into(),
                    input: json!({ "message": "hello" }),
                    expected: None,
                    timeout_ms: 1_000,
                    tags: vec!["smoke".into()],
                },
            },
            cx,
        );
    }

    pub(crate) fn run_configured_assistant(&mut self, cx: &mut Context<Self>) {
        let agent = match OpenAiCompatibleAgent::from_env() {
            Ok(agent) => Arc::new(agent),
            Err(error) => {
                self.persistence_error = Some(error.to_string());
                self.event_lines.push(format!("Assistant configuration error: {error}"));
                cx.notify();
                return;
            }
        };
        self.run_task(
            agent,
            AgentTask {
                run_id: Uuid::new_v4(),
                case: TestCase {
                    id: "assistant-demo".into(),
                    input: json!({ "message": "Introduce yourself in one concise sentence." }),
                    expected: None,
                    timeout_ms: 120_000,
                    tags: vec!["assistant".into()],
                },
            },
            cx,
        );
    }

    fn run_task(&mut self, agent: Arc<dyn AgentRunner>, task: AgentTask, cx: &mut Context<Self>) {
        if self.is_running {
            return;
        }
        self.is_running = true;
        self.persistence_error = None;
        self.event_lines = vec!["Starting smoke case…".into()];
        cx.notify();

        let (runner, mut events) = Runner::new(agent);

        // MockAgent completes immediately. Real backends will move this work to
        // a background task so network or process execution never blocks GPUI.
        let runtime = match tokio::runtime::Runtime::new() {
            Ok(runtime) => runtime,
            Err(error) => {
                self.is_running = false;
                self.event_lines.push(format!("Failed to start runtime: {error}"));
                cx.notify();
                return;
            }
        };
        let result = runtime.block_on(runner.run(task));
        let persistence = runtime.block_on(storage::append_jsonl(
            "harness-results.jsonl",
            &result,
        ));

        while let Ok(event) = events.try_recv() {
            self.event_lines.push(describe_event(event));
        }
        if let Err(error) = persistence {
            self.persistence_error = Some(error.to_string());
            self.event_lines.push(format!("Could not save result: {error}"));
        } else {
            self.event_lines.push("Saved result to harness-results.jsonl".into());
        }

        self.completed_runs += 1;
        if matches!(&result.status, RunStatus::Passed) {
            self.passed_runs += 1;
        }
        self.latest_result = Some(result);
        self.is_running = false;
        cx.notify();
    }
}

impl Render for Dashboard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .bg(rgb(theme::BACKGROUND))
            .text_color(rgb(theme::TEXT))
            .child(components::sidebar())
            .child(components::main_panel(self, cx))
    }
}
