use super::*;
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use std::io::{Read, Write};

#[derive(Debug, Clone)]
pub enum TaskColor {
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}
#[derive(Debug, Clone)]
pub struct TaskCell {
    pub row: u16,
    pub col: u16,
    pub text: String,
    pub fg: TaskColor,
    pub bg: TaskColor,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
}
#[derive(Debug, Clone)]
pub struct TaskScreen {
    pub cells: Vec<TaskCell>,
    pub text: String,
    pub cursor_row: u16,
    pub cursor_col: u16,
    pub status: String,
    pub hide_cursor: bool,
    pub application_cursor: bool,
    pub bracketed_paste: bool,
}

impl Tasks {
    pub fn start_tty(&mut self, cwd: &Path, command: &str, timeout: u64) -> Result<String> {
        tokio::runtime::Handle::try_current().context("启动终端任务需要异步运行时")?;
        if self.entries.len() >= 32 {
            self.entries
                .retain(|_, e| e.state.lock().unwrap().status.is_none());
        }
        if self.entries.len() >= 32 {
            bail!("任务数量达到上限")
        }
        if command.is_empty() || command.len() > 16384 {
            bail!("无效命令")
        }
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .context("无法创建虚拟终端")?;
        let mut reader = pair.master.try_clone_reader()?;
        let mut writer = pair.master.take_writer()?;
        #[cfg(windows)]
        let mut cmd = {
            let mut c = CommandBuilder::new("powershell.exe");
            c.args(["-NoProfile", "-Command", command]);
            c
        };
        #[cfg(not(windows))]
        let mut cmd = {
            let mut c = CommandBuilder::new("sh");
            c.args(["-c", command]);
            c
        };
        cmd.cwd(cwd);
        cmd.env("TERM", "xterm-256color");
        let mut child = pair.slave.spawn_command(cmd).context("启动终端任务失败")?;
        let pid = match child.process_id() {
            Some(pid) => pid,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                bail!("终端任务没有进程 ID")
            }
        };
        drop(pair.slave);
        let master = Arc::new(Mutex::new(pair.master));
        let state = Arc::new(Mutex::new(State {
            terminal: Some(vt100::Parser::new(24, 80, 1000)),
            ..Default::default()
        }));
        let read_state = state.clone();
        std::thread::spawn(move || {
            let mut data = [0u8; 4096];
            while let Ok(n) = reader.read(&mut data) {
                if n == 0 {
                    break;
                }
                let mut state = read_state.lock().unwrap();
                if let Some(term) = &mut state.terminal {
                    term.process(&data[..n]);
                }
                state.output.extend_from_slice(&data[..n]);
                if state.output.len() > 131072 {
                    let over = state.output.len() - 131072;
                    state.output.drain(..over);
                    state.truncated = true;
                }
            }
        });
        let (input, mut rx) = mpsc::channel(32);
        std::thread::spawn(move || {
            while let Some(msg) = rx.blocking_recv() {
                match msg {
                    Input::Data(data) => {
                        if writer.write_all(data.as_bytes()).is_err() {
                            break;
                        }
                    }
                    Input::Close => {
                        let _ = writer.write_all(b"\x04");
                        break;
                    }
                }
            }
        });
        let (cancel, stop) = oneshot::channel();
        let (finished, wait) = oneshot::channel();
        std::thread::spawn(move || {
            let _ = finished.send(child.wait());
        });
        let finish = state.clone();
        tokio::spawn(async move {
            let mut wait = wait;
            let limit = tokio::time::sleep(Duration::from_secs(timeout));
            tokio::pin!(limit);
            let status = tokio::select! {
                result=&mut wait=>format!("已退出: {}",match result{Ok(Ok(status))=>status.to_string(),Ok(Err(error))=>error.to_string(),Err(_)=>"无法确认退出".into()}),
                _=stop=>{let cleanup=crate::tools::terminate_process_tree(pid).await;let exited=tokio::time::timeout(Duration::from_secs(3),&mut wait).await;format!("已请求终止，清理: {}，等待: {:?}",cleanup.map_or_else(|e|e.to_string(),|_|"完成".into()),exited)},
                _=&mut limit=>{let cleanup=crate::tools::terminate_process_tree(pid).await;let exited=tokio::time::timeout(Duration::from_secs(3),&mut wait).await;format!("超时，清理: {}，等待: {:?}",cleanup.map_or_else(|e|e.to_string(),|_|"完成".into()),exited)}
            };
            finish.lock().unwrap().status = Some(status);
        });
        self.next += 1;
        let id = self.next;
        self.entries.insert(
            id,
            Entry {
                pid,
                command: command.into(),
                state,
                input,
                cancel: Some(cancel),
                master: Some(master),
            },
        );
        Ok(format!("终端任务 {id} 已启动，PID {pid}。使用 /tasks attach {id} 交互。脱离进程树的子进程可能无法管理。"))
    }

    pub fn screen(&self, id: u64, rows: u16, cols: u16) -> Result<TaskScreen> {
        let e = self.entries.get(&id).context("任务不存在")?;
        let master = e.master.as_ref().context("该任务没有虚拟终端")?;
        let rows = rows.clamp(2, 100);
        let cols = cols.clamp(2, 200);
        let guard = master.lock().unwrap();
        let mut state = e.state.lock().unwrap();
        let running = state.status.is_none();
        let size = if running {
            Some(guard.get_size()?)
        } else {
            None
        };
        let terminal = state.terminal.as_mut().context("终端状态不可用")?;
        if size.is_some_and(|size| size.rows != rows || size.cols != cols) {
            guard.resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })?;
            terminal.set_size(rows, cols);
        }
        let (cursor_row, cursor_col) = terminal.screen().cursor_position();
        let hide_cursor = terminal.screen().hide_cursor();
        let application_cursor = terminal.screen().application_cursor();
        let bracketed_paste = terminal.screen().bracketed_paste();
        let screen = terminal.screen();
        let (screen_rows, screen_cols) = screen.size();
        let mut cells = Vec::new();
        for row in 0..screen_rows.min(rows) {
            for col in 0..screen_cols.min(cols) {
                let Some(c) = screen.cell(row, col) else {
                    continue;
                };
                if c.is_wide_continuation() {
                    continue;
                }
                let contents = c.contents();
                if contents.is_empty() && c.bgcolor() == vt100::Color::Default && !c.inverse() {
                    continue;
                }
                cells.push(TaskCell {
                    row,
                    col,
                    text: if contents.is_empty() {
                        " ".into()
                    } else {
                        contents
                    },
                    fg: color(c.fgcolor()),
                    bg: color(c.bgcolor()),
                    bold: c.bold(),
                    italic: c.italic(),
                    underline: c.underline(),
                    inverse: c.inverse(),
                });
            }
        }
        Ok(TaskScreen {
            cells,
            text: terminal.screen().contents(),
            cursor_row,
            cursor_col,
            hide_cursor,
            application_cursor,
            bracketed_paste,
            status: state.status.clone().unwrap_or_else(|| "运行中".into()),
        })
    }
}

fn color(value: vt100::Color) -> TaskColor {
    match value {
        vt100::Color::Default => TaskColor::Default,
        vt100::Color::Idx(n) => TaskColor::Indexed(n),
        vt100::Color::Rgb(r, g, b) => TaskColor::Rgb(r, g, b),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[tokio::test]
    async fn virtual_terminal_supports_input_resize_and_cleanup() -> Result<()> {
        let mut tasks = Tasks::default();
        tasks.start_tty(Path::new("."),"printf '\\033[2J\\033[HREADY'; read value; printf '\\033[2J\\033[HVALUE:%s' \"$value\"; sleep 60",60)?;
        for _ in 0..100 {
            if tasks.screen(1, 20, 60)?.text.contains("READY") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(tasks.screen(1, 20, 60)?.text.contains("READY"));
        tasks.input(1, Some("hello\n")).await?;
        for _ in 0..100 {
            if tasks.screen(1, 20, 60)?.text.contains("VALUE:hello") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(tasks.screen(1, 20, 60)?.text.contains("VALUE:hello"));
        let report = tasks.shutdown().await;
        assert!(!report.contains("退出未确认"), "{report}");
        assert_eq!(tasks.list(), "暂无任务");
        Ok(())
    }
}
