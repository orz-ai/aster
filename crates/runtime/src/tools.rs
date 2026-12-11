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

pub async fn execute(cwd: &Path, name: &str, args: &Value) -> Result<String> {
    let access = FileAccess::new(cwd, &[], &[])?;
    execute_with_access(&access, cwd, name, args, ShellSandbox::Off).await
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
        "edit" => access.check(cwd, string(args, "path")?, true, true),
        _ => Ok(()),
    }
}

/// Optional OS isolation for shell commands. The network namespace blocks IP networking;
/// explicitly mounted Unix sockets can still provide access to host services.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShellSandbox {
    #[default]
    Off,
    Restricted {
        network: bool,
    },
}

#[cfg(target_os = "linux")]
fn sandbox_command(
    access: &FileAccess,
    cwd: &Path,
    command: &str,
    network: bool,
) -> Result<tokio::process::Command> {
    use std::os::unix::fs::MetadataExt;
    let binary = Path::new("/usr/bin/bwrap");
    let metadata = std::fs::metadata(binary)
        .context("restricted mode requires /usr/bin/bwrap (bubblewrap)")?;
    if metadata.uid() != 0 || metadata.mode() & 0o022 != 0 || !metadata.is_file() {
        bail!("bubblewrap must be a root-owned executable that is not group/world writable");
    }
    let cwd = std::fs::canonicalize(cwd).context("cannot resolve sandbox working directory")?;
    let roots = access.sandbox_roots();
    if !roots.iter().any(|(root, _)| cwd.starts_with(root)) {
        bail!("sandbox working directory is outside the configured directory roots");
    }
    let mut c = tokio::process::Command::new(binary);
    c.args([
        "--die-with-parent",
        "--new-session",
        "--unshare-user",
        "--unshare-pid",
        "--unshare-ipc",
        "--unshare-uts",
    ]);
    if !network {
        c.arg("--unshare-net");
    }
    // A minimal runtime, rather than mounting the host's home, /run, or /etc.
    for path in ["/usr", "/bin", "/sbin", "/lib", "/lib64"] {
        if Path::new(path).exists() {
            c.args(["--ro-bind", path, path]);
        }
    }
    c.args(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"]);
    if network {
        for path in [
            "/etc/resolv.conf",
            "/etc/hosts",
            "/etc/nsswitch.conf",
            "/etc/ssl",
        ] {
            if Path::new(path).exists() {
                c.args(["--ro-bind", path, path]);
            }
        }
    }
    for (root, write) in roots {
        // Avoid replacing the runtime, pseudo-filesystems or the entire sandbox root.
        if [
            "/usr", "/bin", "/sbin", "/lib", "/lib64", "/proc", "/dev", "/etc",
        ]
        .iter()
        .any(|p| root == Path::new(p) || root.starts_with(p) || Path::new(p).starts_with(&root))
            || root == Path::new("/")
        {
            bail!(
                "sandbox root conflicts with a system directory: {}",
                root.display()
            );
        }
        if std::fs::canonicalize(&root).ok().as_ref() != Some(&root) {
            bail!(
                "sandbox root changed since configuration: {}",
                root.display()
            );
        }
        c.arg(if write { "--bind" } else { "--ro-bind" })
            .arg(&root)
            .arg(&root);
    }
    c.args([
        "--clearenv",
        "--setenv",
        "PATH",
        "/usr/local/bin:/usr/bin:/bin",
        "--setenv",
        "HOME",
        "/tmp",
        "--setenv",
        "TMPDIR",
        "/tmp",
        "--chdir",
    ])
    .arg(cwd)
    .args(["--", "/bin/sh", "-c", command]);
    Ok(c)
}

pub(crate) async fn execute_with_access(
    access: &FileAccess,
    cwd: &Path,
    name: &str,
    args: &Value,
    sandbox: ShellSandbox,
) -> Result<String> {
    let (_sender, mut cancel) = tokio::sync::watch::channel(false);
    execute_cancellable(access, cwd, name, args, sandbox, &mut cancel).await
}

pub(crate) async fn execute_cancellable(
    access: &FileAccess,
    cwd: &Path,
    name: &str,
    args: &Value,
    sandbox: ShellSandbox,
    cancel: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<String> {
    execute_with_timeout(
        access,
        cwd,
        name,
        args,
        sandbox,
        cancel,
        Duration::from_secs(120),
    )
    .await
}

async fn execute_with_timeout(
    access: &FileAccess,
    cwd: &Path,
    name: &str,
    args: &Value,
    sandbox: ShellSandbox,
    cancel: &mut tokio::sync::watch::Receiver<bool>,
    timeout_duration: Duration,
) -> Result<String> {
    if *cancel.borrow() {
        bail!("Tool was not executed because the response was stopped.");
    }
    match name {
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
            let mut process = match sandbox {
                ShellSandbox::Off => {
                    #[cfg(windows)]
                    let mut c = {
                        let mut c = tokio::process::Command::new("powershell.exe");
                        c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
                        c
                    };
                    #[cfg(not(windows))]
                    let mut c = {
                        let mut c = tokio::process::Command::new("sh");
                        c.args(["-c", command]);
                        c
                    };
                    c.current_dir(cwd);
                    c
                }
                ShellSandbox::Restricted { network } => {
                    #[cfg(target_os = "linux")]
                    {
                        sandbox_command(access, cwd, command, network)?
                    }
                    #[cfg(not(target_os = "linux"))]
                    {
                        let _ = network;
                        bail!("restricted shell sandbox is only supported on Linux");
                    }
                }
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
            let output = child.wait_with_output();
            tokio::pin!(output);
            let timeout = tokio::time::sleep(timeout_duration);
            tokio::pin!(timeout);
            let stopped = tokio::select! {
                biased;
                result = &mut output => {
                    #[cfg(unix)] { guard.0 = None; }
                    let output = result?; return Ok(format_output(output));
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
            let mut verification = remaining_processes(pid);
            #[cfg(target_os = "linux")]
            {
                let survivors = surviving_descendants(&descendants);
                if !survivors.is_empty() {
                    verification.push_str(&format!(
                        "; WARNING: tracked descendant PIDs still running: {survivors:?}"
                    ));
                }
            }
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
async fn terminate_process_tree(pid: u32) -> Result<()> {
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
async fn terminate_process_tree(pid: u32) -> Result<()> {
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
async fn terminate_process_tree(_: u32) -> Result<()> {
    bail!("process-tree cleanup unsupported on this platform")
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
    if text.len() > 100_000 {
        let mut end = 100_000;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("\n[output truncated]");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    #[tokio::test]
    #[ignore = "requires bubblewrap and permission to create Linux namespaces"]
    async fn restricted_shell_enforces_filesystem_and_network() {
        let base = std::env::current_dir()
            .unwrap()
            .join(format!("aster-sandbox-test-{}", uuid::Uuid::new_v4()));
        let work = base.join("work");
        let outside = base.join("outside");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret"), "secret").unwrap();
        let access = FileAccess::new(&work, &[], &[]).unwrap();
        let script = format!("echo ok > result; test ! -e '{}/secret'; test ! -w /usr; python3 -c 'import socket; s=socket.socket(); s.settimeout(1); assert s.connect_ex((\"1.1.1.1\",80)) != 0'", outside.display());
        let result = execute_with_access(
            &access,
            &work,
            "bash",
            &json!({"command":script}),
            ShellSandbox::Restricted { network: false },
        )
        .await
        .unwrap();
        assert!(result.starts_with("exit code: 0"), "{result}");
        assert_eq!(
            std::fs::read_to_string(work.join("result")).unwrap(),
            "ok\n"
        );
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let connect = format!(
            "python3 -c 'import socket; socket.create_connection((\"127.0.0.1\",{port}),1)' "
        );
        let blocked = execute_with_access(
            &access,
            &work,
            "bash",
            &json!({"command":connect}),
            ShellSandbox::Restricted { network: false },
        )
        .await
        .unwrap();
        assert!(!blocked.starts_with("exit code: 0"), "{blocked}");
        let allowed = execute_with_access(
            &access,
            &work,
            "bash",
            &json!({"command":connect}),
            ShellSandbox::Restricted { network: true },
        )
        .await
        .unwrap();
        assert!(allowed.starts_with("exit code: 0"), "{allowed}");
        std::fs::remove_dir_all(base).unwrap();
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
            execute_with_timeout(
                &access,
                &dir,
                "bash",
                &args,
                ShellSandbox::Off,
                &mut cancel,
                timeout
            ),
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
                ShellSandbox::Off,
                &mut cancel,
                Duration::from_secs(10)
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
            ShellSandbox::Off,
            &mut cancel,
        )
        .await;
        assert!(result.unwrap_err().to_string().contains("not executed"));
        assert!(!dir.join("file").exists());
        std::fs::remove_dir_all(dir).unwrap();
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
