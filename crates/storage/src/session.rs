use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: Uuid,
    pub cwd: PathBuf,
    pub messages: Vec<Value>,
    #[serde(default)]
    pub model_selection: Option<Value>,
}

impl Session {
    pub fn new(cwd: PathBuf) -> Self {
        Self {
            id: Uuid::new_v4(),
            cwd,
            messages: Vec::new(),
            model_selection: None,
        }
    }

    pub fn load(path: &Path) -> Result<Self> {
        let data =
            std::fs::read(path).with_context(|| format!("read session {}", path.display()))?;
        if path.extension().is_some_and(|ext| ext == "json") {
            return serde_json::from_slice(&data)
                .with_context(|| format!("parse session {}", path.display()));
        }
        let complete = data.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        let mut lines = data[..complete]
            .split(|b| *b == b'\n')
            .filter(|line| !line.is_empty());
        let header: Value =
            serde_json::from_slice(lines.next().context("session has no complete header")?)?;
        if header["type"] != "session" || header["version"] != 1 {
            bail!("unsupported session header in {}", path.display());
        }
        let mut session = Self {
            id: serde_json::from_value(header["id"].clone())?,
            cwd: serde_json::from_value(header["cwd"].clone())?,
            messages: Vec::new(),
            model_selection: None,
        };
        for line in lines {
            let record: Value = serde_json::from_slice(line)
                .with_context(|| format!("parse session {}", path.display()))?;
            if record["type"] == "message" {
                session.messages.push(
                    record
                        .get("message")
                        .context("session message missing payload")?
                        .clone(),
                );
            }
            if record["type"] == "model_selection" {
                session.model_selection = record.get("selection").cloned();
            }
        }
        Ok(session)
    }

    /// Create a new log, including any history imported from a legacy session.
    pub fn create_log(&self, path: &Path) -> Result<()> {
        let directory = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        std::fs::create_dir_all(directory)?;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .with_context(|| format!("create session {}", path.display()))?;
        write_record(
            &mut file,
            &json!({"type":"session", "version":1, "id":self.id, "cwd":self.cwd}),
        )?;
        for message in &self.messages {
            write_record(&mut file, &json!({"type":"message", "message":message}))?;
        }
        if let Some(selection) = &self.model_selection {
            write_record(
                &mut file,
                &json!({"type":"model_selection", "selection":selection}),
            )?;
        }
        Ok(())
    }

    pub fn append(path: &Path, message: &Value) -> Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(path)
            .with_context(|| format!("append session {}", path.display()))?;
        write_record(&mut file, &json!({"type":"message", "message":message}))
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
        if !data.ends_with(b"\n") {
            let complete = data.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
            std::fs::OpenOptions::new()
                .write(true)
                .open(path)?
                .set_len(complete as u64)?;
        }
        Ok(())
    }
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
    fn incomplete_tail_can_be_recovered_before_appending() {
        let dir = std::env::temp_dir().join(format!("aster-session-{}", Uuid::new_v4()));
        let path = dir.join("session.jsonl");
        let session = Session::new(dir.clone());
        session.create_log(&path).unwrap();
        Session::append(&path, &json!({"role":"user","content":"hello"})).unwrap();
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(b"{\"type\":\"message\"").unwrap();
        drop(file);
        assert_eq!(Session::load(&path).unwrap().messages.len(), 1);
        Session::repair_tail(&path).unwrap();
        Session::append(&path, &json!({"role":"assistant","content":"world"})).unwrap();
        let restored = Session::load(&path).unwrap();
        assert_eq!(restored.messages.len(), 2);
        assert_eq!(restored.messages[1]["content"], "world");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
