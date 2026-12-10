use anyhow::{bail, Context, Result};
use domain::ToolDefinition;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(crate) fn shell_description() -> &'static str {
    if cfg!(windows) {
        "PowerShell (powershell.exe -NoProfile -NonInteractive -Command)"
    } else {
        "POSIX shell (sh -c), not PowerShell"
    }
}

pub fn definitions() -> Vec<ToolDefinition> {
    vec![
        definition(
            "read",
            "Read a UTF-8 file from the working directory.",
            json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}),
        ),
        definition(
            "write",
            "Create or overwrite a UTF-8 file.",
            json!({"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"],"additionalProperties":false}),
        ),
        definition(
            "edit",
            "Replace one exact, unique occurrence of old_text with new_text in a UTF-8 file.",
            json!({"type":"object","properties":{"path":{"type":"string"},"old_text":{"type":"string"},"new_text":{"type":"string"}},"required":["path","old_text","new_text"],"additionalProperties":false}),
        ),
        definition(
            "bash",
            &format!(
                "Run a shell command in the working directory using {}.",
                shell_description()
            ),
            json!({"type":"object","properties":{"command":{"type":"string"}},"required":["command"],"additionalProperties":false}),
        ),
    ]
}

fn definition(name: &str, description: &str, parameters: Value) -> ToolDefinition {
    ToolDefinition {
        name: name.into(),
        description: description.into(),
        parameters,
    }
}

fn string<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .with_context(|| format!("missing string argument: {key}"))
}

fn resolve(cwd: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        path.to_owned()
    } else {
        cwd.join(path)
    }
}

pub async fn execute(cwd: &Path, name: &str, args: &Value) -> Result<String> {
    match name {
        "read" => {
            let path = resolve(cwd, string(args, "path")?);
            let data = std::fs::read_to_string(&path)
                .with_context(|| format!("read {}", path.display()))?;
            if data.len() > 100_000 {
                bail!("file exceeds 100 KB; use a shell command to read a smaller part");
            }
            Ok(data)
        }
        "write" => {
            let path = resolve(cwd, string(args, "path")?);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&path, string(args, "content")?)
                .with_context(|| format!("write {}", path.display()))?;
            Ok(format!("Wrote {}", path.display()))
        }
        "edit" => {
            let path = resolve(cwd, string(args, "path")?);
            let before = std::fs::read_to_string(&path)
                .with_context(|| format!("read {}", path.display()))?;
            let old = string(args, "old_text")?;
            if old.is_empty() || before.matches(old).count() != 1 {
                bail!("old_text must be nonempty and match exactly once");
            }
            std::fs::write(&path, before.replacen(old, string(args, "new_text")?, 1))?;
            Ok(format!("Updated {}", path.display()))
        }
        "bash" => {
            let command = string(args, "command")?;
            #[cfg(windows)]
            let mut process = {
                let mut c = tokio::process::Command::new("powershell.exe");
                c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
                c
            };
            #[cfg(not(windows))]
            let mut process = {
                let mut c = tokio::process::Command::new("sh");
                c.args(["-c", command]);
                c
            };
            process.current_dir(cwd).kill_on_drop(true);
            let output = tokio::time::timeout(Duration::from_secs(120), process.output())
                .await
                .context("command timed out after 120 seconds")??;
            let mut text = format!(
                "exit code: {}\n{}{}",
                output
                    .status
                    .code()
                    .map_or_else(|| "terminated".into(), |n| n.to_string()),
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            if text.len() > 100_000 {
                let mut end = 100_000;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                text.truncate(end);
                text.push_str("\n[output truncated]");
            }
            Ok(text)
        }
        _ => bail!("unknown tool: {name}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn edit_requires_a_unique_match() {
        let dir = std::env::temp_dir().join(format!("aster-tools-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "one one").unwrap();
        assert!(execute(
            &dir,
            "edit",
            &json!({"path":"a.txt","old_text":"one","new_text":"two"})
        )
        .await
        .is_err());
        execute(
            &dir,
            "edit",
            &json!({"path":"a.txt","old_text":"one one","new_text":"two"}),
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "two");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
