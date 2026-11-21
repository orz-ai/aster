use domain::{HarnessEvent, RunStatus};

pub(crate) fn describe_event(event: HarnessEvent) -> String {
    match event {
        HarnessEvent::RunStarted { case_id, .. } => format!("Run started: {case_id}"),
        HarnessEvent::RunFinished(result) => format!(
            "Run finished: {} in {} ms",
            run_status_label(&result.status),
            result.duration_ms
        ),
        HarnessEvent::Output { chunk, .. } => format!("Output: {chunk}"),
        HarnessEvent::Log { message, .. } => message,
    }
}

pub(crate) fn run_status_label(status: &RunStatus) -> &'static str {
    match status {
        RunStatus::Passed => "Passed",
        RunStatus::Failed => "Failed",
        RunStatus::TimedOut => "Timed out",
        RunStatus::Cancelled => "Cancelled",
        RunStatus::Error => "Error",
    }
}

pub(crate) fn run_status_color(status: &RunStatus) -> u32 {
    match status {
        RunStatus::Passed => 0x22c55e,
        RunStatus::Failed | RunStatus::TimedOut | RunStatus::Cancelled | RunStatus::Error => 0xf87171,
    }
}
