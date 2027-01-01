use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use domain::{ContentBlock, Message, ToolCall, ToolResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopKind {
    ModelStopped,
    ToolStopped,
    CleanupFailed,
    ToolResultUnknown,
    ToolNotExecuted,
    ToolCompleted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopRecord {
    pub after_message: usize,
    pub kind: StopKind,
    pub detail: String,
}

/// A derived cache. Original messages remain the source of truth.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextSummary {
    pub version: u32,
    pub cut: usize,
    pub text: String,
    pub source_hash: String,
    pub summary_hash: String,
    pub identity_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageSnapshot {
    pub after_message: usize,
    pub usage: domain::ModelUsage,
    pub request_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDetail {
    pub elapsed_ms: u64,
    #[serde(default)]
    pub output: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    #[serde(default)]
    pub tool_details: std::collections::BTreeMap<usize, ToolDetail>,
    #[serde(default)]
    pub plan: Option<domain::Plan>,
    #[serde(default)]
    pub billing: domain::Billing,
    #[serde(default)]
    pub windows: std::collections::BTreeMap<String, usize>,
    #[serde(default)]
    pub usage: Option<UsageSnapshot>,
    pub id: Uuid,
    pub cwd: PathBuf,
    pub messages: Vec<Message>,
    #[serde(default)]
    pub stops: Vec<StopRecord>,
    #[serde(default)]
    pub undone: Vec<usize>,
    #[serde(default)]
    pub context_summary: Option<ContextSummary>,
    #[serde(default)]
    pub model_selection: Option<Value>,
}

impl Session {
    pub fn new(cwd: PathBuf) -> Self {
        Self {
            id: Uuid::new_v4(),
            cwd,
            tool_details: Default::default(),
            plan: None,
            messages: Vec::new(),
            stops: Vec::new(),
            billing: Default::default(),
            windows: Default::default(),
            usage: None,
            undone: Vec::new(),
            context_summary: None,
            model_selection: None,
        }
    }

    pub fn load(path: &Path) -> Result<Self> {
        let data =
            std::fs::read(path).with_context(|| format!("read session {}", path.display()))?;
        if path.extension().is_some_and(|ext| ext == "json") {
            let value: Value = serde_json::from_slice(&data)
                .with_context(|| format!("parse session {}", path.display()))?;
            let messages = value["messages"]
                .as_array()
                .context("legacy session messages missing")?
                .iter()
                .map(legacy_message)
                .collect::<Result<Vec<_>>>()?;
            return Ok(Self {
                id: serde_json::from_value(value["id"].clone())?,
                cwd: serde_json::from_value(value["cwd"].clone())?,
                messages,
                tool_details: Default::default(),
                plan: None,
                stops: serde_json::from_value(
                    value.get("stops").cloned().unwrap_or_else(|| json!([])),
                )?,
                billing: Default::default(),
                windows: Default::default(),
                usage: None,
                undone: Vec::new(),
                context_summary: None,
                model_selection: value
                    .get("model_selection")
                    .filter(|v| !v.is_null())
                    .cloned(),
            });
        }
        let complete = valid_end(&data);
        let mut lines = data[..complete]
            .split(|b| *b == b'\n')
            .filter(|line| !line.is_empty());
        let header: Value =
            serde_json::from_slice(lines.next().context("session has no complete header")?)?;
        if header["type"] != "session" || (header["version"] != 1 && header["version"] != 2) {
            bail!("unsupported session header in {}", path.display());
        }
        let mut session = Self {
            id: serde_json::from_value(header["id"].clone())?,
            cwd: serde_json::from_value(header["cwd"].clone())?,
            messages: Vec::new(),
            tool_details: Default::default(),
            plan: None,
            stops: Vec::new(),
            billing: Default::default(),
            windows: Default::default(),
            usage: None,
            undone: Vec::new(),
            context_summary: None,
            model_selection: None,
        };
        let mut draft = String::new();
        for line in lines {
            let record: Value = serde_json::from_slice(line)
                .with_context(|| format!("parse session {}", path.display()))?;
            if record["type"] == "plan" {
                if let Ok(plan) = serde_json::from_value::<domain::Plan>(record["plan"].clone()) {
                    if plan.validate().is_ok() {
                        session.plan = Some(plan);
                    }
                }
            }
            if record["type"] == "billing" {
                session.billing = serde_json::from_value(record["billing"].clone())?;
            }
            if record["type"] == "delta" {
                draft.push_str(record["text"].as_str().context("invalid stream delta")?);
            }
            if record["type"] == "context_window" {
                if let (Some(key), Some(n)) = (
                    record["identity"].as_str(),
                    record["tokens"]
                        .as_u64()
                        .and_then(|n| usize::try_from(n).ok())
                        .filter(|&n| n >= 1024),
                ) {
                    session.windows.insert(key.to_owned(), n);
                }
            }
            if record["type"] == "stop" {
                draft.clear();
            }
            if record["type"] == "message" {
                session.messages.push(legacy_message(
                    record
                        .get("message")
                        .context("session message missing payload")?,
                )?);
            }
            if record["type"] == "typed_message" {
                let message: Message = serde_json::from_value(record["message"].clone())?;
                if matches!(message, Message::User { .. } | Message::UserImages { .. }) {
                    session.recover_draft(&mut draft);
                }
                draft.clear();
                match &message {
                    Message::User { .. } | Message::UserImages { .. } => {
                        session.billing.begin_turn()
                    }
                    Message::Assistant { .. } => {
                        if let Some(billing) = record.get("billing").filter(|b| !b.is_null()) {
                            session.billing = serde_json::from_value(billing.clone())?;
                        } else {
                            session.billing.record(
                                serde_json::from_value(record["usage"]["usage"].clone()).ok(),
                            );
                        }
                    }
                    _ => {}
                }
                session.messages.push(message);
                if matches!(session.messages.last(), Some(Message::ToolResult { .. })) {
                    if let Ok(detail) =
                        serde_json::from_value::<ToolDetail>(record["tool_detail"].clone())
                    {
                        if detail.output.as_ref().is_none_or(|v| v.len() <= 1_100_000) {
                            session
                                .tool_details
                                .insert(session.messages.len() - 1, detail);
                        }
                    }
                }
                if let Ok(snapshot) =
                    serde_json::from_value::<UsageSnapshot>(record["usage"].clone())
                {
                    if snapshot.after_message == session.messages.len()
                        && matches!(session.messages.last(), Some(Message::Assistant { .. }))
                    {
                        session.usage = Some(snapshot);
                    }
                }
            }
            if record["type"] == "stop" {
                session
                    .stops
                    .push(serde_json::from_value(record["stop"].clone())?);
            }
            if record["type"] == "undo" {
                session
                    .undone
                    .push(serde_json::from_value(record["start"].clone())?);
            }
            if record["type"] == "context_summary" {
                // A malformed derived cache must not make the original conversation unreadable.
                session.context_summary = serde_json::from_value(record["summary"].clone()).ok();
            }
            if record["type"] == "model_selection" {
                if session.model_selection.as_ref() != record.get("selection") {
                    session.billing.begin_turn();
                }
                session.model_selection = record.get("selection").cloned();
            }
        }
        session.recover_draft(&mut draft);
        if complete < data.len() {
            session.stops.push(StopRecord {
                after_message: session.messages.len(),
                kind: StopKind::ModelStopped,
                detail: "日志末尾损坏，仅恢复完整记录。".into(),
            });
        }
        Ok(session)
    }

    fn recover_draft(&mut self, draft: &mut String) {
        if draft.is_empty() {
            return;
        }
        self.messages.push(Message::Assistant {
            content: vec![ContentBlock::Text {
                text: std::mem::take(draft),
            }],
        });
        self.stops.push(StopRecord {
            after_message: self.messages.len(),
            kind: StopKind::ModelStopped,
            detail: "已恢复部分回复，生成未完成。".into(),
        });
    }

    pub fn append_delta(path: &Path, text: &str) -> Result<()> {
        let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
        write_record(&mut file, &json!({"type":"delta","text":text}))
    }

    /// Create a new log, including any history imported from a legacy session.
    pub fn create_log(&self, path: &Path) -> Result<()> {
        let directory = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        std::fs::create_dir_all(directory)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(path)
            .with_context(|| format!("create session {}", path.display()))?;
        write_record(
            &mut file,
            &json!({"type":"session", "version":2, "id":self.id, "cwd":self.cwd}),
        )?;
        if let Some(plan) = &self.plan {
            write_record(&mut file, &json!({"type":"plan","plan":plan}))?;
        }
        for (key, tokens) in &self.windows {
            write_record(
                &mut file,
                &json!({"type":"context_window","identity":key,"tokens":tokens}),
            )?;
        }
        for (i, message) in self.messages.iter().enumerate() {
            write_record(
                &mut file,
                &json!({"type":"typed_message", "message":message,"usage":self.usage.as_ref().filter(|u|u.after_message==i+1),"tool_detail":self.tool_details.get(&i)}),
            )?;
        }
        for start in &self.undone {
            write_record(&mut file, &json!({"type":"undo","start":start}))?;
        }
        for stop in &self.stops {
            write_record(&mut file, &json!({"type":"stop", "stop":stop}))?;
        }
        if let Some(summary) = &self.context_summary {
            write_record(
                &mut file,
                &json!({"type":"context_summary", "summary":summary}),
            )?;
        }
        if let Some(selection) = &self.model_selection {
            write_record(
                &mut file,
                &json!({"type":"model_selection", "selection":selection}),
            )?;
        }
        if self.billing.session.requests > 0 {
            write_record(&mut file, &json!({"type":"billing","billing":self.billing}))?;
        }
        Ok(())
    }

    pub fn append(path: &Path, message: &Message) -> Result<()> {
        Self::append_with_usage(path, message, None, None)
    }
    pub fn append_with_usage(
        path: &Path,
        message: &Message,
        usage: Option<&UsageSnapshot>,
        billing: Option<&domain::Billing>,
    ) -> Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(path)
            .with_context(|| format!("append session {}", path.display()))?;
        write_record(
            &mut file,
            &json!({"type":"typed_message", "message":message,"usage":usage,"billing":billing}),
        )
    }

    pub fn append_billing(path: &Path, billing: &domain::Billing) -> Result<()> {
        let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
        write_record(&mut file, &json!({"type":"billing","billing":billing}))
    }

    pub fn append_plan(path: &Path, plan: &domain::Plan) -> Result<()> {
        let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
        write_record(&mut file, &json!({"type":"plan","plan":plan}))
    }
    pub fn append_tool_result(path: &Path, message: &Message, detail: &ToolDetail) -> Result<()> {
        let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
        write_record(
            &mut file,
            &json!({"type":"typed_message","message":message,"tool_detail":detail}),
        )
    }

    pub fn append_undo(path: &Path, start: usize) -> Result<()> {
        let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
        write_record(&mut file, &json!({"type":"undo","start":start}))
    }

    pub fn append_stop(path: &Path, stop: &StopRecord) -> Result<()> {
        let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
        write_record(&mut file, &json!({"type":"stop", "stop":stop}))
    }

    pub fn append_context_summary(path: &Path, summary: &ContextSummary) -> Result<()> {
        let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = file.metadata()?.permissions().mode();
            if mode & 0o077 != 0 {
                file.set_permissions(std::fs::Permissions::from_mode(mode & !0o077))
                    .context("cannot make session log private before saving context summary")?;
            }
        }
        write_record(
            &mut file,
            &json!({"type":"context_summary", "summary":summary}),
        )
    }

    pub fn append_window(path: &Path, key: &str, tokens: usize) -> Result<()> {
        let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
        write_record(
            &mut file,
            &json!({"type":"context_window","identity":key,"tokens":tokens}),
        )
    }

    pub fn append_selection(path: &Path, selection: &Value) -> Result<()> {
        let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
        write_record(
            &mut file,
            &json!({"type":"model_selection", "selection":selection}),
        )
    }

    /// Discard only an unfinished trailing line after an interrupted write.
    pub fn repair_tail(path: &Path) -> Result<()> {
        let data = std::fs::read(path)?;
        Self::load(path)?;
        let complete = valid_end(&data);
        if complete < data.len() {
            std::fs::OpenOptions::new()
                .write(true)
                .open(path)?
                .set_len(complete as u64)?;
        }
        Ok(())
    }
}

// Read the OpenAI-shaped messages written by earlier versions of Aster.
fn legacy_message(value: &Value) -> Result<Message> {
    let role = value
        .get("role")
        .and_then(Value::as_str)
        .context("legacy message missing role")?;
    let text = || {
        value
            .get("content")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .context("legacy message missing text")
    };
    Ok(match role {
        "system" => Message::System { text: text()? },
        "user" => Message::User { text: text()? },
        "tool" => Message::ToolResult {
            result: ToolResult {
                call_id: value
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .context("legacy tool result missing id")?
                    .into(),
                output: text()?,
                is_error: false,
            },
        },
        "assistant" => {
            let mut content = Vec::new();
            if value
                .get("content")
                .is_some_and(|v| !v.is_null() && !v.is_string())
            {
                bail!("unsupported legacy assistant content");
            }
            if let Some(text) = value
                .get("content")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                content.push(ContentBlock::Text { text: text.into() });
            }
            if let Some(calls) = value.get("tool_calls") {
                for call in calls
                    .as_array()
                    .context("legacy tool calls must be an array")?
                {
                    let function = call
                        .get("function")
                        .context("legacy call missing function")?;
                    content.push(ContentBlock::ToolCall {
                        call: ToolCall {
                            id: call
                                .get("id")
                                .and_then(Value::as_str)
                                .context("legacy call missing id")?
                                .into(),
                            name: function
                                .get("name")
                                .and_then(Value::as_str)
                                .context("legacy call missing name")?
                                .into(),
                            arguments: function
                                .get("arguments")
                                .and_then(Value::as_str)
                                .context("legacy call missing arguments")?
                                .into(),
                        },
                    });
                }
            }
            Message::Assistant { content }
        }
        _ => bail!("unsupported legacy message role: {role}"),
    })
}

// A corrupt final record can be discarded. Never skip a hole inside history.
fn valid_end(data: &[u8]) -> usize {
    let mut end = data.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    if end > 0 {
        let start = data[..end - 1]
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |i| i + 1);
        if start > 0 && serde_json::from_slice::<Value>(&data[start..end]).is_err() {
            end = start;
        }
    }
    end
}

fn write_record(file: &mut std::fs::File, record: &Value) -> Result<()> {
    let mut data = serde_json::to_vec(record)?;
    data.push(b'\n');
    file.write_all(&data)?;
    file.flush()?;
    Ok(())
}

pub fn latest(directory: &Path) -> Result<Option<PathBuf>> {
    if !directory.exists() {
        return Ok(None);
    }
    let mut files = Vec::new();
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|ext| ext == "json" || ext == "jsonl")
        {
            files.push((entry.metadata()?.modified()?, path));
        }
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(files.into_iter().next().map(|(_, path)| path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_message_roundtrips_in_session_log() {
        let dir = std::env::temp_dir().join(format!("aster-image-session-{}", Uuid::new_v4()));
        let path = dir.join("session.jsonl");
        Session::new(dir.clone()).create_log(&path).unwrap();
        let message = Message::UserImages {
            text: "what is this?".into(),
            images: vec![domain::ImageAttachment {
                media_type: "image/png".into(),
                data_base64: "YWJj".into(),
            }],
        };
        Session::append(&path, &message).unwrap();
        assert_eq!(Session::load(&path).unwrap().messages, vec![message]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn malformed_context_cache_does_not_lose_session_history() {
        let dir = std::env::temp_dir().join(format!("aster-summary-record-{}", Uuid::new_v4()));
        let path = dir.join("session.jsonl");
        let session = Session::new(dir.clone());
        session.create_log(&path).unwrap();
        let message = Message::User {
            text: "preserve this".into(),
        };
        Session::append(&path, &message).unwrap();
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        write_record(
            &mut file,
            &json!({"type":"context_summary", "summary":{"cut":"invalid"}}),
        )
        .unwrap();
        let restored = Session::load(&path).unwrap();
        assert_eq!(restored.messages, vec![message]);
        assert!(restored.context_summary.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn persisting_summary_makes_legacy_log_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("aster-summary-perms-{}", Uuid::new_v4()));
        let path = dir.join("session.jsonl");
        Session::new(dir.clone()).create_log(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        Session::append_context_summary(
            &path,
            &ContextSummary {
                version: 1,
                cut: 2,
                text: "summary".into(),
                source_hash: "hash".into(),
                summary_hash: "summary-hash".into(),
                identity_hash: "identity".into(),
            },
        )
        .unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o077,
            0
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn crash_during_stream_is_idempotent() {
        let path = std::env::temp_dir().join(format!("{}.jsonl", Uuid::new_v4()));
        Session::new(".".into()).create_log(&path).unwrap();
        Session::append_delta(&path, "部分").unwrap();
        Session::append_delta(&path, "回复").unwrap();
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{bad}\n")
            .unwrap();
        for _ in 0..2 {
            let recovered = Session::load(&path).unwrap();
            assert_eq!(recovered.messages.len(), 1);
            assert!(recovered.stops[0].detail.contains("未完成"));
            Session::repair_tail(&path).unwrap();
        }
        Session::append(
            &path,
            &Message::User {
                text: "next".into(),
            },
        )
        .unwrap();
        assert_eq!(Session::load(&path).unwrap().messages.len(), 2);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn incomplete_tail_can_be_recovered_before_appending() {
        let dir = std::env::temp_dir().join(format!("aster-session-{}", Uuid::new_v4()));
        let path = dir.join("session.jsonl");
        let session = Session::new(dir.clone());
        session.create_log(&path).unwrap();
        Session::append(
            &path,
            &Message::User {
                text: "hello".into(),
            },
        )
        .unwrap();
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(b"{\"type\":\"message\"").unwrap();
        drop(file);
        assert_eq!(Session::load(&path).unwrap().messages.len(), 1);
        Session::repair_tail(&path).unwrap();
        Session::append(
            &path,
            &Message::Assistant {
                content: vec![ContentBlock::Text {
                    text: "world".into(),
                }],
            },
        )
        .unwrap();
        let restored = Session::load(&path).unwrap();
        assert_eq!(restored.messages.len(), 2);
        assert_eq!(
            restored.messages[1],
            Message::Assistant {
                content: vec![ContentBlock::Text {
                    text: "world".into()
                }]
            }
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn legacy_jsonl_with_tool_call_can_be_continued() {
        let dir = std::env::temp_dir().join(format!("aster-legacy-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("legacy.jsonl");
        let id = Uuid::new_v4();
        let records = [
            json!({"type":"session","version":1,"id":id,"cwd":dir}),
            json!({"type":"message","message":{"role":"user","content":"read"}}),
            json!({"type":"message","message":{"role":"assistant","content":null,"tool_calls":[{"id":"call-1","type":"function","function":{"name":"read","arguments":"{bad"}}]}}),
            json!({"type":"message","message":{"role":"tool","tool_call_id":"call-1","content":"invalid arguments"}}),
        ];
        std::fs::write(
            &path,
            records.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        let loaded = Session::load(&path).unwrap();
        assert!(
            matches!(&loaded.messages[1], Message::Assistant { content } if matches!(&content[0], ContentBlock::ToolCall { call } if call.arguments == "{bad"))
        );
        assert!(
            matches!(&loaded.messages[2], Message::ToolResult { result } if result.call_id == "call-1")
        );
        Session::append(
            &path,
            &Message::User {
                text: "continue".into(),
            },
        )
        .unwrap();
        let reloaded = Session::load(&path).unwrap();
        assert_eq!(reloaded.messages.len(), 4);
        assert_eq!(
            reloaded.messages[3],
            Message::User {
                text: "continue".into()
            }
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
