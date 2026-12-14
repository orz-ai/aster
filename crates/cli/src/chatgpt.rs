use crate::providers::{self, Config, Provider, ProviderKind, Selection};
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use domain::{BackendError, ModelProvider, ModelRequest, ModelResponse, OutputHandler};
use fs2::FileExt;
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
    signature,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    io::Write,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const AUTH: &str = "https://auth.openai.com/api/accounts/authorize";
const TOKEN: &str = "https://auth.openai.com/api/accounts/oauth/token";
const JWKS: &str = "https://auth.openai.com/.well-known/jwks.json";
const RESOURCE: &str = "https://api.openai.com/v1";
const MODELS: &str = "https://api.openai.com/v1/models";
const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";

#[derive(Serialize, Deserialize)]
struct Credentials {
    client_id: String,
    subject: String,
    email: String,
    access_token: String,
    refresh_token: String,
    id_token: String,
    expires_at: u64,
}

fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}
fn random() -> Result<String> {
    let mut bytes = [0u8; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| anyhow::anyhow!("随机数生成失败"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}
fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}
pub fn secret_id(id: &str) -> String {
    format!("chatgpt-{id}")
}
#[derive(Serialize, Deserialize)]
struct SecretManifest {
    generation: String,
    chunks: usize,
}
fn chunk_id(id: &str, manifest: &SecretManifest, index: usize) -> String {
    format!("{}-{}-{index}", secret_id(id), manifest.generation)
}
fn delete_chunks(id: &str, manifest: &SecretManifest) {
    for i in 0..manifest.chunks {
        let _ = providers::delete_key(&chunk_id(id, manifest, i));
    }
}
fn save_credentials(id: &str, credentials: &Credentials) -> Result<()> {
    let previous = providers::get_key(&secret_id(id))
        .ok()
        .and_then(|s| serde_json::from_str::<SecretManifest>(&s).ok());
    let encoded = URL_SAFE_NO_PAD.encode(serde_json::to_vec(credentials)?);
    let chunks: Vec<&[u8]> = encoded.as_bytes().chunks(1000).collect();
    let manifest = SecretManifest {
        generation: uuid::Uuid::new_v4().to_string(),
        chunks: chunks.len(),
    };
    for (index, chunk) in chunks.iter().enumerate() {
        if let Err(error) =
            providers::set_key(&chunk_id(id, &manifest, index), std::str::from_utf8(chunk)?)
        {
            delete_chunks(id, &manifest);
            return Err(error);
        }
    }
    if let Err(error) = providers::set_key(&secret_id(id), &serde_json::to_string(&manifest)?) {
        delete_chunks(id, &manifest);
        return Err(error);
    }
    if let Some(previous) = previous {
        delete_chunks(id, &previous);
    }
    Ok(())
}
fn load_credentials(id: &str) -> Result<Credentials> {
    let manifest: SecretManifest = serde_json::from_str(&providers::get_key(&secret_id(id))?)?;
    if manifest.chunks == 0
        || manifest.chunks > 128
        || uuid::Uuid::parse_str(&manifest.generation).is_err()
    {
        bail!("凭证记录无效");
    }
    let mut encoded = String::new();
    for i in 0..manifest.chunks {
        encoded.push_str(&providers::get_key(&chunk_id(id, &manifest, i))?);
    }
    Ok(serde_json::from_slice(&URL_SAFE_NO_PAD.decode(encoded)?)?)
}
pub fn delete_credentials(id: &str) -> Result<()> {
    let _guard = lock(id)?;
    let previous = providers::get_key(&secret_id(id))
        .ok()
        .and_then(|s| serde_json::from_str::<SecretManifest>(&s).ok());
    providers::delete_key(&secret_id(id))?;
    if let Some(previous) = previous {
        delete_chunks(id, &previous);
    }
    Ok(())
}

pub async fn revoke(id: &str) -> Result<()> {
    let lock_id = id.to_owned();
    let _guard = tokio::task::spawn_blocking(move || lock(&lock_id)).await??;
    let credentials = load_credentials(id)?;
    let http = client()?;
    let discovery: Value = http
        .get("https://auth.openai.com/.well-known/openid-configuration")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let endpoint = url::Url::parse(required(&discovery, "revocation_endpoint")?)?;
    if endpoint.scheme() != "https" || endpoint.host_str() != Some("auth.openai.com") {
        bail!("无效的撤销授权地址");
    }
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs([
            ("token", credentials.refresh_token.as_str()),
            ("token_type_hint", "refresh_token"),
            ("client_id", credentials.client_id.as_str()),
        ])
        .finish();
    let response = http
        .post(endpoint)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await?;
    if !response.status().is_success() {
        bail!("撤销授权失败 (HTTP {})", response.status());
    }
    Ok(())
}
pub fn check_credentials(id: &str) -> Result<()> {
    let _guard = lock(id)?;
    load_credentials(id).map(|_| ())
}

pub(crate) fn lock(id: &str) -> Result<std::fs::File> {
    if !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        bail!("invalid account id");
    }
    let dir = Config::path()?
        .parent()
        .context("无效的配置目录")?
        .join("locks");
    std::fs::create_dir_all(&dir)?;
    let f = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(dir.join(format!("{id}.lock")))?;
    f.lock_exclusive()?;
    Ok(f)
}
fn host_id() -> Result<String> {
    let _guard = lock("host")?;
    let path = Config::path()?
        .parent()
        .context("无效的配置目录")?
        .join("host-id");
    if path.exists() {
        return Ok(std::fs::read_to_string(path)?.trim().to_owned());
    }
    let id = format!("urn:uuid:{}", uuid::Uuid::new_v4());
    let mut f = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)?;
    f.write_all(id.as_bytes())?;
    Ok(id)
}

fn parse_callback(
    target: &str,
    expected_state: &str,
    previous_client: Option<&str>,
) -> Result<(String, String)> {
    let parsed = url::Url::parse(&format!("http://127.0.0.1{target}"))?;
    if parsed.path() != "/auth/callback" {
        bail!("无效的登录回调路径");
    }
    let mut params = std::collections::HashMap::new();
    for (key, value) in parsed.query_pairs() {
        if params
            .insert(key.into_owned(), value.into_owned())
            .is_some()
        {
            bail!("登录回调包含重复参数");
        }
    }
    if params.get("state").map(String::as_str) != Some(expected_state)
        || params.contains_key("error")
    {
        bail!("授权被拒绝或登录回调无效");
    }
    let code = params
        .remove("code")
        .filter(|s| !s.is_empty())
        .context("登录回调缺少授权码")?;
    let returned = params.remove("client_id");
    if previous_client.is_some_and(|client| returned.as_deref().is_some_and(|id| id != client)) {
        bail!("登录回调客户端 ID 不匹配");
    }
    let issued = returned
        .or_else(|| previous_client.map(str::to_owned))
        .filter(|s| !s.is_empty() && s != "dynamic_agent_client")
        .context("登录回调缺少有效的客户端 ID")?;
    Ok((code, issued))
}

async fn exchange(parameters: &[(&str, &str)]) -> Result<Value> {
    exchange_to(TOKEN, parameters).await
}
async fn exchange_to(endpoint: &str, parameters: &[(&str, &str)]) -> Result<Value> {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(parameters.iter().copied())
        .finish();
    let response = client()?
        .post(endpoint)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .context("无法连接 OpenAI 授权服务")?;
    if !response.status().is_success() {
        bail!("OpenAI 授权失败 (HTTP {})", response.status());
    }
    Ok(response.json().await.context("无效的授权响应")?)
}
fn required<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .with_context(|| format!("授权响应缺少 {key}"))
}
fn has_scope(value: &Value) -> bool {
    value.get("scope").and_then(Value::as_str).is_some_and(|s| {
        s.split_whitespace()
            .any(|s| s == "chatgpt.tokens.use.direct")
    })
}

async fn validate_identity(id_token: &str, client_id: &str, nonce: &str) -> Result<Value> {
    let response = client()?
        .get(JWKS)
        .send()
        .await
        .context("无法获取 OpenAI 公钥")?
        .error_for_status()?;
    let keys: Value = response.json().await?;
    verify_identity(id_token, client_id, nonce, &keys)
}

fn verify_identity(id_token: &str, client_id: &str, nonce: &str, keys: &Value) -> Result<Value> {
    let parts: Vec<_> = id_token.split('.').collect();
    if parts.len() != 3 {
        bail!("无效的身份令牌");
    }
    let decode = |s: &str| {
        URL_SAFE_NO_PAD
            .decode(s)
            .map_err(|_| anyhow::anyhow!("无效的身份令牌编码"))
    };
    let header: Value = serde_json::from_slice(&decode(parts[0])?)?;
    if header["alg"] != "RS256" {
        bail!("不支持的身份令牌签名算法");
    }
    let kid = required(&header, "kid")?;
    let key = keys["keys"]
        .as_array()
        .context("OpenAI 公钥无效")?
        .iter()
        .find(|key| key["kid"] == kid && key["kty"] == "RSA" && key["alg"] == "RS256")
        .context("找不到身份令牌对应的公钥")?;
    let n = decode(required(key, "n")?)?;
    let e = decode(required(key, "e")?)?;
    signature::RsaPublicKeyComponents { n: &n, e: &e }
        .verify(
            &signature::RSA_PKCS1_2048_8192_SHA256,
            format!("{}.{}", parts[0], parts[1]).as_bytes(),
            &decode(parts[2])?,
        )
        .map_err(|_| anyhow::anyhow!("身份令牌签名无效"))?;
    let claims: Value = serde_json::from_slice(&decode(parts[1])?)?;
    let audience = &claims["aud"];
    let aud_ok = audience.as_str() == Some(client_id)
        || audience
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(client_id)));
    let azp_ok = !audience.as_array().is_some_and(|a| a.len() > 1)
        || claims["azp"].as_str() == Some(client_id);
    if claims["iss"] != "https://auth.openai.com"
        || !aud_ok
        || !azp_ok
        || claims["nonce"] != nonce
        || claims["exp"].as_u64().unwrap_or(0) <= now()?
        || required(&claims, "sub").is_err()
    {
        bail!("身份令牌验证失败");
    }
    Ok(claims)
}

async fn model_list(access_token: &str) -> Result<Vec<(String, String, Option<usize>)>> {
    model_list_at(MODELS, access_token).await
}
async fn model_list_at(
    endpoint: &str,
    access_token: &str,
) -> Result<Vec<(String, String, Option<usize>)>> {
    let response = client()?
        .get(endpoint)
        .timeout(Duration::from_secs(15))
        .bearer_auth(access_token)
        .send()
        .await
        .context("无法获取模型列表")?;
    if !response.status().is_success() {
        bail!("获取模型列表失败 (HTTP {})", response.status());
    }
    let data: Value = response.json().await?;
    let models: Vec<(String, String, Option<usize>)> = data["models"]
        .as_array()
        .context("模型列表格式无效")?
        .iter()
        .filter(|m| m["visibility"] == "list")
        .filter_map(|m| {
            m["slug"].as_str().map(|slug| {
                (
                    slug.to_owned(),
                    m["display_name"].as_str().unwrap_or(slug).to_owned(),
                    m["context_window"]
                        .as_u64()
                        .and_then(|n| usize::try_from(n).ok())
                        .filter(|n| *n >= 1024),
                )
            })
        })
        .collect();
    if models.is_empty() {
        bail!("该账号没有可用模型");
    }
    Ok(models)
}

#[cfg(windows)]
fn open_browser(url: &str) -> Result<()> {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("rundll32.exe")
        .args(["url.dll,FileProtocolHandler", url])
        .creation_flags(0x08000000)
        .spawn()
        .context("无法打开浏览器")?;
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
fn macos_browser_command(url: &str) -> std::process::Command {
    let mut command = std::process::Command::new("/usr/bin/open");
    // The authorization URL may contain an ID token. Keep it out of the TUI
    // and error messages even if Launch Services rejects the request.
    command.arg(url).stderr(std::process::Stdio::null());
    command
}

#[cfg(target_os = "macos")]
fn open_browser(url: &str) -> Result<()> {
    let status = macos_browser_command(url)
        .status()
        .context("无法启动 macOS 浏览器打开工具 /usr/bin/open")?;
    if !status.success() {
        bail!("无法打开 ChatGPT 登录页面，请检查 macOS 默认浏览器设置（{status}）");
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn open_browser(_: &str) -> Result<()> {
    bail!("当前平台尚不支持打开 ChatGPT 登录浏览器")
}

pub struct LoginOutcome {
    pub selection: Option<Selection>,
    pub warning: Option<String>,
}

#[cfg(target_os = "linux")]
fn launch_linux_browser(link: &str) -> bool {
    use std::process::{Command, Stdio};
    let present = |key| std::env::var_os(key).is_some_and(|v| !v.is_empty());
    if present("SSH_CONNECTION")
        || present("SSH_TTY")
        || !(present("DISPLAY") || present("WAYLAND_DISPLAY"))
    {
        return false;
    }
    for (cmd, args) in [("xdg-open", &[][..]), ("gio", &["open"][..])] {
        if let Ok(mut child) = Command::new(cmd)
            .args(args)
            .arg(link)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return true;
        }
    }
    false
}

async fn read_target(socket: &mut tokio::net::TcpStream) -> Result<String> {
    let mut buf = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let mut chunk = [0u8; 2048];
            let n = socket.read(&mut chunk).await?;
            if n == 0 || buf.len() + n > 16384 {
                bail!("无效的登录回调");
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        Ok::<(), anyhow::Error>(())
    })
    .await??;
    let request = std::str::from_utf8(&buf).context("无效的登录回调")?;
    let target = request
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("GET "))
        .and_then(|s| s.split_whitespace().next())
        .context("无效的登录回调")?;
    Ok(target.to_owned())
}

async fn await_callback(
    listener: &tokio::net::TcpListener,
    start: Option<(&str, &str)>,
) -> Result<(tokio::net::TcpStream, String)> {
    loop {
        let (mut socket, _) = listener.accept().await?;
        let Ok(target) = read_target(&mut socket).await else {
            continue;
        };
        if target.split('?').next() == Some("/auth/callback") {
            return Ok((socket, target));
        }
        let reply = match start {
            Some((path, url)) if target == path => format!("HTTP/1.1 302 Found\r\nLocation: {url}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
        };
        let _ = socket.write_all(reply.as_bytes()).await;
    }
}

pub async fn login(account_id: Option<String>, _notify: impl Fn(String)) -> Result<LoginOutcome> {
    let host = host_id()?;
    let previous = if let Some(id) = &account_id {
        let config = Config::load()?;
        if !config
            .providers
            .iter()
            .any(|provider| provider.id == *id && provider.kind == ProviderKind::Chatgpt)
        {
            bail!("ChatGPT 账号不存在");
        }
        let _guard = lock(id)?;
        Some(load_credentials(id)?)
    } else {
        None
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let redirect = format!(
        "http://127.0.0.1:{}/auth/callback",
        listener.local_addr()?.port()
    );
    let state = random()?;
    let nonce = random()?;
    let verifier = random()?;
    let challenge =
        URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, verifier.as_bytes()).as_ref());
    let mut url = url::Url::parse(AUTH)?;
    url.query_pairs_mut().extend_pairs([
        (
            "client_id",
            previous
                .as_ref()
                .map(|p| p.client_id.as_str())
                .unwrap_or("dynamic_agent_client"),
        ),
        ("ext_agent_host_id", host.as_str()),
        ("response_type", "code"),
        ("redirect_uri", redirect.as_str()),
        ("scope", SCOPES),
        ("resource", RESOURCE),
        ("state", state.as_str()),
        ("nonce", nonce.as_str()),
        ("code_challenge_method", "S256"),
        ("code_challenge", challenge.as_str()),
    ]);
    if let Some(previous) = &previous {
        url.query_pairs_mut()
            .append_pair("id_token_hint", &previous.id_token)
            .append_pair("login_hint", &previous.email);
    } else {
        url.query_pairs_mut()
            .append_pair("agent_name_hint", "aster");
    }
    #[cfg(target_os = "linux")]
    let path = format!("/login/{}", random()?);
    #[cfg(target_os = "linux")]
    let start = {
        let port = listener.local_addr()?.port();
        let link = format!("http://127.0.0.1:{port}{path}");
        let help = if launch_linux_browser(&link) {
            "若浏览器未打开，请访问".to_owned()
        } else {
            format!("远程登录请先在本机转发端口（替换用户和主机）\nssh -N -L {port}:127.0.0.1:{port} 用户@主机\n然后在浏览器打开")
        };
        _notify(format!(
            "ChatGPT 临时登录（3 分钟内有效，请勿分享）\n{help}\n{link}"
        ));
        Some((path.as_str(), url.as_str()))
    };
    #[cfg(not(target_os = "linux"))]
    let start = {
        open_browser(url.as_str())?;
        None
    };
    let (mut socket, target) =
        tokio::time::timeout(Duration::from_secs(180), await_callback(&listener, start))
            .await
            .context("等待浏览器授权超时")??;
    let callback = parse_callback(
        &target,
        &state,
        previous.as_ref().map(|p| p.client_id.as_str()),
    );
    let body = if callback.is_ok() {
        "Authorization received. You may return to Aster."
    } else {
        "Authorization failed. Return to Aster."
    };
    let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body);
    let _ = socket.write_all(reply.as_bytes()).await;
    let (code, issued) = callback?;
    let data = exchange(&[
        ("grant_type", "authorization_code"),
        ("client_id", &issued),
        ("code", &code),
        ("code_verifier", &verifier),
        ("redirect_uri", &redirect),
        ("resource", RESOURCE),
    ])
    .await?;
    if !has_scope(&data) || !required(&data, "token_type")?.eq_ignore_ascii_case("bearer") {
        bail!("未获得 ChatGPT 方案使用权限");
    }
    let claims = validate_identity(required(&data, "id_token")?, &issued, &nonce).await?;
    if previous
        .as_ref()
        .is_some_and(|p| claims["sub"].as_str() != Some(p.subject.as_str()))
    {
        bail!("登录账号与原账号不匹配");
    }
    let access = required(&data, "access_token")?;
    let id = account_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let email = claims["email"].as_str().unwrap_or("ChatGPT").to_owned();
    let credentials = Credentials {
        client_id: issued.clone(),
        subject: required(&claims, "sub")?.into(),
        email: email.clone(),
        access_token: access.into(),
        refresh_token: required(&data, "refresh_token")?.into(),
        id_token: required(&data, "id_token")?.into(),
        expires_at: now()?
            + data["expires_in"]
                .as_u64()
                .context("授权响应缺少 expires_in")?,
    };
    let mut provider = Provider {
        id: id.clone(),
        name: format!("ChatGPT ({}) · {}", email, &id[..8]),
        base_url: RESOURCE.into(),
        models: Vec::new(),
        model_labels: Default::default(),
        model_context_windows: Default::default(),
        has_key: true,
        kind: ProviderKind::Chatgpt,
    };
    let _guard = lock("config")?;
    persist_authorized(
        &id,
        &credentials,
        &mut provider,
        &Config::path()?,
        previous.is_none(),
    )?;
    drop(_guard);
    match refresh_account_models(&id, true).await {
        Ok(selection) => Ok(LoginOutcome {
            selection: Some(selection),
            warning: None,
        }),
        Err(error) => Ok(LoginOutcome {
            selection: None,
            warning: Some(format!("{error:#}")),
        }),
    }
}

fn persist_authorized(
    id: &str,
    credentials: &Credentials,
    provider: &mut Provider,
    config_path: &std::path::Path,
    new_account: bool,
) -> Result<()> {
    let mut config = Config::load_from(config_path)?;
    if let Some(existing) = config.providers.iter().find(|p| p.id == id) {
        provider.models = existing.models.clone();
        provider.model_labels = existing.model_labels.clone();
        provider.model_context_windows = existing.model_context_windows.clone();
    }
    config.providers.retain(|p| p.id != id);
    config.providers.push(provider.clone());
    {
        let _account_guard = lock(id)?;
        save_credentials(id, credentials)?;
    }
    if let Err(error) = config.save_to(config_path) {
        if new_account {
            let _ = delete_credentials(&id);
        }
        return Err(error);
    }
    Ok(())
}

async fn refresh_account_models(id: &str, set_default: bool) -> Result<Selection> {
    let token = access_token(id).await?;
    let models = model_list(&token).await?;
    let first = models.first().context("该账号没有可用模型")?.0.clone();
    let selection = Selection {
        provider_id: id.to_owned(),
        model: first,
    };
    let _guard = lock("config")?;
    let mut config = Config::load()?;
    let provider = config
        .providers
        .iter_mut()
        .find(|p| p.id == id && p.kind == ProviderKind::Chatgpt)
        .context("ChatGPT 账号不存在")?;
    merge_account_catalog(provider, models);
    if set_default && config.default.is_none() {
        config.default = Some(selection.clone());
    }
    config.save()?;
    Ok(selection)
}

fn merge_account_catalog(provider: &mut Provider, models: Vec<(String, String, Option<usize>)>) {
    for (id, label, window) in models {
        if !provider.models.contains(&id) {
            provider.models.push(id.clone());
        }
        if let Some(window) = window {
            provider.model_context_windows.insert(id.clone(), window);
        }
        provider.model_labels.insert(id, label);
    }
}

pub(crate) async fn refresh_provider_models(id: &str) -> Result<()> {
    refresh_account_models(id, false).await?;
    Ok(())
}

async fn access_token(id: &str) -> Result<String> {
    access_token_at(id, TOKEN).await
}
async fn access_token_at(id: &str, endpoint: &str) -> Result<String> {
    let lock_id = id.to_owned();
    let _guard = tokio::task::spawn_blocking(move || lock(&lock_id)).await??;
    let mut credentials = load_credentials(id)?;
    if credentials.expires_at <= now()? + 60 {
        let data = exchange_to(
            endpoint,
            &[
                ("grant_type", "refresh_token"),
                ("client_id", &credentials.client_id),
                ("refresh_token", &credentials.refresh_token),
                ("resource", RESOURCE),
            ],
        )
        .await?;
        if data.get("scope").is_some() && !has_scope(&data) {
            bail!("ChatGPT 方案授权已失效，请重新登录");
        }
        credentials.access_token = required(&data, "access_token")?.into();
        credentials.refresh_token = required(&data, "refresh_token")?.into();
        credentials.expires_at = now()?
            + data["expires_in"]
                .as_u64()
                .context("刷新响应缺少 expires_in")?;
        save_credentials(id, &credentials)?;
    }
    Ok(credentials.access_token)
}

pub struct ChatgptProvider {
    pub id: String,
    pub model: String,
}
#[async_trait]
impl ModelProvider for ChatgptProvider {
    fn context_cache_identity(&self) -> Option<String> {
        let bytes = serde_json::to_vec(&("chatgpt", &self.id, &self.model)).ok()?;
        let digest = ring::digest::digest(&ring::digest::SHA256, &bytes);
        Some(
            digest
                .as_ref()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        )
    }

    async fn complete(
        &self,
        request: ModelRequest,
        output: OutputHandler,
    ) -> Result<ModelResponse, BackendError> {
        let token = access_token(&self.id)
            .await
            .map_err(|e| BackendError::Request(format!("{e:#}")))?;
        backends::ResponsesProvider::new(self.model.clone(), token)?
            .complete(request, output)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[tokio::test]
    async fn login_redirect_requires_private_path_and_waits_for_callback() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            await_callback(&listener, Some(("/login/test", "https://auth.openai.com/")))
                .await
                .unwrap()
        });
        for (path, expected) in [
            ("/favicon.ico", "404 Not Found"),
            ("/login/test", "Location: https://auth.openai.com/"),
        ] {
            let mut conn = tokio::net::TcpStream::connect(addr).await.unwrap();
            conn.write_all(format!("GET {path} HTTP/1.1\r\n\r\n").as_bytes())
                .await
                .unwrap();
            let mut reply = String::new();
            conn.read_to_string(&mut reply).await.unwrap();
            assert!(reply.contains(expected));
        }
        let mut conn = tokio::net::TcpStream::connect(addr).await.unwrap();
        conn.write_all(b"GET /auth/callback?code=test HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        assert_eq!(server.await.unwrap().1, "/auth/callback?code=test");
    }

    #[test]
    fn macos_passes_the_complete_login_url_as_one_argument() {
        let url = "https://auth.openai.com/api/accounts/authorize?state=test&redirect_uri=http%3A%2F%2F127.0.0.1%3A1234";
        let command = macos_browser_command(url);
        assert_eq!(command.get_program(), "/usr/bin/open");
        assert_eq!(command.get_args().collect::<Vec<_>>(), [url]);
    }

    #[test]
    fn refreshing_account_merges_models_and_keeps_manual_entries() {
        let mut provider = Provider {
            id: "account".into(),
            name: "ChatGPT".into(),
            base_url: RESOURCE.into(),
            models: vec!["manual".into(), "existing".into()],
            model_labels: Default::default(),
            model_context_windows: [("manual".into(), 8192)].into_iter().collect(),
            has_key: true,
            kind: ProviderKind::Chatgpt,
        };
        merge_account_catalog(
            &mut provider,
            vec![
                ("existing".into(), "Existing".into(), None),
                ("new".into(), "New".into(), Some(128_000)),
            ],
        );
        assert_eq!(provider.models, vec!["manual", "existing", "new"]);
        assert_eq!(provider.model_context_windows["manual"], 8192);
        assert_eq!(provider.model_context_windows["new"], 128_000);
        assert_eq!(provider.model_labels["new"], "New");
    }

    #[test]
    fn validates_callback_state_path_and_client_id() {
        assert_eq!(
            parse_callback(
                "/auth/callback?state=ok&code=abc&client_id=oaiapp_test",
                "ok",
                None
            )
            .unwrap(),
            ("abc".into(), "oaiapp_test".into())
        );
        assert!(parse_callback(
            "/auth/callback?state=wrong&code=abc&client_id=oaiapp_test",
            "ok",
            None
        )
        .is_err());
        assert!(parse_callback(
            "/auth/callback?state=ok&state=ok&code=abc&client_id=oaiapp_test",
            "ok",
            None
        )
        .is_err());
        assert!(parse_callback("/auth/callback?state=ok&error=access_denied", "ok", None).is_err());
        assert!(parse_callback(
            "/auth/callback?state=ok&code=abc&client_id=dynamic_agent_client",
            "ok",
            None
        )
        .is_err());
        assert!(
            parse_callback("/other?state=ok&code=abc&client_id=oaiapp_test", "ok", None).is_err()
        );
        assert_eq!(
            parse_callback(
                "/auth/callback?state=ok&code=abc",
                "ok",
                Some("oaiapp_saved")
            )
            .unwrap()
            .1,
            "oaiapp_saved"
        );
        assert!(parse_callback(
            "/auth/callback?state=ok&code=abc&client_id=other",
            "ok",
            Some("oaiapp_saved")
        )
        .is_err());
    }
    #[tokio::test]
    async fn exchanges_refresh_parameters_with_mock_server() {
        use std::io::{Read, Write};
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
                    let length: usize = headers
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse().unwrap())
                        })
                        .unwrap();
                    if bytes.len() >= end + 4 + length {
                        break;
                    }
                }
            }
            let request = String::from_utf8(bytes).unwrap();
            assert!(request.contains("grant_type=refresh_token"));
            assert!(request.contains("refresh_token=secret%2Btoken"));
            let body = r#"{"access_token":"new","refresh_token":"rotated","expires_in":3600}"#;
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
        });
        let value = exchange_to(
            &format!("http://{address}/token"),
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", "secret+token"),
            ],
        )
        .await
        .unwrap();
        assert_eq!(value["access_token"], "new");
        assert_eq!(value["refresh_token"], "rotated");
        server.join().unwrap();
    }

    #[tokio::test]
    async fn model_catalog_uses_visible_models_and_authentication() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 4096];
            let count = stream.read(&mut buffer).unwrap();
            let headers = String::from_utf8_lossy(&buffer[..count]).to_ascii_lowercase();
            assert!(headers.contains("authorization: bearer test-token"));
            let body = r#"{"models":[{"slug":"visible","display_name":"Visible Model","visibility":"list","context_window":128000},{"slug":"hidden","visibility":"hidden"}]}"#;
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
        });
        let models = model_list_at(&format!("http://{address}/models"), "test-token")
            .await
            .unwrap();
        assert_eq!(
            models,
            vec![("visible".into(), "Visible Model".into(), Some(128000))]
        );
        server.join().unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn refresh_rotates_saved_credentials_and_reuses_new_token() {
        use std::io::{Read, Write};
        let id = uuid::Uuid::new_v4().to_string();
        let original = Credentials {
            client_id: "test-client".into(),
            subject: "subject".into(),
            email: "example".into(),
            access_token: "expired".into(),
            refresh_token: "old-refresh".into(),
            id_token: "identity".into(),
            expires_at: 0,
        };
        save_credentials(&id, &original).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut bytes = Vec::new();
            loop {
                let mut part = [0u8; 2048];
                let n = stream.read(&mut part).unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&part[..n]);
                if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&bytes[..end]);
                    let len: usize = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse().unwrap())
                        })
                        .unwrap();
                    if bytes.len() >= end + 4 + len {
                        break;
                    }
                }
            }
            assert!(String::from_utf8(bytes)
                .unwrap()
                .contains("refresh_token=old-refresh"));
            let body =
                r#"{"access_token":"fresh","refresh_token":"new-refresh","expires_in":3600}"#;
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
        });
        let endpoint = format!("http://{address}/token");
        let first = access_token_at(&id, &endpoint).await;
        let second = access_token_at(&id, &endpoint).await;
        let stored = load_credentials(&id);
        let cleanup = delete_credentials(&id);
        server.join().unwrap();
        assert_eq!(first.unwrap(), "fresh");
        assert_eq!(second.unwrap(), "fresh");
        assert_eq!(stored.unwrap().refresh_token, "new-refresh");
        cleanup.unwrap();
    }
    #[test]
    fn verifies_signed_identity_and_rejects_wrong_claims_or_signature() {
        let keys = json!({"keys":[{"kty":"RSA","kid":"test","alg":"RS256","n":"vmcdxh1f6SXi05mJjKj5hkBVbJaBjdObkdIFExsKhYRrExJfs3aiM94wICnV_x8RIXvGN2HNOyQejMviMTkOaoD6B9rxiPZnGumpwPn_vUATlJtFxQ4hOvu-Q2cf0ubfO3E-2VaJOmBlImRfQNJ6xfh6S1BHpM_FZVYkWkbzGa10jQmOIBkRYzmBiCrXRE8jR9C8MAIUbhqL9K9uidzANOinISq2QGKnFDcgCNiyvGIYkUDYBimO5qql8JjeCyr0MUMgr03-wYNpqXP3djlQAcEisIui5eeyfySF9TMvzeSCCZUfmvxjUI8aHuTaY46qGYg4ZYcU5bJWiLU89bbAmw","e":"AQAB"}]});
        let token = "eyJhbGciOiJSUzI1NiIsImtpZCI6InRlc3QifQ.eyJpc3MiOiJodHRwczovL2F1dGgub3BlbmFpLmNvbSIsInN1YiI6InN1YmplY3QiLCJhdWQiOiJjbGllbnQiLCJub25jZSI6Im5vbmNlIiwiZXhwIjo0MTAyNDQ0ODAwfQ.qzWAUtqcMWqohI6-JKE_zGapDtXbmucZ8zj4usQUcvW1x6fgs4jaYv5kxKfKyEAND4GKp6_TNJil7Cache1SDLjGM_n2IatqmwGQ7Ey0KLwY6S3v7aKaUmQz7b5yBcf_KPUqk2viQ0xfMr7nDEdY9PPIk6sFXmUKmFCq-bBTOW8wZE4PmATf6KrK4UISwQRa_it8TjCahnlNS2OWsMpNM2kx76nUKrQjkj1QLrtdyBf1lQ4g1uiCrJXu4QK_q9-z3sTPwrFpg9W0L1PfCZjJF_IcM60vsZuSWP5jCeHvNjPFyknI3DEQU_glu_9vhnRXFJvLwI2vyPJ57_k8rwyr6g";
        assert_eq!(
            verify_identity(token, "client", "nonce", &keys).unwrap()["sub"],
            "subject"
        );
        assert!(verify_identity(token, "wrong-client", "nonce", &keys).is_err());
        assert!(verify_identity(token, "client", "wrong-nonce", &keys).is_err());
        assert!(verify_identity(&format!("{token}x"), "client", "nonce", &keys).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn authorized_account_is_saved_before_model_catalog_is_available() {
        let id = uuid::Uuid::new_v4().to_string();
        let dir = std::env::temp_dir().join(format!("aster-auth-test-{id}"));
        let path = dir.join("providers.json");
        let credentials = Credentials {
            client_id: "client".into(),
            subject: "subject".into(),
            email: "example".into(),
            access_token: "access".into(),
            refresh_token: "refresh".into(),
            id_token: "identity".into(),
            expires_at: 0,
        };
        let mut provider = Provider {
            id: id.clone(),
            name: "ChatGPT test".into(),
            base_url: RESOURCE.into(),
            models: vec![],
            model_labels: Default::default(),
            model_context_windows: Default::default(),
            has_key: true,
            kind: ProviderKind::Chatgpt,
        };
        persist_authorized(&id, &credentials, &mut provider, &path, true).unwrap();
        let saved_config = Config::load_from(&path).unwrap();
        let saved_credentials = load_credentials(&id);
        let cleanup = delete_credentials(&id);
        assert_eq!(saved_config.providers.len(), 1);
        assert!(saved_config.providers[0].models.is_empty());
        assert_eq!(saved_credentials.unwrap().refresh_token, "refresh");
        cleanup.unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn credential_manager_stores_and_deletes_long_tokens() {
        let id = uuid::Uuid::new_v4().to_string();
        let credentials = Credentials {
            client_id: "client".into(),
            subject: "subject".into(),
            email: "user".into(),
            access_token: "a".repeat(3500),
            refresh_token: "b".repeat(3500),
            id_token: "c".repeat(3500),
            expires_at: 1,
        };
        save_credentials(&id, &credentials).unwrap();
        assert_eq!(
            load_credentials(&id).unwrap().refresh_token,
            credentials.refresh_token
        );
        let mut replacement = credentials;
        replacement.refresh_token = "new".into();
        save_credentials(&id, &replacement).unwrap();
        assert_eq!(load_credentials(&id).unwrap().refresh_token, "new");
        delete_credentials(&id).unwrap();
        assert!(load_credentials(&id).is_err());
    }
}
