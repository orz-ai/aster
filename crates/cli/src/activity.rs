//! Derive a read-only view from protocol messages. Never print raw tool payloads.
use domain::{ContentBlock, Message, ToolCall, ToolResult};
use std::fmt::Write;
use storage::session::{Session, StopKind};

fn source(call: &ToolCall) -> String {
    let args = serde_json::from_str::<serde_json::Value>(&call.arguments).unwrap_or_default();
    match call.name.as_str() {
        "apply_patch" => format!(
            "apply_patch · {} 个文件",
            args["files"].as_array().map_or(0, Vec::len)
        ),
        "glob" | "grep" => call.name.clone(),
        "bash" => {
            let mut words = args["command"]
                .as_str()
                .unwrap_or_default()
                .split_whitespace();
            let exe = words.next().unwrap_or_default();
            let known = [
                "git",
                "cargo",
                "npm",
                "pnpm",
                "yarn",
                "go",
                "rustc",
                "python",
                "python3",
                "node",
                "sh",
                "bash",
                "curl",
                "wget",
                "ls",
                "cat",
                "pwd",
                "echo",
                "printf",
                "rg",
                "grep",
                "find",
                "sed",
                "make",
                "mkdir",
                "rm",
                "cp",
                "mv",
                "touch",
                "Get-ChildItem",
                "Get-Content",
            ];
            if !known.contains(&exe) {
                return "bash [命令已隐藏]".into();
            }
            let mut label = format!("bash {exe}");
            if let Some(sub) = words.next() {
                if matches!(exe, "git" | "cargo" | "npm" | "pnpm" | "go")
                    && matches!(
                        sub,
                        "status"
                            | "diff"
                            | "log"
                            | "show"
                            | "add"
                            | "commit"
                            | "push"
                            | "pull"
                            | "test"
                            | "build"
                            | "check"
                            | "run"
                            | "fmt"
                            | "install"
                            | "clippy"
                    )
                {
                    label.push(' ');
                    label.push_str(sub);
                    if words.next().is_none() {
                        return label;
                    }
                }
                label.push_str(" …");
            }
            label
        }
        "read" | "write" | "edit" | "delete" => {
            let path = args["path"].as_str().unwrap_or_default();
            let lower = path.to_ascii_lowercase();
            let hide = path.is_empty()
                || path.chars().any(|c| c.is_control() || "?@#=".contains(c))
                || [
                    "token",
                    "secret",
                    "password",
                    "api_key",
                    "api-key",
                    "sk-",
                    "ghp_",
                    "github_pat_",
                    "akia",
                    "credentials",
                ]
                .iter()
                .any(|word| lower.contains(word))
                || path.split(['/', '\\']).any(|part| part.len() > 48);
            format!("{} {}", call.name, if hide { "[路径已隐藏]" } else { path })
        }
        _ => "未知工具".into(),
    }
}

fn outcome(call: &ToolCall, result: Option<&ToolResult>) -> String {
    let Some(result) = result else {
        return "结果未知（未记录结果）".into();
    };
    let output = &result.output;
    if result.is_error {
        return if output.starts_with("Error: Tool execution denied") {
            "已拒绝"
        } else if output.contains("not executed") {
            "未执行"
        } else if output.contains("result is unknown") {
            "结果未知"
        } else if output.contains("Command interrupted") || output.contains("Command timed out") {
            "已中断"
        } else if output.contains("文件冲突") {
            "冲突，未应用"
        } else {
            "失败"
        }
        .into();
    }
    if call.name == "bash" {
        if let Some(code) = output
            .strip_prefix("exit code: ")
            .and_then(|s| s.lines().next())
        {
            return match code.parse::<i32>() {
                Ok(0) => "成功 (0)".into(),
                Ok(n) => format!("失败 ({n})"),
                Err(_) => "已中断".into(),
            };
        }
    }
    "成功".into()
}

pub fn report(session: &Session, all: bool) -> String {
    let mut starts = session
        .messages
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            matches!(m, Message::User { .. } | Message::UserImages { .. }).then_some(i)
        })
        .collect::<Vec<_>>();
    if starts.first() != Some(&0) && !session.messages.is_empty() {
        starts.insert(0, 0);
    }
    if starts.is_empty() {
        return "当前会话暂无操作记录".into();
    }
    let mut out = String::from("操作记录 · 来源为会话工具调用和结果，已隐藏命令参数与输出");
    starts.push(session.messages.len());
    for (turn, range) in starts.windows(2).enumerate() {
        if !all && range[1] != session.messages.len() {
            continue;
        }
        let mut count = 0;
        let _ = write!(out, "\n第 {} 轮", turn + 1);
        for i in range[0]..range[1] {
            if let Message::Assistant { content } = &session.messages[i] {
                let results = &session.messages[i + 1..range[1]];
                for block in content {
                    let ContentBlock::ToolCall { call } = block else {
                        continue;
                    };
                    let result = results
                        .iter()
                        .take_while(|m| matches!(m, Message::ToolResult { .. }))
                        .find_map(|m| match m {
                            Message::ToolResult { result } if result.call_id == call.id => {
                                Some(result)
                            }
                            _ => None,
                        });
                    count += 1;
                    let _ = write!(
                        out,
                        "\n  {count}. {} · {}",
                        source(call),
                        outcome(call, result)
                    );
                }
            }
        }
        if count == 0 {
            out.push_str(" · 无工具调用");
        }
        for stop in session
            .stops
            .iter()
            .filter(|s| s.after_message > range[0] && s.after_message <= range[1])
        {
            out.push_str(match stop.kind {
                StopKind::ModelStopped => "\n  回复未完成",
                StopKind::ToolStopped => "\n  工具已中断",
                StopKind::ToolResultUnknown => "\n  工具结果未知",
                StopKind::ToolNotExecuted => "\n  工具未执行",
                StopKind::CleanupFailed => "\n  进程清理未确认",
                StopKind::ToolCompleted => "\n  中断前工具已完成",
            });
        }
        if session.undone.contains(&range[0]) {
            out.push_str("\n  本轮文件修改已撤销，Shell 副作用不在撤销范围内");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_activity_is_scoped_and_redacted() {
        let mut session = Session::new(".".into());
        for (command, output) in [
            ("git status", "exit code: 0"),
            ("curl -H PRIVATE", "exit code: 7"),
            ("echo PRIVATE", "Command interrupted"),
            ("PRIVATE", ""),
        ] {
            session.messages.push(Message::User {
                text: "PRIVATE".into(),
            });
            session.messages.push(Message::Assistant {
                content: vec![ContentBlock::ToolCall {
                    call: ToolCall {
                        id: "same".into(),
                        name: "bash".into(),
                        arguments: serde_json::json!({"command":command}).to_string(),
                    },
                }],
            });
            if !output.is_empty() {
                session.messages.push(Message::ToolResult {
                    result: ToolResult {
                        call_id: "same".into(),
                        output: format!("{output}\nPRIVATE"),
                        is_error: output.starts_with("Command"),
                    },
                });
            }
        }
        session.undone.push(0);
        let path = std::env::temp_dir().join(format!("{}.jsonl", session.id));
        session.create_log(&path).unwrap();
        let loaded = Session::load(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        let all = report(&loaded, true);
        for label in [
            "git status",
            "成功",
            "失败 (7)",
            "已中断",
            "结果未知",
            "已撤销",
        ] {
            assert!(all.contains(label), "{all}")
        }
        assert!(!all.contains("PRIVATE"));
        assert!(!report(&loaded, false).contains("git status"));
        let call = ToolCall {
            id: "id".into(),
            name: "write".into(),
            arguments: serde_json::json!({"path":"src/main.rs","content":"PRIVATE"}).to_string(),
        };
        assert_eq!(source(&call), "write src/main.rs");
    }
}
