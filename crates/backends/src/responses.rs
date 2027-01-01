use async_trait::async_trait;
use domain::{
    AssistantMessage, BackendError, ContentBlock, Message, ModelProvider, ModelRequest,
    ModelResponse, OutputHandler, ToolCall,
};
use futures_util::StreamExt;
use serde_json::{json, Value};

/// Responses API transport. Authentication and token refresh are supplied by its caller.
pub struct ResponsesProvider {
    client: reqwest::Client,
    model: String,
    access_token: String,
    pub(crate) endpoint: String,
}

impl ResponsesProvider {
    pub fn new(model: String, access_token: String) -> Result<Self, BackendError> {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(120))
            .build()
            .map_err(|error| BackendError::Request(error.to_string()))?;
        Ok(Self {
            client,
            model,
            access_token,
            endpoint: "https://api.openai.com/v1/responses".into(),
        })
    }
}

fn request_body(model: &str, request: ModelRequest) -> Value {
    let mut input = Vec::new();
    for message in request.messages {
        match message {
            Message::System { text } => input.push(json!({"role":"developer","content":text})),
            Message::User { text } => input.push(json!({"role":"user","content":text})),
            Message::UserImages { text, images } => {
                let mut content = Vec::new();
                if !text.is_empty() { content.push(json!({"type":"input_text","text":text})); }
                content.extend(images.iter().map(|image| json!({"type":"input_image","image_url":format!("data:{};base64,{}",image.media_type,image.data_base64)})));
                input.push(json!({"role":"user","content":content}));
            }
            Message::Assistant { content } => {
                for block in content {
                    match block {
                        ContentBlock::Text { text } => input.push(json!({"role":"assistant","content":text})),
                        ContentBlock::ToolCall { call } => input.push(json!({"type":"function_call","namespace":"aster","call_id":call.id,"name":call.name,"arguments":call.arguments})),
                    }
                }
            }
            Message::ToolResult { result } => input.push(json!({"type":"function_call_output","call_id":result.call_id,"output":result.output})),
        }
    }
    let mut body = json!({"model":model,"input":input,"stream":true,"store":false});
    if !request.tools.is_empty() {
        let tools = request.tools.into_iter().map(|tool| json!({"type":"function","name":tool.name,"description":tool.description,"parameters":tool.parameters})).collect::<Vec<_>>();
        body["tools"] = json!([{"type":"namespace","name":"aster","description":"Aster workspace tools","tools":tools}]);
    }
    body
}

fn completed_message(response: &Value) -> Result<AssistantMessage, BackendError> {
    let output = response
        .get("output")
        .and_then(Value::as_array)
        .ok_or_else(|| BackendError::Request("Responses API response missing output".into()))?;
    let mut blocks = Vec::new();
    for item in output {
        match item.get("type").and_then(Value::as_str) {
            Some("message") => {
                if let Some(content) = item.get("content").and_then(Value::as_array) {
                    for block in content {
                        match block.get("type").and_then(Value::as_str) {
                            Some("output_text") => {
                                if let Some(text) = block.get("text").and_then(Value::as_str) {
                                    blocks.push(ContentBlock::Text { text: text.into() });
                                }
                            }
                            Some("refusal") => {
                                return Err(BackendError::Request(
                                    "model refused the request".into(),
                                ))
                            }
                            _ => {}
                        }
                    }
                }
            }
            Some("function_call") => {
                if item
                    .get("namespace")
                    .and_then(Value::as_str)
                    .is_some_and(|namespace| namespace != "aster")
                {
                    return Err(BackendError::Request(
                        "Responses API returned an unknown tool namespace".into(),
                    ));
                }
                let field = |name: &str| {
                    item.get(name)
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .ok_or_else(|| {
                            BackendError::Request(format!(
                                "Responses API function call missing {name}"
                            ))
                        })
                };
                blocks.push(ContentBlock::ToolCall {
                    call: ToolCall {
                        id: field("call_id")?,
                        name: field("name")?,
                        arguments: field("arguments")?,
                    },
                });
            }
            _ => {}
        }
    }
    Ok(AssistantMessage { content: blocks })
}

#[async_trait]
impl ModelProvider for ResponsesProvider {
    fn context_cache_identity(&self) -> Option<String> {
        (!self.model.is_empty())
            .then(|| crate::context_identity(&["responses", &self.endpoint, &self.model]))
    }

    async fn complete(
        &self,
        request: ModelRequest,
        on_output: OutputHandler,
    ) -> Result<ModelResponse, BackendError> {
        if self.model.is_empty() || self.access_token.is_empty() {
            return Err(BackendError::NotConfigured(
                "missing model or ChatGPT access token".into(),
            ));
        }
        let response = crate::retry::send(
            self.client
                .post(&self.endpoint)
                .bearer_auth(&self.access_token)
                .json(&request_body(&self.model, request)),
        )
        .await?;
        let mut stream = response.bytes_stream();
        let mut pending = Vec::new();
        let mut completed = None;
        let mut usage = None;
        while let Some(chunk) = stream.next().await {
            pending.extend_from_slice(&chunk.map_err(|error| {
                crate::retry::network_error(error, "reading Responses stream (not retried)")
            })?);
            while let Some(end) = pending.iter().position(|b| *b == b'\n') {
                let line: Vec<_> = pending.drain(..=end).collect();
                let line = std::str::from_utf8(&line)
                    .map_err(|_| BackendError::Request("invalid UTF-8 in Responses stream".into()))?
                    .trim();
                let Some(data) = line.strip_prefix("data:") else {
                    continue;
                };
                if data.trim() == "[DONE]" {
                    continue;
                }
                let event: Value = serde_json::from_str(data.trim())
                    .map_err(|_| BackendError::Request("invalid Responses stream event".into()))?;
                match event["type"].as_str() {
                    Some("response.output_text.delta") => {
                        if let Some(delta) = event["delta"].as_str() {
                            on_output(delta.into());
                        }
                    }
                    Some("response.completed") => {
                        usage = crate::streaming::usage(&event["response"]);
                        completed = Some(completed_message(&event["response"])?);
                    }
                    Some("response.failed" | "response.incomplete" | "error") => {
                        return Err(BackendError::Request(
                            "Responses API request failed or was incomplete (not retried)".into(),
                        ))
                    }
                    _ => {}
                }
            }
        }
        Ok(ModelResponse {
            output: completed.ok_or_else(|| {
                BackendError::Request(
                    "Responses stream ended before completion (not retried)".into(),
                )
            })?,
            streamed: true,
            usage,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn image_only_responses_request_uses_input_image() {
        let body = request_body(
            "m",
            ModelRequest {
                messages: vec![Message::UserImages {
                    text: String::new(),
                    images: vec![domain::ImageAttachment {
                        media_type: "image/png".into(),
                        data_base64: "YWJj".into(),
                    }],
                }],
                tools: vec![],
            },
        );
        assert_eq!(body["input"][0]["content"][0]["type"], "input_image");
        assert_eq!(
            body["input"][0]["content"][0]["image_url"],
            "data:image/png;base64,YWJj"
        );
        assert_eq!(body["input"][0]["content"].as_array().unwrap().len(), 1);
    }
    #[test]
    fn maps_conversation_and_completed_tool_calls() {
        let body = request_body(
            "model",
            ModelRequest {
                messages: vec![
                    Message::User { text: "hi".into() },
                    Message::ToolResult {
                        result: domain::ToolResult {
                            call_id: "c".into(),
                            output: "result".into(),
                            is_error: false,
                        },
                    },
                ],
                tools: vec![],
            },
        );
        assert_eq!(body["store"], false);
        assert_eq!(body["stream"], true);
        assert_eq!(body["input"][1]["type"], "function_call_output");
        let parsed = completed_message(&json!({"output":[{"type":"function_call","call_id":"c","name":"read","arguments":"{}"}]})).unwrap();
        assert!(
            matches!(&parsed.content[0], ContentBlock::ToolCall { call } if call.id == "c" && call.name == "read")
        );
        assert!(completed_message(
            &json!({"output":[{"type":"function_call","name":"read","arguments":"{}"}]})
        )
        .is_err());
    }

    #[tokio::test]
    async fn streams_responses_and_returns_tool_call() {
        use std::io::{Read, Write};
        use std::sync::{Arc, Mutex};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut bytes = Vec::new();
            loop {
                let mut chunk = [0u8; 2048];
                let n = stream.read(&mut chunk).unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&chunk[..n]);
                if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&bytes[..end]);
                    let size: usize = headers
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse().unwrap())
                        })
                        .unwrap();
                    if bytes.len() >= end + 4 + size {
                        break;
                    }
                }
            }
            let end = bytes.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
            let body: Value = serde_json::from_slice(&bytes[end..]).unwrap();
            assert_eq!(body["store"], false);
            assert_eq!(body["input"][0]["role"], "developer");
            assert_eq!(body["tools"][0]["type"], "namespace");
            let text = format!(
                "data: {}\n\ndata: {}\n\n",
                json!({"type":"response.output_text.delta","delta":"hello"}),
                json!({"type":"response.completed","response":{"usage":{"input_tokens":123,"output_tokens":45,"input_tokens_details":{"cached_tokens":90}},"output":[{"type":"message","content":[{"type":"output_text","text":"hello"}]},{"type":"function_call","namespace":"aster","call_id":"call","name":"read","arguments":"{}"}]}})
            );
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",text.len(),text).unwrap();
        });
        let mut provider = ResponsesProvider::new("test".into(), "test-token".into()).unwrap();
        provider.endpoint = format!("http://{address}/responses");
        let output = Arc::new(Mutex::new(String::new()));
        let capture = output.clone();
        let result = provider
            .complete(
                ModelRequest {
                    messages: vec![Message::System {
                        text: "system".into(),
                    }],
                    tools: vec![domain::ToolDefinition {
                        name: "read".into(),
                        description: "read".into(),
                        parameters: json!({"type":"object"}),
                    }],
                },
                Arc::new(move |text| capture.lock().unwrap().push_str(&text)),
            )
            .await
            .unwrap();
        assert_eq!(&*output.lock().unwrap(), "hello");
        assert_eq!(
            result.usage,
            Some(domain::ModelUsage {
                input_tokens: Some(123),
                output_tokens: Some(45),
                cached_tokens: Some(90),
                ..Default::default()
            })
        );
        assert!(
            matches!(&result.output.content[1], ContentBlock::ToolCall { call } if call.id == "call")
        );
        server.join().unwrap();
    }
}
