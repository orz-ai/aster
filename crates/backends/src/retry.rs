//! Retry only requests that have not begun delivering a response body.
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use domain::BackendError;
use futures_util::StreamExt;
use reqwest::{header::RETRY_AFTER, RequestBuilder, Response, StatusCode};

const MAX_ATTEMPTS: usize = 3;
const MAX_WAIT: Duration = Duration::from_secs(30);

pub(crate) fn network_error(error: reqwest::Error, operation: &str) -> BackendError {
    let is_timeout = error.is_timeout();
    // Request URLs can contain credentials. Preserve the source chain without the URL.
    let error = anyhow::Error::new(error.without_url());
    let detail = format!("{operation}: {error:#}");
    if is_timeout {
        BackendError::Timeout(detail)
    } else {
        BackendError::Network(detail)
    }
}

pub(crate) fn stream_error(error: anyhow::Error) -> BackendError {
    match error.downcast::<reqwest::Error>() {
        Ok(source) if source.is_decode() => BackendError::Request(format!(
            "invalid model response (not retried): {}",
            source.without_url()
        )),
        Ok(source) => network_error(source, "reading model response (not retried)"),
        Err(error) => BackendError::Request(format!(
            "model response interrupted or invalid (not retried): {error:#}"
        )),
    }
}

fn retryable_status(status: StatusCode) -> bool {
    matches!(status.as_u16(), 408 | 429 | 500 | 502 | 503 | 504)
}

fn retry_after(response: &Response) -> Option<Duration> {
    let raw = response.headers().get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = raw.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let target = httpdate::parse_http_date(raw).ok()?;
    Some(target.duration_since(SystemTime::now()).unwrap_or_default())
}

fn status_error(status: StatusCode, detail: String) -> BackendError {
    let status = status.as_u16();
    match status {
        401 | 403 => BackendError::Authentication { status },
        408 => BackendError::Timeout(format!("HTTP 408: {detail}")),
        429 => BackendError::RateLimited { status, detail },
        500..=599 => BackendError::Server { status, detail },
        _ => BackendError::Http { status },
    }
}

enum Rejection {
    Context,
    StreamOptions,
    Other,
}
async fn rejection(response: Response) -> Rejection {
    // Inspect only a bounded error payload and never include it in the error shown to users.
    let mut stream = response.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(Ok(chunk)) = stream.next().await {
        if bytes.len() + chunk.len() > 16_384 {
            return Rejection::Other;
        }
        bytes.extend_from_slice(&chunk);
    }
    let detail = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
    let other = if detail.contains("stream_options") || detail.contains("include_usage") {
        Rejection::StreamOptions
    } else {
        Rejection::Other
    };
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return other;
    };
    let matched = [
        body.pointer("/error/code"),
        body.pointer("/error/type"),
        body.get("code"),
    ]
    .into_iter()
    .flatten()
    .filter_map(|v| v.as_str())
    .any(|code| {
        matches!(
            code,
            "context_length_exceeded" | "model_context_window_exceeded" | "context_window_exceeded"
        )
    });
    if matched {
        Rejection::Context
    } else {
        other
    }
}

fn retryable_network(error: &reqwest::Error) -> bool {
    if error.is_timeout() {
        return true;
    }
    if !error.is_connect() {
        return false;
    }
    // Permanent certificate errors should be reported immediately, not retried.
    let details = format!("{error:?}").to_ascii_lowercase();
    ![
        "certificate",
        "unknownissuer",
        "invalidcert",
        "certificateverifyfailed",
    ]
    .iter()
    .any(|s| details.contains(s))
}

fn backoff(attempt: usize) -> Duration {
    let base = 500_u64.saturating_mul(1_u64 << attempt.min(5));
    let jitter = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos() as u64
        % 201;
    Duration::from_millis(base + jitter)
}

pub(crate) async fn send(request: RequestBuilder) -> Result<Response, BackendError> {
    send_with_attempts(request, MAX_ATTEMPTS, None).await
}

pub(crate) async fn send_chat(
    request: RequestBuilder,
    body: &serde_json::Value,
    unsupported: &std::sync::atomic::AtomicBool,
) -> Result<Response, BackendError> {
    if unsupported.load(std::sync::atomic::Ordering::Relaxed)
        || std::env::var("ASTER_REQUEST_USAGE").as_deref() == Ok("0")
    {
        return send(request.json(body)).await;
    }
    let mut measured = body.clone();
    measured["stream_options"] = serde_json::json!({"include_usage":true});
    let primary = request
        .try_clone()
        .ok_or_else(|| BackendError::Request("cannot copy chat request".into()))?
        .json(&measured);
    send_with_attempts(
        primary,
        MAX_ATTEMPTS,
        Some((request.json(body), unsupported)),
    )
    .await
}

async fn send_with_attempts(
    mut request: RequestBuilder,
    max_attempts: usize,
    mut fallback: Option<(RequestBuilder, &std::sync::atomic::AtomicBool)>,
) -> Result<Response, BackendError> {
    for attempt in 0..max_attempts {
        let current = request.try_clone().ok_or_else(|| {
            BackendError::Request("model request cannot be retried safely".into())
        })?;
        match current.send().await {
            Ok(response) if response.status().is_success() => return Ok(response),
            Ok(response) => {
                let status = response.status();
                let requested = retry_after(&response);
                let retry = retryable_status(status) && attempt + 1 < max_attempts;
                if retry && requested.is_some_and(|delay| delay > MAX_WAIT) {
                    return Err(status_error(status, format!("server requested retry after {} seconds; exceeds automatic retry limit", requested.unwrap().as_secs())));
                }
                if !retry {
                    if matches!(status.as_u16(), 400 | 413 | 422) {
                        match rejection(response).await {
                            Rejection::Context => return Err(BackendError::ContextLimit),
                            Rejection::StreamOptions
                                if status.as_u16() != 413 && attempt + 1 < max_attempts =>
                            {
                                if let Some((plain, unsupported)) = fallback.take() {
                                    unsupported.store(true, std::sync::atomic::Ordering::Relaxed);
                                    request = plain;
                                    continue;
                                }
                            }
                            _ => {}
                        }
                    }
                    let detail = if retryable_status(status) && attempt > 0 {
                        format!("failed after {} attempts", attempt + 1)
                    } else {
                        "request was not retried".into()
                    };
                    return Err(status_error(status, detail));
                }
                drop(response);
                tokio::time::sleep(requested.unwrap_or_default().max(backoff(attempt))).await;
            }
            Err(error) => {
                if attempt + 1 >= max_attempts || !retryable_network(&error) {
                    let detail = if attempt > 0 {
                        format!("send model request ({} attempts)", attempt + 1)
                    } else {
                        "send model request".into()
                    };
                    return Err(network_error(error, &detail));
                }
                tokio::time::sleep(backoff(attempt)).await;
            }
        }
    }
    Err(BackendError::Request(
        "model request retry configuration is invalid".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn server(
        responses: Vec<String>,
        delay: Duration,
    ) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        let observed = count.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let index = observed.fetch_add(1, Ordering::SeqCst);
                let response = responses[index.min(responses.len() - 1)].clone();
                tokio::spawn(async move {
                    let mut buffer = [0; 8192];
                    let _ = socket.read(&mut buffer).await;
                    tokio::time::sleep(delay).await;
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });
        (format!("http://{address}"), count, task)
    }

    fn response(status: &str, headers: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[tokio::test]
    async fn retries_rate_limit_and_server_errors_then_succeeds() {
        let (url, count, task) = server(
            vec![
                response("429 Too Many Requests", "Retry-After: 0\r\n", ""),
                response("503 Service Unavailable", "Retry-After: 0\r\n", ""),
                response("200 OK", "", "ok"),
            ],
            Duration::ZERO,
        )
        .await;
        let result = send(reqwest::Client::new().post(url).body("request"))
            .await
            .unwrap();
        assert_eq!(result.status(), StatusCode::OK);
        assert_eq!(count.load(Ordering::SeqCst), 3);
        task.abort();
    }

    #[test]
    fn http_timeout_has_a_distinct_error_category() {
        assert!(matches!(
            status_error(StatusCode::REQUEST_TIMEOUT, "test".into()),
            BackendError::Timeout(_)
        ));
        assert!(retryable_status(StatusCode::REQUEST_TIMEOUT));
    }

    #[tokio::test]
    async fn authentication_and_client_errors_are_not_retried() {
        for status in [
            "401 Unauthorized",
            "403 Forbidden",
            "400 Bad Request",
            "501 Not Implemented",
        ] {
            let (url, count, task) = server(vec![response(status, "", "")], Duration::ZERO).await;
            let error = send(reqwest::Client::new().post(url)).await.unwrap_err();
            if status.starts_with("401") || status.starts_with("403") {
                assert!(matches!(error, BackendError::Authentication { .. }));
            } else if status.starts_with("501") {
                assert!(matches!(error, BackendError::Server { status: 501, .. }));
            } else {
                assert!(matches!(error, BackendError::Http { status: 400 }));
            }
            assert_eq!(count.load(Ordering::SeqCst), 1);
            task.abort();
        }
    }

    #[tokio::test]
    async fn retries_are_bounded_and_long_retry_after_is_not_ignored() {
        let (url, count, task) = server(
            vec![response("429 Too Many Requests", "Retry-After: 0\r\n", "")],
            Duration::ZERO,
        )
        .await;
        let error = send(reqwest::Client::new().post(url)).await.unwrap_err();
        assert!(matches!(
            error,
            BackendError::RateLimited { status: 429, .. }
        ));
        assert_eq!(count.load(Ordering::SeqCst), 3);
        task.abort();
        let (url, count, task) = server(
            vec![response(
                "429 Too Many Requests",
                "Retry-After: 120\r\n",
                "",
            )],
            Duration::ZERO,
        )
        .await;
        let error = send(reqwest::Client::new().post(url)).await.unwrap_err();
        assert!(error.to_string().contains("120 seconds"));
        assert_eq!(count.load(Ordering::SeqCst), 1);
        task.abort();
    }

    #[tokio::test]
    async fn timeout_is_classified_and_retried() {
        let (url, count, task) = server(
            vec![response("200 OK", "", "ok")],
            Duration::from_millis(300),
        )
        .await;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(30))
            .build()
            .unwrap();
        let error = send_with_attempts(client.post(url), 2, None)
            .await
            .unwrap_err();
        assert!(matches!(error, BackendError::Timeout(_)));
        assert_eq!(count.load(Ordering::SeqCst), 2);
        task.abort();
    }

    #[tokio::test]
    async fn cancellation_interrupts_retry_wait() {
        let (url, count, task) = server(
            vec![response("429 Too Many Requests", "Retry-After: 20\r\n", "")],
            Duration::ZERO,
        )
        .await;
        assert!(tokio::time::timeout(
            Duration::from_millis(100),
            send(reqwest::Client::new().post(url))
        )
        .await
        .is_err());
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(count.load(Ordering::SeqCst), 1);
        task.abort();
    }

    #[tokio::test]
    async fn responses_api_retries_before_stream_and_never_replays_partial_output() {
        use crate::ResponsesProvider;
        use domain::{ModelProvider, ModelRequest};
        let body = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\n\n";
        let (url, count, task) = server(
            vec![
                response("429 Too Many Requests", "Retry-After: 0\r\n", ""),
                response("200 OK", "Content-Type: text/event-stream\r\n", body),
            ],
            Duration::ZERO,
        )
        .await;
        let mut provider = ResponsesProvider::new("test".into(), "token".into()).unwrap();
        provider.endpoint = url;
        let output = Arc::new(std::sync::Mutex::new(String::new()));
        let captured = output.clone();
        let error = provider
            .complete(
                ModelRequest {
                    messages: vec![],
                    tools: vec![],
                },
                Arc::new(move |delta| captured.lock().unwrap().push_str(&delta)),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("not retried"));
        assert_eq!(&*output.lock().unwrap(), "partial");
        assert_eq!(count.load(Ordering::SeqCst), 2);
        task.abort();
    }

    #[tokio::test]
    async fn recognizes_structured_context_overflow_without_exposing_body() {
        let body = r#"{"error":{"code":"context_length_exceeded","message":"secret"}}"#;
        let (url, count, task) = server(
            vec![response(
                "400 Bad Request",
                "Content-Type: application/json\r\n",
                body,
            )],
            Duration::ZERO,
        )
        .await;
        let error = send(reqwest::Client::new().post(url)).await.unwrap_err();
        assert!(matches!(error, BackendError::ContextLimit));
        assert!(!error.to_string().contains("secret"));
        assert_eq!(count.load(Ordering::SeqCst), 1);
        task.abort();
    }

    #[tokio::test]
    async fn http_date_retry_after_is_respected() {
        let date = httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(120));
        let (url, count, task) = server(
            vec![response(
                "503 Service Unavailable",
                &format!("Retry-After: {date}\r\n"),
                "",
            )],
            Duration::ZERO,
        )
        .await;
        let error = send(reqwest::Client::new().post(url)).await.unwrap_err();
        assert!(matches!(error, BackendError::Server { status: 503, .. }));
        assert!(error.to_string().contains("exceeds automatic retry limit"));
        assert_eq!(count.load(Ordering::SeqCst), 1);
        task.abort();
    }

    #[tokio::test]
    async fn rejected_usage_option_is_removed_once_and_remembered() {
        let (url, count, task) = server(
            vec![
                response(
                    "400 Bad Request",
                    "",
                    r#"{"error":{"param":"stream_options","message":"unsupported"}}"#,
                ),
                response("200 OK", "", "ok"),
            ],
            Duration::ZERO,
        )
        .await;
        let unsupported = std::sync::atomic::AtomicBool::new(false);
        let client = reqwest::Client::new();
        for _ in 0..2 {
            send_chat(
                client.post(&url),
                &serde_json::json!({"stream":true}),
                &unsupported,
            )
            .await
            .unwrap();
        }
        assert!(unsupported.load(Ordering::Relaxed));
        assert_eq!(count.load(Ordering::SeqCst), 3);
        task.abort();
    }

    #[tokio::test]
    async fn chat_stream_captures_usage_without_changing_output() {
        use crate::OpenAiProvider;
        use domain::{ModelProvider, ModelRequest, ModelUsage};
        let report = r#"data: {"choices":[],"usage":{"prompt_tokens":123,"completion_tokens":7,"prompt_tokens_details":{"cached_tokens":100},"cost_usd":0.00012}}"#;
        let body = format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"hello\"}}}}]}}\n\n{report}\n\n{report}\n\ndata: [DONE]\n\n");
        let (url, count, task) = server(
            vec![response(
                "200 OK",
                "Content-Type: text/event-stream\r\n",
                &body,
            )],
            Duration::ZERO,
        )
        .await;
        let provider = OpenAiProvider::new("test".into(), url, None).unwrap();
        let result = provider
            .complete(
                ModelRequest {
                    messages: vec![],
                    tools: vec![],
                },
                Arc::new(|_| {}),
            )
            .await
            .unwrap();
        assert_eq!(
            result.usage,
            Some(ModelUsage {
                input_tokens: Some(123),
                output_tokens: Some(7),
                cached_tokens: Some(100),
                nano_usd: Some(120000),
                ..Default::default()
            })
        );
        assert_eq!(result.output.text(), "hello");
        assert_eq!(count.load(Ordering::SeqCst), 1);
        task.abort();
    }

    #[tokio::test]
    async fn partial_stream_is_not_replayed() {
        use crate::OpenAiProvider;
        use domain::{ModelProvider, ModelRequest};
        let body = "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n";
        let (url, count, task) = server(
            vec![response(
                "200 OK",
                "Content-Type: text/event-stream\r\n",
                body,
            )],
            Duration::ZERO,
        )
        .await;
        let provider = OpenAiProvider::new("test".into(), url, None).unwrap();
        let output = Arc::new(std::sync::Mutex::new(String::new()));
        let captured = output.clone();
        let error = provider
            .complete(
                ModelRequest {
                    messages: vec![],
                    tools: vec![],
                },
                Arc::new(move |delta| captured.lock().unwrap().push_str(&delta)),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("not retried"));
        assert_eq!(&*output.lock().unwrap(), "partial");
        assert_eq!(count.load(Ordering::SeqCst), 1);
        task.abort();
    }
}
