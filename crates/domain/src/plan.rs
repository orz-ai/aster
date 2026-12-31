use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Pending,
    InProgress,
    Completed,
    Blocked,
    Cancelled,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    pub text: String,
    pub status: StepStatus,
    #[serde(default)]
    pub reason: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Plan {
    pub steps: Vec<PlanStep>,
}
impl Plan {
    pub fn validate(&self) -> Result<(), String> {
        if self.steps.is_empty() || self.steps.len() > 32 {
            return Err("expected 1 to 32 steps".into());
        }
        if self
            .steps
            .iter()
            .filter(|s| s.status == StepStatus::InProgress)
            .count()
            > 1
        {
            return Err("only one step may be in progress".into());
        }
        for s in &self.steps {
            if s.text.trim().is_empty() || s.text.len() > 500 {
                return Err("invalid step text".into());
            }
            if s.status == StepStatus::Blocked
                && s.reason.as_ref().is_none_or(|r| r.trim().is_empty())
            {
                return Err("blocked step requires a reason".into());
            }
            if s.reason.as_ref().is_some_and(|r| r.len() > 1000) {
                return Err("reason too long".into());
            }
        }
        Ok(())
    }
}
