use crate::FileAccess;
use anyhow::{bail, Context, Result};
use domain::ToolDefinition;
use serde_json::{json, Value};
use std::path::Path;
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
        definition("update_plan","Create or replace the current task plan. Update statuses as work actually progresses; mark blocked with a reason. Do not mark work complete before verification.",json!({"type":"object","properties":{"steps":{"type":"array","minItems":1,"maxItems":32,"items":{"type":"object","properties":{"text":{"type":"string"},"status":{"type":"string","enum":["pending","in_progress","completed","blocked","cancelled"]},"reason":{"type":"string"}},"required":["text","status"],"additionalProperties":false}}},"required":["steps"],"additionalProperties":false})),
        definition("task_list","List managed tasks in this session.",json!({"type":"object","properties":{},"additionalProperties":false})),
        definition("task_output","Read managed task output and status.",json!({"type":"object","properties":{"id":{"type":"integer"}},"required":["id"],"additionalProperties":false})),
        definition("task_input","Write exact text to managed task stdin, or close stdin when text omitted. Requires approval.",json!({"type":"object","properties":{"id":{"type":"integer"},"text":{"type":"string"}},"required":["id"],"additionalProperties":false})),
        definition("task_stop","Stop a managed task.",json!({"type":"object","properties":{"id":{"type":"integer"}},"required":["id"],"additionalProperties":false})),
        definition("glob","Find files by glob relative to path (default .). Use **/*.rs for recursive paths. Continue with next_offset as offset.",
        json!({"type":"object","properties":{"pattern":{"type":"string"},"path":{"type":"string"},"offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":200}},"required":["pattern"],"additionalProperties":false})),
        definition("grep","Search UTF-8 files for a Rust regex, optionally filtered by glob. Returns paths and 1-based lines. Continue with next_offset as offset.",
        json!({"type":"object","properties":{"pattern":{"type":"string"},"glob":{"type":"string"},"path":{"type":"string"},"offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":200}},"required":["pattern"],"additionalProperties":false})),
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
            "delete",
            "Delete one regular UTF-8 file.",
            json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}),
        ),
        definition("apply_patch","Apply exact unified diff hunks to 1-32 existing UTF-8 files in one approval. One entry per path. Use @@ -start,count +start,count @@ with original line numbers, context and +/- lines. Include unchanged context for insertions. No creation, deletion or renaming.",
        json!({"type":"object","properties":{"files":{"type":"array","minItems":1,"maxItems":32,"items":{"type":"object","properties":{"path":{"type":"string"},"patch":{"type":"string"}},"required":["path","patch"],"additionalProperties":false}}},"required":["files"],"additionalProperties":false})),
        definition(
            "edit",
            "Replace one exact, unique occurrence of old_text with new_text in a UTF-8 file.",
            json!({"type":"object","properties":{"path":{"type":"string"},"old_text":{"type":"string"},"new_text":{"type":"string"}},"required":["path","old_text","new_text"],"additionalProperties":false}),
        ),
        definition(
            "bash",
            &format!(
                "Run a shell command in the working directory using {}. Set background=true to start a managed task with interactive stdin. Set tty=true with background=true for programs requiring a terminal.",
                shell_description()
            ),
            json!({"type":"object","properties":{"command":{"type":"string"},"background":{"type":"boolean"},"tty":{"type":"boolean"},"timeout_seconds":{"type":"integer","minimum":1,"maximum":86400}},"required":["command"],"additionalProperties":false}),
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

pub async fn execute(cwd: &Path, name: &str, args: &Value) -> Result<String> {
    let access = FileAccess::new(cwd, &[], &[])?;
    execute_with_access(&access, cwd, name, args).await
}

pub(crate) fn check_file_access(
    access: &FileAccess,
    cwd: &Path,
    name: &str,
    args: &Value,
) -> Result<()> {
    match name {
        "read" => access.check(cwd, string(args, "path")?, true, false),
        "write" => access.check(cwd, string(args, "path")?, false, true),
        "edit" | "delete" => access.check(cwd, string(args, "path")?, true, true),
        _ => Ok(()),
    }
}

pub(crate) async fn execute_with_access(
    access: &FileAccess,
    cwd: &Path,
    name: &str,
    args: &Value,
) -> Result<String> {
    let (_sender, mut cancel) = tokio::sync::watch::channel(false);
    execute_cancellable(access, cwd, name, args, &mut cancel, None).await
}

pub(crate) async fn execute_cancellable(
    access: &FileAccess,
    cwd: &Path,
    name: &str,
    args: &Value,
    cancel: &mut tokio::sync::watch::Receiver<bool>,
    preview: Option<&domain::OutputHandler>,
) -> Result<String> {
    execute_with_timeout(
        access,
        cwd,
        name,
        args,
        cancel,
        Duration::from_secs(120),
        preview,
    )
    .await
}

async fn execute_with_timeout(
    access: &FileAccess,
    cwd: &Path,
    name: &str,
    args: &Value,
    cancel: &mut tokio::sync::watch::Receiver<bool>,
    timeout_duration: Duration,
    preview: Option<&domain::OutputHandler>,
) -> Result<String> {
    if *cancel.borrow() {
        bail!("Tool was not executed because the response was stopped.");
    }
    match name {
        "glob" | "grep" => {
            let (access, cwd, args, rx) =
                (access.clone(), cwd.to_owned(), args.clone(), cancel.clone());
            let grep = name == "grep";
            tokio::task::spawn_blocking(move || access.search(&cwd, grep, &args, &rx)).await?
        }
        "delete" | "apply_patch" => access
            .plan(cwd, name, args)?
            .context("missing file change")?
            .apply(),
        "read" => access.read(cwd, string(args, "path")?),
        "write" => {
            let path = string(args, "path")?;
            access.write(cwd, path, string(args, "content")?)?;
            Ok(format!("Wrote {path}"))
        }
        "edit" => {
            let path = string(args, "path")?;
            access.edit(
                cwd,
                path,
                string(args, "old_text")?,
                string(args, "new_text")?,
            )?;
            Ok(format!("Updated {path}"))
        }
        "bash" => {
            let command = string(args, "command")?;
            #[cfg(windows)]
            let mut process = {
                let mut c = tokio::process::Command::new("powershell.exe");
                c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
                c.current_dir(cwd);
                c
            };
            #[cfg(not(windows))]
            let mut process = {
                let mut c = tokio::process::Command::new("sh");
                c.args(["-c", command]);
                c.current_dir(cwd);
                c
            };
            process
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true);
            #[cfg(unix)]
            process.process_group(0);
            let child = process.spawn().context("failed to start command")?;
            let pid = child.id().context("command process ID unavailable")?;
            #[cfg(unix)]
            let mut guard = ProcessGroupGuard(Some(pid));
            let output = collect_output(child, preview);
            tokio::pin!(output);
            let timeout = tokio::time::sleep(timeout_duration);
            tokio::pin!(timeout);
            let stopped = tokio::select! {
                biased;
                result = &mut output => {
                    #[cfg(unix)] { guard.0 = None; }
                    let output = result?;
                    return Ok(format_output(output));
                }
                _ = wait_cancel(cancel) => Some("interrupted"),
                _ = &mut timeout => Some("timed out"),
            };
            let reason = stopped.unwrap();
            #[cfg(target_os = "linux")]
            let descendants = tracked_descendants(pid);
            let cleanup = terminate_process_tree(pid).await;
            let reaped = tokio::time::timeout(Duration::from_secs(3), &mut output).await;
            #[cfg(unix)]
            {
                guard.0 = None;
            }
            let cleanup_failed = cleanup.is_err() || !matches!(reaped, Ok(Ok(_)));
            let detail = match (cleanup, reaped) {
                (Ok(()), Ok(Ok(_))) => "tool process exited after cleanup; detached or reparented background tasks cannot be verified".to_owned(),
                (cleanup, reaped) => format!("WARNING: cleanup failed or process exit could not be confirmed (cleanup: {}; wait: {}); background tasks may still be running", cleanup.err().map_or_else(|| "ok".to_owned(), |e| e.to_string()), match reaped { Ok(Ok(_)) => "exited".to_owned(), Ok(Err(e)) => e.to_string(), Err(_) => "timed out".to_owned() }),
            };
            let verification = remaining_processes(pid);
            #[cfg(target_os = "linux")]
            let verification = {
                let survivors = surviving_descendants(&descendants);
                if survivors.is_empty() {
                    verification
                } else {
                    format!("{verification}; WARNING: tracked descendant PIDs still running: {survivors:?}")
                }
            };
            return Err(CommandStop {
                cleanup_failed: cleanup_failed || verification.contains("WARNING:"),
                detail: format!("Command {reason} (root PID {pid}): {detail}; {verification}"),
            }
            .into());
        }
        _ => bail!("unknown tool: {name}"),
    }
}

#[derive(Debug)]
pub(crate) struct CommandStop {
    pub cleanup_failed: bool,
    detail: String,
}
impl std::fmt::Display for CommandStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.detail)
    }
}
impl std::error::Error for CommandStop {}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy)]
struct ProcessSnapshot {
    pid: u32,
    parent: u32,
    start: u64,
    state: char,
}

#[cfg(target_os = "linux")]
fn process_snapshot(pid: u32) -> Option<ProcessSnapshot> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, rest) = stat.rsplit_once(')')?;
    let fields: Vec<_> = rest.split_whitespace().collect();
    Some(ProcessSnapshot {
        pid,
        state: fields.first()?.chars().next()?,
        parent: fields.get(1)?.parse().ok()?,
        start: fields.get(19)?.parse().ok()?,
    })
}

#[cfg(target_os = "linux")]
fn tracked_descendants(root: u32) -> Vec<ProcessSnapshot> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let all: Vec<_> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().to_string_lossy().parse::<u32>().ok())
        .filter_map(process_snapshot)
        .collect();
    let mut parents = std::collections::HashSet::from([root]);
    let mut found = Vec::new();
    loop {
        let mut changed = false;
        for process in &all {
            if parents.contains(&process.parent) && parents.insert(process.pid) {
                found.push(*process);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    found
}

#[cfg(target_os = "linux")]
fn surviving_descendants(tracked: &[ProcessSnapshot]) -> Vec<u32> {
    let mut survivors: Vec<_> = tracked
        .iter()
        .filter_map(|old| {
            let now = process_snapshot(old.pid)?;
            (now.start == old.start && now.state != 'Z' && now.state != 'X').then_some(now.pid)
        })
        .collect();
    survivors.sort_unstable();
    survivors
}

// The root PID identifies the original Unix process group. This check can
// report members of that group, but cannot find children which detached and
// were reparented before cancellation.
#[cfg(target_os = "linux")]
fn remaining_processes(group: u32) -> String {
    let entries = match std::fs::read_dir("/proc") {
        Ok(entries) => entries,
        Err(error) => return format!("unable to inspect process group {group}: {error}"),
    };
    let mut members = Vec::new();
    let mut inaccessible = false;
    for entry in entries {
        let Ok(entry) = entry else {
            inaccessible = true;
            continue;
        };
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let stat = match std::fs::read_to_string(entry.path().join("stat")) {
            Ok(stat) => stat,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                inaccessible = true;
                continue;
            }
        };
        // comm may contain spaces or parentheses: split only after its last ')'.
        let Some((_, fields)) = stat.rsplit_once(')') else {
            inaccessible = true;
            continue;
        };
        let mut fields = fields.split_whitespace();
        let (Some(state), Some(_parent), Some(pgrp)) =
            (fields.next(), fields.next(), fields.next())
        else {
            inaccessible = true;
            continue;
        };
        if pgrp.parse::<u32>().ok() == Some(group) && state != "Z" && state != "X" {
            members.push(pid);
        }
    }
    members.sort_unstable();
    if !members.is_empty() {
        format!("WARNING: process group {group} still has running PIDs {members:?}")
    } else if inaccessible {
        format!("unable to fully inspect process group {group}; some process information was inaccessible")
    } else {
        format!("no running members observed in process group {group}")
    }
}

#[cfg(not(target_os = "linux"))]
fn remaining_processes(pid: u32) -> String {
    format!("background task status could not be independently verified (root PID {pid})")
}

#[cfg(unix)]
struct ProcessGroupGuard(Option<u32>);
#[cfg(unix)]
impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
    }
}

async fn wait_cancel(cancel: &mut tokio::sync::watch::Receiver<bool>) {
    loop {
        if *cancel.borrow_and_update() {
            return;
        }
        if cancel.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

#[cfg(unix)]
pub(crate) async fn terminate_process_tree(pid: u32) -> Result<()> {
    let result = unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
    if result == 0 {
        Ok(())
    } else {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(())
        } else {
            Err(error.into())
        }
    }
}

#[cfg(windows)]
pub(crate) async fn terminate_process_tree(pid: u32) -> Result<()> {
    let mut command = tokio::process::Command::new("taskkill.exe");
    command
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let status = tokio::time::timeout(Duration::from_secs(3), command.status())
        .await
        .context("taskkill timed out")?
        .context("could not run taskkill")?;
    if status.success() {
        Ok(())
    } else {
        bail!("taskkill failed: {status}")
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) async fn terminate_process_tree(_: u32) -> Result<()> {
    bail!("process-tree cleanup unsupported on this platform")
}

// Drain both pipes concurrently inside the cancellable child future. Keep the
// final result in stdout/stderr order, but show a bounded tail in arrival order.
async fn collect_output(
    mut child: tokio::process::Child,
    preview: Option<&domain::OutputHandler>,
) -> std::io::Result<std::process::Output> {
    use tokio::io::AsyncReadExt;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let drain = async {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let (mut a, mut b) = ([0u8; 4096], [0u8; 4096]);
        let (mut out_done, mut err_done) = (false, false);
        let mut tail = Vec::new();
        let mut dirty = false;
        let mut tick = tokio::time::interval(Duration::from_millis(80));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        while !out_done || !err_done {
            let (dest, chunk) = tokio::select! {
                read=stdout.read(&mut a), if !out_done=>{
                    let n=read?;
                    if n==0{out_done=true;continue}
                    (&mut out,&a[..n])
                }
                read=stderr.read(&mut b), if !err_done=>{
                    let n=read?;
                    if n==0{err_done=true;continue}
                    (&mut err,&b[..n])
                }
                _=tick.tick(),if dirty=>{
                    if let Some(send)=preview{send(String::from_utf8_lossy(&tail).into_owned());}
                    dirty=false;
                    continue
                }
            };
            let keep = chunk.len().min(1_048_577usize.saturating_sub(dest.len()));
            dest.extend_from_slice(&chunk[..keep]);
            if preview.is_some() {
                tail.extend_from_slice(chunk);
                if tail.len() > 8192 {
                    tail.drain(..tail.len() - 8192);
                }
                dirty = true;
            }
        }
        Ok::<_, std::io::Error>((out, err))
    };
    let (status, (stdout, stderr)) = tokio::try_join!(child.wait(), drain)?;
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

fn format_output(output: std::process::Output) -> String {
    let mut text = format!(
        "exit code: {}\n{}{}",
        output
            .status
            .code()
            .map_or_else(|| "terminated".into(), |n| n.to_string()),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if text.len() > 1_048_576 {
        let mut end = 1_048_576;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("\n[output truncated at 1 MiB]");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[tokio::test]
    async fn output_beyond_model_limit_is_available_to_interface() {
        let dir = std::env::temp_dir().join(format!("aster-long-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let access = FileAccess::new(&dir, &[], &[]).unwrap();
        let (_, mut cancel) = tokio::sync::watch::channel(false);
        let result = execute_with_timeout(
            &access,
            &dir,
            "bash",
            &json!({"command":"head -c 120000 /dev/zero | tr '\\000' x; printf DONE"}),
            &mut cancel,
            Duration::from_secs(5),
            None,
        )
        .await
        .unwrap();
        assert!(result.len() > 120000 && result.ends_with("DONE"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn previews_both_pipes_before_command_can_finish() {
        let dir = std::env::temp_dir().join(format!("aster-live-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let access = FileAccess::new(&dir, &[], &[]).unwrap();
        let ready = dir.join("previewed");
        let preview: domain::OutputHandler = std::sync::Arc::new(move |text| {
            if text.contains("stdout-ready") && text.contains("stderr-ready") {
                std::fs::write(&ready, "ok").unwrap();
            }
        });
        let (_tx, mut cancel) = tokio::sync::watch::channel(false);
        let args = json!({"command":"echo stdout-ready; echo stderr-ready >&2; while [ ! -f previewed ]; do sleep 0.02; done; echo done"});
        let result = execute_with_timeout(
            &access,
            &dir,
            "bash",
            &args,
            &mut cancel,
            Duration::from_secs(4),
            Some(&preview),
        )
        .await
        .unwrap();
        assert_eq!(result, "exit code: 0\nstdout-ready\ndone\nstderr-ready\n");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    async fn stopped_command(timeout: Duration, cancel_after_start: bool) {
        let dir = std::env::temp_dir().join(format!("aster-process-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let access = FileAccess::new(&dir, &[], &[]).unwrap();
        let (sender, mut cancel) = tokio::sync::watch::channel(false);
        // Both child and grandchild remain in the shell's process group.
        let args = json!({"command": "( (sleep 2; echo survived > survived) & echo ready > ready; wait ) & wait"});
        let (result, ()) = tokio::join!(
            execute_with_timeout(&access, &dir, "bash", &args, &mut cancel, timeout, None),
            async {
                if cancel_after_start {
                    tokio::time::timeout(Duration::from_secs(5), async {
                        while !dir.join("ready").exists() {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                    })
                    .await
                    .unwrap();
                    sender.send(true).unwrap();
                }
            }
        );
        let message = format!("{:#}", result.unwrap_err());
        assert!(
            message.contains(if cancel_after_start {
                "interrupted"
            } else {
                "timed out"
            }),
            "{message}"
        );
        assert!(message.contains("root PID"), "{message}");
        assert!(message.contains("cannot be verified"), "{message}");
        tokio::time::sleep(Duration::from_millis(2200)).await;
        assert!(!dir.join("survived").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_stops_nested_processes() {
        stopped_command(Duration::from_secs(5), true).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_stops_nested_processes() {
        stopped_command(Duration::from_millis(200), false).await;
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn detached_descendant_is_reported_with_pid() {
        let dir = std::env::temp_dir().join(format!("aster-detached-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let access = FileAccess::new(&dir, &[], &[]).unwrap();
        let args = json!({"command": "setsid sh -c 'sleep 3' </dev/null >/dev/null 2>&1 & echo $! > ready; wait"});
        let (sender, mut cancel) = tokio::sync::watch::channel(false);
        let (result, ()) = tokio::join!(
            execute_with_timeout(
                &access,
                &dir,
                "bash",
                &args,
                &mut cancel,
                Duration::from_secs(10),
                None
            ),
            async {
                tokio::time::timeout(Duration::from_secs(5), async {
                    while !dir.join("ready").exists() {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .unwrap();
                sender.send(true).unwrap();
            }
        );
        let pid: u32 = std::fs::read_to_string(dir.join("ready"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let message = format!("{:#}", result.unwrap_err());
        // Always clean up the deliberately detached process even if an assertion fails.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
            libc::kill(pid as i32, libc::SIGKILL);
        }
        assert!(
            message.contains("tracked descendant PIDs still running"),
            "{message}"
        );
        assert!(message.contains(&pid.to_string()), "{message}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn already_cancelled_tool_does_not_modify_files() {
        let dir =
            std::env::temp_dir().join(format!("aster-cancelled-write-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let access = FileAccess::new(&dir, &[], &[]).unwrap();
        let (_sender, mut cancel) = tokio::sync::watch::channel(true);
        let result = execute_cancellable(
            &access,
            &dir,
            "write",
            &json!({"path": "file", "content": "text"}),
            &mut cancel,
            None,
        )
        .await;
        assert!(result.unwrap_err().to_string().contains("not executed"));
        assert!(!dir.join("file").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn default_shell_runs_locally_with_user_permissions() {
        let base = std::env::temp_dir().join(format!("aster-local-shell-{}", uuid::Uuid::new_v4()));
        let work = base.join("work");
        let outside = base.join("outside");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let access = FileAccess::new(&work, &[], &[]).unwrap();
        assert!(access.write(&work, "../outside/result", "no").is_err());
        #[cfg(windows)]
        let command = "Set-Content -NoNewline -Path ../outside/result -Value ok";
        #[cfg(not(windows))]
        let command = "printf ok > ../outside/result";
        let output = execute_with_access(&access, &work, "bash", &json!({"command": command}))
            .await
            .unwrap();
        assert!(output.starts_with("exit code: 0"), "{output}");
        assert_eq!(
            std::fs::read_to_string(outside.join("result")).unwrap(),
            "ok"
        );
        std::fs::remove_dir_all(base).unwrap();
    }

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
