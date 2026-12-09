mod streaming;

use async_trait::async_trait;
use domain::{
    AgentRunner, AgentTask, BackendError, ModelProvider, ModelRequest, ModelResponse, OutputHandler,
};
use serde_json::{json, Value};

/// OpenAI-compatible transport, shared by interactive and one-shot agents.
pub struct OpenAiProvider {
    api_key: String,
    base_url: String,
    client: reqwest::Client,
    model: String,
}

impl OpenAiProvider {
    /// Reads provider settings without requiring credentials until a request is made.
    pub fn from_env(model: Option<String>) -> Result<Self, BackendError> {
        Self::new(
            model
                .or_else(|| std::env::var("OPENAI_MODEL").ok())
                .unwrap_or_default(),
            std::env::var("OPENAI_BASE_URL").unwrap_or_else(|_| "https://api.openai.com/v1".into()),
            Some(std::env::var("OPENAI_API_KEY").unwrap_or_default()),
        )
    }

    pub fn new(
        model: String,
        base_url: String,
        api_key: Option<String>,
    ) -> Result<Self, BackendError> {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(120))
            .build()
            .map_err(|error| BackendError::Request(error.to_string()))?;
        Ok(Self {
            api_key: api_key.unwrap_or_default(),
            model,
            base_url: base_url.trim_end_matches('/').to_owned(),
            client,
        })
    }

    pub fn model(&self) -> &str {
        if self.model.is_empty() {
            "未配置模型"
        } else {
            &self.model
        }
    }

    fn validate(&self) -> Result<(), BackendError> {
        if self.model.is_empty() {
            return Err(BackendError::NotConfigured(
                "请设置 OPENAI_MODEL 或使用 --model".into(),
            ));
        }
        Ok(())
    }
}

#[async_trait]
impl ModelProvider for OpenAiProvider {
    async fn complete(
        &self,
        request: ModelRequest,
        on_output: OutputHandler,
    ) -> Result<ModelResponse, BackendError> {
        self.validate()?;
        let mut body = json!({"model": self.model, "stream": true, "messages": request.messages});
        if !request.tools.is_empty() {
            let tools: Vec<_> = request.tools.into_iter().map(|tool| json!({
                "type":"function",
                "function":{"name":tool.name,"description":tool.description,"parameters":tool.parameters}
            })).collect();
            body["tools"] = json!(tools);
        }
        let request = self
            .client
            .post(format!("{}/chat/completions", self.base_url));
        let request = if self.api_key.is_empty() {
            request
        } else {
            request.bearer_auth(&self.api_key)
        };
        let response = request
            .json(&body)
            .send()
            .await
            .map_err(|error| BackendError::Request(format!("send model request: {error}")))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(BackendError::Request(format!(
                "model request failed ({status}): {body}"
            )));
        }
        let (message, streamed) = streaming::read_message(response, &on_output)
            .await
            .map_err(|error| BackendError::Request(format!("{error:#}")))?;
        Ok(ModelResponse {
            output: Value::Object(message),
            streamed,
        })
    }
}

/// One-shot adapter retained for the existing `ask` command.
pub struct OpenAiCompatibleAgent {
    provider: OpenAiProvider,
}

impl OpenAiCompatibleAgent {
    pub fn from_env() -> Result<Self, BackendError> {
        let provider = OpenAiProvider::from_env(None)?;
        provider.validate()?;
        Ok(Self { provider })
    }
    pub fn new(provider: OpenAiProvider) -> Result<Self, BackendError> {
        provider.validate()?;
        Ok(Self { provider })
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
        let prompt = task
            .case
            .input
            .get("message")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| task.case.input.to_string());
        let response = self
            .provider
            .complete(
                ModelRequest {
                    messages: vec![json!({"role":"user","content":prompt})],
                    tools: Vec::new(),
                },
                on_output.clone(),
            )
            .await?;
        let content = response
            .output
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if !response.streamed && !content.is_empty() {
            on_output(content.clone());
        }
        Ok(json!({ "message": content }))
    }
}
