use anyhow::{bail, Context, Result};
use std::{
    io::Write,
    process::{Command, Stdio},
};

pub fn copy(text: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    let candidates: &[(&str, &[&str])] = &[("pbcopy", &[])];
    #[cfg(windows)]
    let candidates: &[(&str,&[&str])] = &[("powershell.exe",&["-NoProfile","-NonInteractive","-Command","[Console]::InputEncoding=[System.Text.Encoding]::UTF8; Set-Clipboard -Value ([Console]::In.ReadToEnd())"])];
    #[cfg(not(any(windows, target_os = "macos")))]
    let candidates: &[(&str, &[&str])] = &[
        ("wl-copy", &[]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
    ];
    for (exe, args) in candidates {
        if let Ok(mut child) = Command::new(exe)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            let result = child
                .stdin
                .take()
                .context("clipboard stdin")?
                .write_all(text.as_bytes());
            let status = child.wait();
            if result.is_ok() && status.is_ok_and(|s| s.success()) {
                return Ok(());
            }
        }
    }
    bail!("无法访问系统剪贴板。可使用终端自带的文本选择和复制功能。")
}
