//! Git Bash may expose MSYS pipes to native programs instead of a console.
//! Let Git's own winpty handle Unicode and terminal events in that case.
use crate::Cli;

#[cfg(windows)]
pub const ACTIVE: &str = "ASTER_WINPTY_ACTIVE";

fn needs_bridge(cli: &Cli, program: Option<&str>, msystem: bool, native_console: bool) -> bool {
    !native_console
        && cli.command.is_none()
        && !cli.print
        && cli.mode != "json"
        && program.map_or(msystem, |name| name.eq_ignore_ascii_case("mintty"))
}

#[cfg(windows)]
fn is_gbk_locale(value: &str) -> bool {
    let value = value.to_ascii_lowercase();
    value.contains("gbk") || value.contains("936")
}

#[cfg(windows)]
fn gbk_mintty() -> bool {
    use std::env;
    let gbk = ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .any(|key| env::var(key).is_ok_and(|value| is_gbk_locale(&value)));
    gbk && env::var("TERM_PROGRAM").is_ok_and(|name| name.eq_ignore_ascii_case("mintty"))
}

#[cfg(windows)]
pub fn bridge_if_needed(cli: &Cli) -> std::io::Result<()> {
    use std::{
        env,
        io::{self, IsTerminal, Write},
        os::windows::io::AsRawHandle,
        process,
    };
    use windows_sys::Win32::System::Console::GetConsoleMode;

    let stdout = io::stdout();
    if env::var_os(ACTIVE).is_some()
        || env::var_os("WT_SESSION").is_some()
        || !io::stdin().is_terminal()
        || !stdout.is_terminal()
    {
        return Ok(());
    }
    let mut mode = 0;
    // SAFETY: stdout owns the live handle and mode is writable for the call.
    let native = unsafe { GetConsoleMode(stdout.as_raw_handle(), &mut mode) != 0 };
    if !needs_bridge(
        cli,
        env::var("TERM_PROGRAM").ok().as_deref(),
        env::var_os("MSYSTEM").is_some(),
        native,
    ) {
        return Ok(());
    }

    // Do not use Windows' implicit current-directory executable lookup.
    let path = env::var_os("PATH").unwrap_or_default();
    let Some(bin) = env::split_paths(&path).find(|dir| {
        dir.is_absolute()
            && dir.join("msys-2.0.dll").is_file()
            && dir.join("winpty.exe").is_file()
            && dir.join("winpty-agent.exe").is_file()
    }) else {
        return Ok(());
    };
    let exe = env::current_exe()?;
    let mut command = process::Command::new(bin.join("winpty.exe"));
    command
        .arg("--")
        .arg(exe)
        .args(env::args_os().skip(1))
        .env(ACTIVE, "1");
    // The hidden console consumes the UI's own escape sequences, so select
    // UTF-8 for winpty's UTF-8 output from here. Mintty saves its charset on
    // entering the alternate screen and restores it on leaving.
    let wrap = gbk_mintty();
    let mut out = io::stdout();
    if wrap {
        out.write_all(b"\x1b[?1049h\x1b%G")?;
        out.flush()?;
    }
    let status = command.status();
    if wrap {
        let _ = out.write_all(b"\x1b[?1049l");
        let _ = out.flush();
    }
    process::exit(status?.code().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[cfg(windows)]
    #[test]
    fn detects_gbk_locale_names() {
        assert!(is_gbk_locale("zh_CN.GBK"));
        assert!(is_gbk_locale("zh_CN.936"));
        assert!(!is_gbk_locale("zh_CN.UTF-8"));
        assert!(!is_gbk_locale(""));
    }

    #[test]
    fn bridges_interactive_mintty_pipes_only() {
        let cli = Cli::parse_from(["aster"]);
        assert!(needs_bridge(&cli, Some("mintty"), true, false));
        assert!(needs_bridge(&cli, None, true, false));
        assert!(!needs_bridge(&cli, None, false, false));
        assert!(!needs_bridge(&cli, Some("mintty"), true, true));
        assert!(!needs_bridge(&cli, Some("vscode"), true, false));
        for args in [
            &["--print", "hello"][..],
            &["--mode", "json"],
            &["ask", "hello"],
            &["run"],
        ] {
            let cli = Cli::parse_from(["aster"].into_iter().chain(args.iter().copied()));
            assert!(!needs_bridge(&cli, Some("mintty"), true, false));
        }
    }
}
