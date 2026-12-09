use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Debug, Serialize, Deserialize)]
pub struct Session {
    pub id: Uuid,
    pub cwd: PathBuf,
    pub messages: Vec<Value>,
}

impl Session {
    pub fn new(cwd: PathBuf) -> Self {
        Self {
            id: Uuid::new_v4(),
            cwd,
            messages: Vec::new(),
        }
    }

    pub fn load(path: &Path) -> Result<Self> {
        let data =
            std::fs::read(path).with_context(|| format!("read session {}", path.display()))?;
        serde_json::from_slice(&data).with_context(|| format!("parse session {}", path.display()))
    }

    pub fn save(&self, directory: &Path) -> Result<PathBuf> {
        self.save_to(&directory.join(format!("{}.json", self.id)))
    }

    pub fn save_to(&self, path: &Path) -> Result<PathBuf> {
        let directory = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(directory)
            .with_context(|| format!("create session directory {}", directory.display()))?;
        let temp = directory.join(format!("{}.tmp", self.id));
        std::fs::write(&temp, serde_json::to_vec_pretty(self)?)?;
        // Windows rename does not replace an existing file.
        if path.exists() {
            std::fs::remove_file(&path)?;
        }
        std::fs::rename(temp, path)?;
        Ok(path.to_owned())
    }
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
            .is_some_and(|extension| extension == "json")
        {
            files.push((entry.metadata()?.modified()?, path));
        }
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(files.into_iter().next().map(|(_, path)| path))
}
