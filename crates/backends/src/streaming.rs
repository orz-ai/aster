use anyhow::{bail, Context, Result};
use domain::{ModelUsage, OutputHandler};
use futures_util::StreamExt;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

#[derive(Default)]
struct ToolCall {
    id: String,
    name: String,
    arguments: String,
}

pub async fn read_message(
    response: reqwest::Response,
    on_output: &OutputHandler,
) -> Result<(Map<String, Value>, bool, Option<ModelUsage>)> {
    let is_stream = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/event-stream"));
    if !is_stream {
        let value: Value = response
            .json()
            .await
            .context("invalid model response JSON")?;
        let message = value
            .pointer("/choices/0/message")
            .and_then(Value::as_object)
            .context("model response has no assistant message")?
            .clone();
        return Ok((message, false, usage(&value)));
    }
    let mut stream = response.bytes_stream();
    let mut pending = Vec::new();
    let mut text = String::new();
    let mut calls = BTreeMap::<u64, ToolCall>::new();
    let mut done = false;
    let mut token_usage = None;
    while let Some(chunk) = stream.next().await {
        pending.extend_from_slice(&chunk.context("read model stream")?);
        while let Some(end) = pending.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = pending.drain(..=end).collect();
            let line = std::str::from_utf8(&line)
                .context("invalid UTF-8 in model stream")?
                .trim();
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data == "[DONE]" {
                done = true;
                break;
            }
            let event: Value = serde_json::from_str(data).context("invalid model stream event")?;
            if let Some(reported) = usage(&event) {
                token_usage = Some(reported);
            }
            if let Some(error) = event.get("error") {
                bail!("model stream error: {error}");
            }
            let delta = &event["choices"][0]["delta"];
            if let Some(content) = delta.get("content").and_then(Value::as_str) {
                text.push_str(content);
                on_output(content.to_owned());
            }
            if let Some(items) = delta.get("tool_calls").and_then(Value::as_array) {
                for item in items {
                    let index = item
                        .get("index")
                        .and_then(Value::as_u64)
                        .context("tool delta missing index")?;
                    let call = calls.entry(index).or_default();
                    if let Some(id) = item.get("id").and_then(Value::as_str) {
                        call.id.push_str(id);
                    }
                    if let Some(name) = item.pointer("/function/name").and_then(Value::as_str) {
                        call.name.push_str(name);
                    }
                    if let Some(args) = item.pointer("/function/arguments").and_then(Value::as_str)
                    {
                        call.arguments.push_str(args);
                    }
                }
            }
        }
        if done {
            break;
        }
    }
    if !done {
        bail!("model stream ended before [DONE]");
    }
    let mut message = Map::new();
    message.insert("role".into(), json!("assistant"));
    message.insert(
        "content".into(),
        if text.is_empty() {
            Value::Null
        } else {
            json!(text)
        },
    );
    if !calls.is_empty() {
        message.insert("tool_calls".into(), Value::Array(calls.into_values().map(|call| json!({"id":call.id,"type":"function","function":{"name":call.name,"arguments":call.arguments}})).collect()));
    }
    Ok((message, true, token_usage))
}

pub(crate) fn usage(value: &Value) -> Option<ModelUsage> {
    let usage = value.get("usage")?;
    let field = |key: &str| usage.get(key)?.as_u64();
    let total = field("total_tokens");
    let input = field("prompt_tokens").or_else(|| field("input_tokens"));
    let output = field("completion_tokens").or_else(|| field("output_tokens"));
    if total.zip(input).is_some_and(|(t, i)| t < i) || total.zip(output).is_some_and(|(t, o)| t < o)
    {
        return None;
    }
    let input_tokens = input.or_else(|| total?.checked_sub(output?));
    let output_tokens = output.or_else(|| total?.checked_sub(input?));
    let cached_tokens = usage
        .pointer("/prompt_tokens_details/cached_tokens")
        .or_else(|| usage.pointer("/input_tokens_details/cached_tokens"))
        .and_then(Value::as_u64)
        .or_else(|| field("prompt_cache_hit_tokens"))
        .filter(|n| input_tokens.is_none_or(|i| *n <= i));
    let cost = usage.get("cost_usd").or_else(|| {
        let usd = usage.get("currency")?.as_str()?.eq_ignore_ascii_case("USD");
        usd.then(|| &usage["cost"])
    });
    let nano_usd = cost
        .and_then(Value::as_f64)
        .and_then(crate::pricing::nano_usd);
    if input_tokens.is_none()
        && output_tokens.is_none()
        && cached_tokens.is_none()
        && nano_usd.is_none()
    {
        return None;
    }
    Some(ModelUsage {
        input_tokens,
        output_tokens,
        cached_tokens,
        nano_usd,
        estimated: false,
    })
}

#[test]
fn reads_usage_from_chat_and_responses_payloads() {
    let parse = |u: Value| usage(&json!({"usage":u})).unwrap();
    let chat = parse(
        json!({"prompt_tokens":123,"total_tokens":140,"prompt_tokens_details":{"cached_tokens":100}}),
    );
    assert_eq!(chat.input_tokens, Some(123));
    assert_eq!(chat.output_tokens, Some(17));
    assert_eq!(chat.cached_tokens, Some(100));
    assert_eq!(
        chat,
        parse(
            json!({"input_tokens":123,"output_tokens":17,"input_tokens_details":{"cached_tokens":100}})
        )
    );
    assert_eq!(
        chat,
        parse(json!({"prompt_tokens":123,"completion_tokens":17,"prompt_cache_hit_tokens":100}))
    );
    assert_eq!(parse(json!({"prompt_tokens":123})).output_tokens, None);
    assert_eq!(parse(json!({"cost_usd":0.001})).nano_usd, Some(1000000));
    assert_eq!(
        usage(&json!({"usage":{"prompt_tokens":123,"total_tokens":10}})),
        None
    );
    assert_eq!(usage(&json!({"choices":[]})), None);
}
