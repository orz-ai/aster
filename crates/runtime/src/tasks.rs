mod pty;
use anyhow::{bail, Context, Result};
pub use pty::{TaskCell, TaskColor, TaskScreen};
use std::{
    collections::BTreeMap,
    path::Path,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{mpsc, oneshot},
};

#[derive(Default)]
pub struct Tasks {
    entries: BTreeMap<u64, Entry>,
    next: u64,
}
struct Entry {
    pid: u32,
    command: String,
    state: Arc<Mutex<State>>,
    input: mpsc::Sender<Input>,
    cancel: Option<oneshot::Sender<()>>,
    master: Option<Arc<Mutex<Box<dyn portable_pty::MasterPty + Send>>>>,
}
#[derive(Default)]
struct State {
    output: Vec<u8>,
    status: Option<String>,
    truncated: bool,
    terminal: Option<vt100::Parser>,
}
enum Input {
    Data(String),
    Close,
}
impl Tasks {
    pub fn start(&mut self, cwd: &Path, command: &str, timeout: u64) -> Result<String> {
        tokio::runtime::Handle::try_current().context("启动任务需要异步运行时")?;
        if self.entries.len() >= 32 {
            self.entries
                .retain(|_, e| e.state.lock().unwrap().status.is_none());
        }
        if self.entries.len() >= 32 {
            bail!("任务数量达到上限，请清理已完成任务或结束会话")
        }
        if command.is_empty() || command.len() > 16384 {
            bail!("无效命令")
        }
        #[cfg(windows)]
        let mut p = {
            let mut p = tokio::process::Command::new("powershell.exe");
            p.args(["-NoProfile", "-Command", command]);
            p
        };
        #[cfg(not(windows))]
        let mut p = {
            let mut p = tokio::process::Command::new("sh");
            p.args(["-c", command]);
            p
        };
        p.current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        p.process_group(0);
        let mut child = p.spawn().context("启动任务失败")?;
        let pid = child.id().context("无法获取进程 ID")?;
        let mut stdin = child.stdin.take().context("无法打开标准输入")?;
        let stdout = child.stdout.take().context("无法打开标准输出")?;
        let stderr = child.stderr.take().context("无法打开标准错误")?;
        let (tx, mut rx) = mpsc::channel(32);
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let state = Arc::new(Mutex::new(State::default()));
        drain(stdout, state.clone());
        drain(stderr, state.clone());
        tokio::spawn(async move {
            while let Some(input) = rx.recv().await {
                match input {
                    Input::Data(data) => {
                        if stdin.write_all(data.as_bytes()).await.is_err() {
                            break;
                        }
                    }
                    Input::Close => break,
                }
            }
        });
        let finish = state.clone();
        tokio::spawn(async move {
            let limit = tokio::time::sleep(Duration::from_secs(timeout));
            tokio::pin!(limit);
            let status = tokio::select! {r=child.wait()=>format!("已退出: {}",r.map_or_else(|e|e.to_string(),|s|s.to_string())),_=cancel_rx=>{
             let cleanup=crate::tools::terminate_process_tree(pid).await;let wait=tokio::time::timeout(Duration::from_secs(3),child.wait()).await;
             format!("已请求终止，清理: {}，等待: {:?}",cleanup.map_or_else(|e|e.to_string(),|_|"完成".into()),wait)
            },_=&mut limit=>{let cleanup=crate::tools::terminate_process_tree(pid).await;let wait=tokio::time::timeout(Duration::from_secs(3),child.wait()).await;format!("超时，清理: {}，等待: {:?}",cleanup.map_or_else(|e|e.to_string(),|_|"完成".into()),wait)}};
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
                input: tx,
                cancel: Some(cancel_tx),
                master: None,
            },
        );
        Ok(format!(
            "任务 {id} 已启动，PID {pid}。脱离进程组或进程树的子进程可能无法管理。"
        ))
    }
    pub fn list(&self) -> String {
        if self.entries.is_empty() {
            return "暂无任务".into();
        }
        self.entries
            .iter()
            .map(|(id, e)| {
                format!(
                    "{id} · PID {} · {} · {}",
                    e.pid,
                    e.state
                        .lock()
                        .unwrap()
                        .status
                        .as_deref()
                        .unwrap_or("运行中"),
                    e.command
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
    pub fn output(&self, id: u64) -> Result<String> {
        let e = self.entries.get(&id).context("任务不存在")?;
        let s = e.state.lock().unwrap();
        Ok(format!(
            "任务 {id} · {}\n{}{}",
            s.status.as_deref().unwrap_or("运行中"),
            if s.truncated {
                "[较早输出已截断]\n"
            } else {
                ""
            },
            String::from_utf8_lossy(&s.output)
        ))
    }
    pub async fn input(&self, id: u64, text: Option<&str>) -> Result<String> {
        let e = self.entries.get(&id).context("任务不存在")?;
        if text.is_some_and(|s| s.len() > 16384) {
            bail!("输入过长")
        };
        e.input
            .send(match text {
                Some(s) => Input::Data(s.into()),
                None => Input::Close,
            })
            .await
            .context("任务已关闭输入")?;
        Ok("输入已发送".into())
    }
    pub fn stop(&mut self, id: u64) -> Result<String> {
        let e = self.entries.get_mut(&id).context("任务不存在")?;
        e.cancel
            .take()
            .context("任务已结束或已请求停止")?
            .send(())
            .map_err(|_| anyhow::anyhow!("任务已结束"))?;
        Ok(format!(
            "任务 {id} 已请求停止，请检查状态。脱离进程树的子进程可能仍在运行。"
        ))
    }
    pub async fn shutdown(&mut self) -> String {
        self.stop_all();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while self
            .entries
            .values()
            .any(|e| e.state.lock().unwrap().status.is_none())
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let mut result = self.list();
        if self
            .entries
            .values()
            .any(|e| e.state.lock().unwrap().status.is_none())
        {
            result.push_str("\n警告：部分任务退出未确认");
        }
        if !self.entries.is_empty() {
            result.push_str("\n警告：脱离进程组或进程树的子进程可能仍在运行。");
        }
        self.entries.clear();
        result
    }
    pub fn stop_all(&mut self) {
        for e in self.entries.values_mut() {
            if let Some(tx) = e.cancel.take() {
                let _ = tx.send(());
            }
        }
    }
}
impl Drop for Tasks {
    fn drop(&mut self) {
        self.stop_all()
    }
}

fn drain<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
    mut stream: R,
    state: Arc<Mutex<State>>,
) {
    tokio::spawn(async move {
        let mut buf = [0; 4096];
        while let Ok(n) = stream.read(&mut buf).await {
            if n == 0 {
                break;
            }
            let mut s = state.lock().unwrap();
            s.output.extend_from_slice(&buf[..n]);
            if s.output.len() > 131072 {
                let excess = s.output.len() - 131072;
                s.output.drain(..excess);
                s.truncated = true;
            }
        }
    });
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[tokio::test]
    async fn interactive_input_exit_timeout_and_shutdown() {
        let mut t = Tasks::default();
        t.start(Path::new("."), "read value; printf 'got:%s' \"$value\"", 5)
            .unwrap();
        t.input(1, Some("hello\n")).await.unwrap();
        for _ in 0..100 {
            if t.output(1).unwrap().contains("got:hello") && t.list().contains("已退出") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(t.output(1).unwrap().contains("got:hello"));
        t.start(Path::new("."), "sleep 60", 1).unwrap();
        for _ in 0..100 {
            if t.output(2).unwrap().contains("超时") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert!(t.output(2).unwrap().contains("超时"));
        t.start(Path::new("."), "sleep 60 & wait", 60).unwrap();
        t.stop(3).unwrap();
        for _ in 0..100 {
            if t.output(3).unwrap().contains("已请求终止") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(t.output(3).unwrap().contains("已请求终止"));
        t.start(Path::new("."), "sleep 60", 60).unwrap();
        let result = t.shutdown().await;
        assert!(result.contains("终止"));
        assert!(!result.contains("退出未确认"));
        assert_eq!(t.list(), "暂无任务");
    }
}
