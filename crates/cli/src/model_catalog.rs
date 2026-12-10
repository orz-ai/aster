//! Discover models only from the provider selected by the user.
use crate::providers::{self, Config, Provider, ProviderKind};
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::time::Duration;

#[derive(Debug)]
struct Model {
    id: String,
    label: Option<String>,
    window: Option<usize>,
}

fn parse_catalog(data: &Value) -> Result<Vec<Model>> {
    if data.get("has_more").and_then(Value::as_bool) == Some(true) {
        bail!("供应商返回分页模型列表，当前暂不支持；原有模型列表已保留");
    }
    let entries = data
        .get("data")
        .and_then(Value::as_array)
        .context("模型列表格式无效：缺少 data 数组")?;
    if entries.len() > 10_000 {
        bail!("模型列表过大");
    }
    let mut models = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for entry in entries {
        let Some(id) = entry
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
        else {
            continue;
        };
        if !seen.insert(id.to_owned()) {
            continue;
        }
        let label = entry
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
            .map(str::to_owned);
        let window = ["context_window", "context_length", "max_model_len"]
            .iter()
            .find_map(|k| entry.get(k).and_then(Value::as_u64))
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| (1024..=10_000_000).contains(n));
        models.push(Model {
            id: id.into(),
            label,
            window,
        });
    }
    if models.is_empty() {
        bail!("供应商没有返回可用模型；原有模型列表已保留");
    }
    Ok(models)
}

async fn fetch_catalog(provider: &Provider, api_key: Option<&str>) -> Result<Vec<Model>> {
    providers::validate(provider)?;
    // The configured endpoint is trusted by the user. Never follow redirects with credentials.
    let url = format!("{}/models", provider.base_url.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let mut request = client.get(url);
    if let Some(key) = api_key.filter(|s| !s.is_empty()) {
        request = request.bearer_auth(key);
    }
    let mut response = request
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("获取模型列表失败: {}", e.without_url()))?;
    if !response.status().is_success() {
        bail!(
            "获取模型列表失败 (HTTP {})；原有模型列表已保留",
            response.status()
        );
    }
    if response.content_length().is_some_and(|n| n > 2_000_000) {
        bail!("模型列表过大");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| anyhow::anyhow!("读取模型列表失败: {}", e.without_url()))?
    {
        if bytes.len() + chunk.len() > 2_000_000 {
            bail!("模型列表过大");
        }
        bytes.extend_from_slice(&chunk);
    }
    let data: Value = serde_json::from_slice(&bytes).context("模型列表不是有效 JSON")?;
    parse_catalog(&data)
}

fn merge_catalog(provider: &mut Provider, models: Vec<Model>) -> usize {
    let before = provider.models.len();
    let mut known: std::collections::HashSet<String> = provider.models.iter().cloned().collect();
    for model in models {
        if known.insert(model.id.clone()) {
            provider.models.push(model.id.clone());
        }
        if let Some(label) = model.label {
            provider.model_labels.insert(model.id.clone(), label);
        }
        if let Some(window) = model.window {
            provider.model_context_windows.insert(model.id, window);
        }
    }
    provider.models.len() - before
}

fn apply_catalog(config: &mut Config, snapshot: &Provider, models: Vec<Model>) -> Result<usize> {
    let current = config
        .providers
        .iter_mut()
        .find(|p| p.id == snapshot.id)
        .context("服务商已被删除，未保存刷新结果")?;
    if current.kind != snapshot.kind
        || current.base_url != snapshot.base_url
        || current.has_key != snapshot.has_key
    {
        bail!("服务商配置已更改，未保存刷新结果");
    }
    Ok(merge_catalog(current, models))
}

pub async fn refresh(id: &str) -> Result<(Config, String)> {
    let config = Config::load()?;
    let provider = config
        .providers
        .iter()
        .find(|p| p.id == id)
        .context("服务商已不存在")?
        .clone();
    if provider.kind == ProviderKind::Chatgpt {
        crate::chatgpt::refresh_provider_models(id).await?;
        let config = Config::load()?;
        return Ok((config, format!("{} 的模型列表已刷新。", provider.name)));
    }
    let key = if provider.has_key {
        Some(providers::get_key(id)?)
    } else {
        None
    };
    let models = fetch_catalog(&provider, key.as_deref()).await?;
    let _guard = crate::chatgpt::lock("config")?;
    let mut latest = Config::load()?;
    if provider.has_key && providers::get_key(id).ok().as_deref() != key.as_deref() {
        bail!("服务商凭证已更改，未保存刷新结果");
    }
    let added = apply_catalog(&mut latest, &provider, models)?;
    latest.save()?;
    Ok((
        latest,
        format!("{} 的模型列表已刷新，新增 {added} 个。", provider.name),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::Selection;
    use std::io::{Read, Write};

    fn provider(id: &str, base_url: String) -> Provider {
        Provider {
            id: id.into(),
            name: id.into(),
            base_url,
            models: vec!["manual".into()],
            model_labels: Default::default(),
            model_context_windows: Default::default(),
            has_key: false,
            kind: ProviderKind::Custom,
        }
    }

    fn server(
        status: &str,
        body: &str,
        extra_headers: &str,
    ) -> (String, std::thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let response = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        let task = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let mut chunk = [0; 1024];
                let n = stream.read(&mut chunk).unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..n]);
            }
            stream.write_all(response.as_bytes()).unwrap();
            String::from_utf8_lossy(&request).into_owned()
        });
        (format!("http://{addr}/v1"), task)
    }

    #[test]
    fn chooses_only_requested_or_current_provider() {
        let one = provider("one", "https://one.example/v1".into());
        let two = provider("two", "https://two.example/v1".into());
        let mut config = Config {
            providers: vec![one, two],
            default: Some(Selection {
                provider_id: "one".into(),
                model: "manual".into(),
            }),
        };
        let active = Selection {
            provider_id: "two".into(),
            model: "manual".into(),
        };
        assert_eq!(
            config.catalog_provider_id(Some(&active), None).unwrap(),
            "two"
        );
        assert_eq!(
            config
                .catalog_provider_id(Some(&active), Some("one"))
                .unwrap(),
            "one"
        );
        assert_eq!(config.catalog_provider_id(None, None).unwrap(), "one");
        config.default = None;
        assert!(config.catalog_provider_id(None, None).is_err());
        config.providers.pop();
        assert_eq!(config.catalog_provider_id(None, None).unwrap(), "one");
        assert!(config.catalog_provider_id(None, Some("missing")).is_err());
    }

    #[tokio::test]
    async fn fetches_openai_models_with_auth_and_preserves_existing_models() {
        let body = r#"{"data":[{"id":"manual"},{"id":"new-model","name":"New Model","context_length":128000},{"id":"new-model"}]}"#;
        let (url, server) = server("200 OK", body, "");
        let original = provider("one", url);
        let models = fetch_catalog(&original, Some("test-key")).await.unwrap();
        let request = server.join().unwrap().to_lowercase();
        assert!(request.starts_with("get /v1/models "));
        assert!(request.contains("authorization: bearer test-key"));
        let selection = Selection {
            provider_id: "one".into(),
            model: "manual".into(),
        };
        let mut config = Config {
            providers: vec![
                original.clone(),
                provider("two", "http://localhost/v1".into()),
            ],
            default: Some(selection.clone()),
        };
        assert_eq!(apply_catalog(&mut config, &original, models).unwrap(), 1);
        assert_eq!(config.providers[0].models, vec!["manual", "new-model"]);
        assert_eq!(config.providers[1].models, vec!["manual"]);
        assert_eq!(config.default, Some(selection));
        assert_eq!(
            config.providers[0].model_context_windows["new-model"],
            128_000
        );
        assert_eq!(config.providers[0].model_labels["new-model"], "New Model");
    }

    #[tokio::test]
    async fn failures_and_redirects_do_not_replace_models_or_leak_credentials() {
        for (status, body, headers) in [
            ("401 Unauthorized", "{\"error\":\"private\"}", ""),
            ("200 OK", "{invalid", ""),
            ("200 OK", "{\"data\":[]}", ""),
            (
                "302 Found",
                "",
                "Location: http://127.0.0.1:9/elsewhere\r\n",
            ),
        ] {
            let (url, server) = server(status, body, headers);
            let original = provider("one", url);
            let error = fetch_catalog(&original, Some("sensitive-key"))
                .await
                .unwrap_err();
            assert!(!format!("{error:#}").contains("sensitive-key"));
            if status.starts_with("302") {
                assert!(error.to_string().contains("HTTP 302"));
            }
            assert_eq!(original.models, vec!["manual"]);
            server.join().unwrap();
        }
    }

    #[test]
    fn rejects_stale_provider_and_invalid_catalogs() {
        let original = provider("one", "https://example.com/v1".into());
        let mut config = Config {
            providers: vec![original.clone()],
            default: None,
        };
        config.providers[0].base_url = "https://changed.example/v1".into();
        let models = parse_catalog(&serde_json::json!({"data":[{"id":"new"}]})).unwrap();
        assert!(apply_catalog(&mut config, &original, models).is_err());
        assert_eq!(config.providers[0].models, vec!["manual"]);
        assert!(
            parse_catalog(&serde_json::json!({"data":[{"id":"first"}], "has_more":true})).is_err()
        );
        assert!(
            parse_catalog(&serde_json::json!({"data":[{"id":""},{"id":"bad\nname"}]})).is_err()
        );
    }
}
