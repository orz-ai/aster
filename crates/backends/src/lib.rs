mod pricing;
mod responses;
mod retry;
mod streaming;

pub use responses::ResponsesProvider;

use async_trait::async_trait;
use domain::{
    AgentRunner, AgentTask, AssistantMessage, BackendError, ContentBlock, Message, ModelProvider,
    ModelRequest, ModelResponse, OutputHandler, ToolCall,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

fn context_identity(parts: &[&str]) -> String {
    let bytes = serde_json::to_vec(parts).expect("string identity can be serialized");
    format!("{:x}", Sha256::digest(bytes))
}

/// OpenAI-compatible transport, shared by interactive and one-shot agents.
pub struct OpenAiProvider {
    usage_unsupported: std::sync::atomic::AtomicBool,
    api_key: String,
    base_url: String,
    client: reqwest::Client,
    model: String,
}

#[cfg(test)]
fn model_request_error(error: reqwest::Error) -> BackendError {
    retry::network_error(error, "send model request")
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
            usage_unsupported: Default::default(),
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
    fn context_cache_identity(&self) -> Option<String> {
        (!self.model.is_empty())
            .then(|| context_identity(&["chat-completions", &self.base_url, &self.model]))
    }

    async fn complete(
        &self,
        request: ModelRequest,
        on_output: OutputHandler,
    ) -> Result<ModelResponse, BackendError> {
        self.validate()?;
        let messages: Vec<Value> = request.messages.iter().map(openai_message).collect();
        let mut body = json!({"model": self.model, "stream": true, "messages": messages});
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
        let response = retry::send_chat(request, &body, &self.usage_unsupported).await?;
        let (message, streamed, mut usage) = streaming::read_message(response, &on_output)
            .await
            .map_err(retry::stream_error)?;
        if let Some(u) = usage.as_mut() {
            pricing::price(u, &self.base_url, &self.model);
        }
        Ok(ModelResponse {
            output: parse_assistant(&Value::Object(message)).map_err(|error| {
                BackendError::Request(format!("invalid model response: {error:#}"))
            })?,
            streamed,
            usage,
        })
    }
}

fn openai_message(message: &Message) -> Value {
    match message {
        Message::System { text } => json!({"role":"system","content":text}),
        Message::User { text } => json!({"role":"user","content":text}),
        Message::UserImages { text, images } => {
            let mut content = Vec::new();
            if !text.is_empty() {
                content.push(json!({"type":"text","text":text}));
            }
            content.extend(images.iter().map(|image| json!({"type":"image_url","image_url":{"url":format!("data:{};base64,{}", image.media_type, image.data_base64)}})));
            json!({"role":"user","content":content})
        }
        Message::ToolResult { result } => {
            json!({"role":"tool","tool_call_id":result.call_id,"content":result.output})
        }
        Message::Assistant { content } => {
            let text: String = content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            let calls: Vec<Value> = content.iter().filter_map(|block| match block {
                ContentBlock::ToolCall { call } => Some(json!({"id":call.id,"type":"function","function":{"name":call.name,"arguments":call.arguments}})), _ => None
            }).collect();
            let mut message = json!({"role":"assistant","content":if text.is_empty() {Value::Null} else {json!(text)}});
            if !calls.is_empty() {
                message["tool_calls"] = json!(calls);
            }
            message
        }
    }
}

fn parse_assistant(value: &Value) -> anyhow::Result<AssistantMessage> {
    use anyhow::{bail, Context};
    let mut content = Vec::new();
    if let Some(text) = value
        .get("content")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        content.push(ContentBlock::Text {
            text: text.to_owned(),
        });
    } else if value
        .get("content")
        .is_some_and(|v| !v.is_null() && !v.is_string())
    {
        bail!("unsupported assistant content");
    }
    if let Some(calls) = value.get("tool_calls") {
        for call in calls.as_array().context("tool_calls must be an array")? {
            let id = call
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .context("tool call missing id")?;
            let function = call.get("function").context("tool call missing function")?;
            let name = function
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .context("tool call missing name")?;
            let arguments = function
                .get("arguments")
                .and_then(Value::as_str)
                .context("tool call missing arguments")?;
            content.push(ContentBlock::ToolCall {
                call: ToolCall {
                    id: id.into(),
                    name: name.into(),
                    arguments: arguments.into(),
                },
            });
        }
    }
    Ok(AssistantMessage { content })
}

pub struct MockAgent;

#[async_trait]
impl AgentRunner for MockAgent {
    async fn run(&self, task: AgentTask, on_output: OutputHandler) -> Result<Value, BackendError> {
        on_output(task.case.input.to_string());
        Ok(task.case.input)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain::ToolResult;

    #[test]
    fn images_are_sent_as_multimodal_chat_content() {
        let message = Message::UserImages {
            text: "describe".into(),
            images: vec![domain::ImageAttachment {
                media_type: "image/png".into(),
                data_base64: "YWJj".into(),
            }],
        };
        let mapped = openai_message(&message);
        assert_eq!(mapped["content"][0]["text"], "describe");
        assert_eq!(
            mapped["content"][1]["image_url"]["url"],
            "data:image/png;base64,YWJj"
        );
    }

    #[test]
    fn context_cache_identity_hides_endpoint_and_changes_with_model() {
        let url = "https://example.invalid/v1?token=private-value";
        let first =
            OpenAiProvider::new("model-a".into(), url.into(), Some("secret-key".into())).unwrap();
        let same =
            OpenAiProvider::new("model-a".into(), url.into(), Some("another-key".into())).unwrap();
        let other = OpenAiProvider::new("model-b".into(), url.into(), None).unwrap();
        let id = first.context_cache_identity().unwrap();
        assert_eq!(id, same.context_cache_identity().unwrap());
        assert_ne!(id, other.context_cache_identity().unwrap());
        assert!(!id.contains("private-value"));
        assert!(!id.contains("secret-key"));
    }

    #[tokio::test]
    async fn connection_error_includes_cause_without_request_url() {
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = socket.local_addr().unwrap();
        drop(socket);
        let error = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{address}/?token=private-value"))
            .send()
            .await
            .unwrap_err();
        let message = model_request_error(error).to_string();
        assert!(message.contains("send model request"));
        assert!(message.contains("Connect"));
        assert!(!message.contains("private-value"));
    }

    #[test]
    fn openai_conversion_round_trips_tool_calls_and_results() {
        let raw = json!({"role":"assistant","content":"checking","tool_calls":[{"id":"call-1","type":"function","function":{"name":"read","arguments":"{bad"}}]});
        let assistant = parse_assistant(&raw).unwrap();
        assert_eq!(assistant.text(), "checking");
        assert!(
            matches!(&assistant.content[1], ContentBlock::ToolCall { call } if call.id == "call-1" && call.arguments == "{bad")
        );
        assert_eq!(
            openai_message(&Message::Assistant {
                content: assistant.content
            }),
            raw
        );
        let result = Message::ToolResult {
            result: ToolResult {
                call_id: "call-1".into(),
                output: "invalid arguments".into(),
                is_error: true,
            },
        };
        assert_eq!(
            openai_message(&result),
            json!({"role":"tool","tool_call_id":"call-1","content":"invalid arguments"})
        );
        assert!(parse_assistant(
            &json!({"content":null,"tool_calls":[{"function":{"name":"read","arguments":"{}"}}]})
        )
        .is_err());
    }
}
