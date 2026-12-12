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
pub fn bridge_if_needed(cli: &Cli) -> std::io::Result<()> {
    use std::{
        env,
        io::{self, IsTerminal},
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
    let status = process::Command::new(bin.join("winpty.exe"))
        .arg("--")
        .arg(env::current_exe()?)
        .args(env::args_os().skip(1))
        .env(ACTIVE, "1")
        .status()?;
    process::exit(status.code().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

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
