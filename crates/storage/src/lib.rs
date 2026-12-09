use std::path::Path;

use anyhow::Context;
use domain::RunResult;
use tokio::fs::OpenOptions;
use tokio::io::AsyncWriteExt;

pub mod session;

pub async fn append_jsonl(path: impl AsRef<Path>, result: &RunResult) -> anyhow::Result<()> {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .await
        .context("open result file")?;
    let line = serde_json::to_string(result).context("serialize run result")?;
    file.write_all(line.as_bytes())
        .await
        .context("write result")?;
    file.write_all(b"\n")
        .await
        .context("write result newline")?;
    Ok(())
}
