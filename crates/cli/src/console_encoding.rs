//! Windows console code pages are shared with the parent shell. Only change
//! them for an interactive session, and restore them even if setup fails.
use windows_sys::Win32::System::Console::{
    GetConsoleCP, GetConsoleOutputCP, SetConsoleCP, SetConsoleOutputCP,
};

const UTF8: u32 = 65001;

pub struct ConsoleEncoding {
    input: Option<u32>,
    output: Option<u32>,
}

impl ConsoleEncoding {
    pub fn msys_gbk(&self) -> bool {
        self.output == Some(936)
            && std::env::var_os(crate::git_bash::ACTIVE).is_none()
            && (std::env::var_os("MSYSTEM").is_some()
                || std::env::var("TERM_PROGRAM")
                    .is_ok_and(|name| name.eq_ignore_ascii_case("mintty")))
            && std::env::var_os("WT_SESSION").is_none()
    }

    pub fn utf8() -> Self {
        Self {
            input: switch(GetConsoleCP, SetConsoleCP),
            output: switch(GetConsoleOutputCP, SetConsoleOutputCP),
        }
    }
}

type Get = unsafe extern "system" fn() -> u32;
type Set = unsafe extern "system" fn(u32) -> i32;

fn switch(get: Get, set: Set) -> Option<u32> {
    // SAFETY: These Win32 functions take no pointers. A zero code page
    // means there is no console available (e.g. a pipe-backed MSYS pty).
    unsafe {
        let old = get();
        (old != 0 && old != UTF8 && set(UTF8) != 0).then_some(old)
    }
}

impl Drop for ConsoleEncoding {
    fn drop(&mut self) {
        // SAFETY: Restore only successfully changed pages, and leave any
        // subsequent change made by another console client untouched.
        unsafe {
            if let Some(old) = self.output {
                if GetConsoleOutputCP() == UTF8 {
                    SetConsoleOutputCP(old);
                }
            }
            if let Some(old) = self.input {
                if GetConsoleCP() == UTF8 {
                    SetConsoleCP(old);
                }
            }
        }
    }
}
