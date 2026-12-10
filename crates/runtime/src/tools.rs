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
                .kill_on_drop(true);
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
