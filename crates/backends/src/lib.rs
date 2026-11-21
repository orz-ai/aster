use async_trait::async_trait;
use domain::{AgentRunner, AgentTask, BackendError, OutputHandler};
use futures_util::StreamExt;
use serde_json::{json, Value};

pub struct OpenAiCompatibleAgent {
    api_key: String,
    base_url: String,
    client: reqwest::Client,
    model: String,
}

impl OpenAiCompatibleAgent {
    pub fn from_env() -> Result<Self, BackendError> {
        let api_key = std::env::var("OPENAI_API_KEY")
            .map_err(|_| BackendError::NotConfigured("set OPENAI_API_KEY".into()))?;
        let model = std::env::var("OPENAI_MODEL")
            .map_err(|_| BackendError::NotConfigured("set OPENAI_MODEL".into()))?;
        let base_url = std::env::var("OPENAI_BASE_URL")
            .unwrap_or_else(|_| "https://api.openai.com/v1".into())
            .trim_end_matches('/')
            .to_owned();

        Ok(Self {
            api_key,
            base_url,
            client: reqwest::Client::new(),
            model,
        })
    }

    fn prompt(task: &AgentTask) -> String {
        task.case
            .input
            .get("message")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| task.case.input.to_string())
    }
}

pub struct MockAgent;

#[async_trait]
impl AgentRunner for MockAgent {
    async fn run(&self, task: AgentTask, on_output: OutputHandler) -> Result<Value, BackendError> {
        on_output(task.case.input.to_string());
        Ok(task.case.input)
    }
}

#[async_trait]
impl AgentRunner for OpenAiCompatibleAgent {
    async fn run(&self, task: AgentTask, on_output: OutputHandler) -> Result<Value, BackendError> {
        let response = self
            .client
            .post(format!("{}/chat/completions", self.base_url))
            .bearer_auth(&self.api_key)
            .json(&json!({
                "model": self.model,
                "stream": true,
                "messages": [{ "role": "user", "content": Self::prompt(&task) }],
            }))
            .send()
            .await
            .map_err(|error| BackendError::Request(error.to_string()))?;

        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            return Err(BackendError::Request(format!("OpenAI-compatible API returned {status}: {body}")));
        }

        let mut output = String::new();
        let mut pending = String::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|error| BackendError::Request(error.to_string()))?;
            pending.push_str(&String::from_utf8_lossy(&chunk));

            while let Some(line_end) = pending.find('\n') {
                let line = pending[..line_end].trim().to_owned();
                pending.drain(..=line_end);
                let Some(data) = line.strip_prefix("data:") else {
                    continue;
                };
                let data = data.trim();
                if data == "[DONE]" {
                    return Ok(json!({ "message": output }));
                }
                let value: Value = serde_json::from_str(data)
                    .map_err(|error| BackendError::Request(format!("invalid streaming response: {error}")))?;
                if let Some(content) = value
                    .pointer("/choices/0/delta/content")
                    .and_then(Value::as_str)
                {
                    output.push_str(content);
                    on_output(content.to_owned());
                }
            }
        }

        Ok(json!({ "message": output }))
    }
}
