//! A turn and its tool calls share stable message offsets until session switch.
use super::*;
use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

#[derive(Default)]
pub(super) struct Work {
    pub selection: super::selection::Selection,
    pub draft: super::paste::Draft,
    pub editor: Rect,
    pub preview: String,
    pinned: bool,
    running: Option<(usize, Instant)>,
    times: HashMap<usize, (Duration, &'static str)>,
    tool_start: HashMap<usize, Instant>,
    tool_duration: HashMap<usize, Duration>,
    open: HashSet<usize>,
    pub selected: Option<usize>,
    focus: bool,
    nodes: HashMap<usize, (usize, usize, usize)>,
    viewport: Rect,
    start: usize,
    anchor: Option<usize>,
}

pub(super) fn call(name: &str, raw: &str) -> Message {
    let args = serde_json::from_str::<serde_json::Value>(raw).unwrap_or_default();
    let label = match name {
        "bash" => format!("$ {}", args["command"].as_str().unwrap_or(raw)),
        _ => format!("{name} {}", args["path"].as_str().unwrap_or("")),
    };
    Message {
        role: Role::Tool,
        text: label.replace(['\n', '\r'], " "),
    }
}

pub(super) fn complete(message: &mut Message, error: bool, output: &str) {
    if error
        || (message.text.starts_with("$ ")
            && output.starts_with("exit code: ")
            && output.lines().next() != Some("exit code: 0"))
    {
        message.role = Role::ToolError;
    }
    message.text.push('\n');
    message.text.push_str(output);
}

fn tool(m: &Message) -> bool {
    matches!(m.role, Role::Tool | Role::ToolError)
}

struct Group {
    user: usize,
    last: usize,
    calls: Vec<usize>,
}

fn groups(messages: &[Message]) -> Vec<Group> {
    let mut groups = Vec::new();
    let mut current = None;
    for (i, m) in messages.iter().enumerate() {
        if m.role == Role::User {
            current = Some(Group {
                user: i,
                last: i,
                calls: vec![],
            });
        }
        if tool(m) {
            if let Some(mut g) = current.take() {
                g.last = i;
                g.calls.push(i);
                groups.push(g);
            } else if let Some(g) = groups.last_mut() {
                g.last = i;
                g.calls.push(i);
            }
        }
    }
    groups
}

impl Work {
    pub fn viewport(&mut self, area: Rect, start: usize) {
        self.viewport = area;
        self.start = start;
    }
    pub fn anchored_start(&mut self) -> Option<usize> {
        self.anchor.take()
    }
    fn toggle(&mut self, id: usize) {
        if self.running.is_some_and(|(user, _)| id == user) {
            self.pinned = !self.open.contains(&id);
        }
        if !self.open.insert(id) {
            self.open.remove(&id);
        }
    }
    pub fn click(&mut self, x: u16, y: u16) {
        if !self.viewport.contains((x, y).into()) {
            return;
        }
        let row = self.start + usize::from(y - self.viewport.y);
        let Some(&(id, left, right)) = self.nodes.get(&row) else {
            return;
        };
        if !(left..right).contains(&usize::from(x - self.viewport.x)) {
            return;
        }
        self.toggle(id);
        // Keep mouse interaction independent of editor focus and keyboard navigation.
        if self.selected.is_some() {
            self.selected = Some(id);
        }
        self.anchor = Some(self.start);
    }

    pub fn tool_start(&mut self, index: usize) {
        self.tool_start.insert(index, Instant::now());
    }
    pub fn tool_finish(&mut self, index: usize) {
        if let Some(start) = self.tool_start.remove(&index) {
            self.tool_duration.insert(index, start.elapsed());
        }
    }
    pub fn begin(&mut self, user: usize) {
        self.selected = None;
        self.running = Some((user, Instant::now()));
        self.open.insert(user);
        self.pinned = false;
    }
    pub fn finish(&mut self, result: &Result<bool, String>) {
        if let Some((user, start)) = self.running.take() {
            self.preview.clear();
            if !self.pinned
                && !self.open.iter().any(|&index| index > user)
                && !self.selected.is_some_and(|i| i >= user)
            {
                self.open.remove(&user);
            }
            self.times.insert(
                user,
                (
                    start.elapsed(),
                    match result {
                        Ok(true) => "用时",
                        Ok(false) => "已停止",
                        Err(_) => "出错",
                    },
                ),
            );
        }
    }
    pub fn key(
        &mut self,
        key: KeyEvent,
        messages: &[Message],
        scroll: &mut ScrollState,
        empty: bool,
    ) -> bool {
        let toggle =
            key.code == KeyCode::Char('o') && key.modifiers.contains(KeyModifiers::CONTROL);
        if self.selected.is_none() && !(toggle || (empty && key.code == KeyCode::Up)) {
            return false;
        }
        let groups = groups(messages);
        let Some(last) = groups.last() else {
            return false;
        };
        if self.selected.is_none() {
            self.selected = Some(last.user);
            if toggle {
                self.open.insert(last.user);
            }
        } else {
            let id = self.selected.unwrap();
            match key.code {
                KeyCode::Esc | KeyCode::Char('o') if toggle || key.code == KeyCode::Esc => {
                    self.selected = None;
                    self.open.clear();
                    scroll.offset = 0;
                    return true;
                }
                KeyCode::Up | KeyCode::Down => {
                    let mut items = Vec::new();
                    for g in &groups {
                        items.push(g.user);
                        if self.open.contains(&g.user) {
                            items.extend_from_slice(&g.calls);
                        }
                    }
                    let pos = items.iter().position(|i| *i == id).unwrap_or(0);
                    let next = if key.code == KeyCode::Up {
                        pos.saturating_sub(1)
                    } else {
                        (pos + 1).min(items.len() - 1)
                    };
                    self.selected = Some(items[next]);
                }
                KeyCode::Enter if key.modifiers.is_empty() => {
                    self.toggle(id);
                }
                KeyCode::Right => {
                    self.open.insert(id);
                }
                KeyCode::Left => {
                    if !self.open.remove(&id) {
                        self.selected = groups
                            .iter()
                            .find(|g| g.calls.contains(&id))
                            .map(|g| g.user)
                            .or(Some(id));
                    }
                }
                KeyCode::PageUp | KeyCode::PageDown => return false,
                _ => {
                    self.selected = None;
                    scroll.offset = 0;
                    return false;
                }
            }
        }
        self.focus = true;
        true
    }

    pub fn render(
        &mut self,
        messages: &[Message],
        width: usize,
        lines: &mut crate::transcript::Transcript,
        mut normal: impl FnMut(&mut crate::transcript::Transcript, &Message),
    ) -> Option<usize> {
        self.nodes.clear();
        let mut target = None;
        let mut groups = groups(messages).into_iter().peekable();
        let mut i = 0;
        while i < messages.len() {
            normal(lines, &messages[i]);
            i += 1;
            let Some(g) = groups.next_if(|g| g.user + 1 == i) else {
                continue;
            };
            let active = self.running.filter(|(u, _)| *u == g.user);
            let count = g.calls.len();
            let failed = g
                .calls
                .iter()
                .filter(|&&j| messages[j].role == Role::ToolError)
                .count();
            let unknown = g
                .calls
                .iter()
                .filter(|&&j| !messages[j].text.contains('\n'))
                .count();
            let mut title = if let Some((_, start)) = active {
                format!("处理中 {}s", start.elapsed().as_secs())
            } else if let Some((d, status)) = self.times.get(&g.user) {
                format!("{status} {:.1}s", d.as_secs_f32())
            } else {
                "执行记录".to_owned()
            };
            title.push_str(&format!(" · {count} 项操作"));
            if failed > 0 {
                title.push_str(&format!(" · {failed} 失败"));
            }
            if unknown > 0 && active.is_none() {
                title.push_str(" · 结果未知");
            }
            if active.is_some() && unknown > 0 {
                let name = messages[g.last]
                    .text
                    .split_whitespace()
                    .next()
                    .unwrap_or("");
                title.push_str(if name == "$" {
                    " · 命令执行中"
                } else {
                    " · 文件处理中"
                });
            }
            lines.push(Line::default());
            let mut node = |id: usize,
                            indent: &str,
                            text: &str,
                            error: bool,
                            lines: &mut crate::transcript::Transcript| {
                let selected = self.selected == Some(id);
                if selected && self.focus {
                    target = Some(lines.len());
                }
                let mark = if self.open.contains(&id) {
                    "▾"
                } else {
                    "▸"
                };
                let mut style = Style::default().fg(if error {
                    Color::Red
                } else if selected {
                    Color::Cyan
                } else {
                    Color::Rgb(130, 140, 145)
                });
                if selected {
                    style = style.add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
                }
                let label =
                    clip_columns(&format!("{indent}{mark} {}", display_text(text)), width + 2);
                self.nodes
                    .insert(lines.len(), (id, indent.len(), label.width()));
                lines.push(Line::styled(label, style));
            };
            node(g.user, "  ", &title, failed > 0, lines);
            let expanded = self.open.contains(&g.user);
            while i <= g.last {
                let m = &messages[i];
                if tool(m) {
                    if expanded {
                        let (label, output) = m.text.split_once('\n').unwrap_or((
                            &m.text,
                            if active.is_some() && !self.preview.is_empty() {
                                &self.preview
                            } else if active.is_some() {
                                "执行中…"
                            } else {
                                "结果未知"
                            },
                        ));
                        let error = m.role == Role::ToolError;
                        let elapsed = self
                            .tool_duration
                            .get(&i)
                            .map(|d| format!(" · {:.1}s", d.as_secs_f32()))
                            .or_else(|| {
                                self.tool_start
                                    .get(&i)
                                    .map(|s| format!(" · 运行中 {}s", s.elapsed().as_secs()))
                            })
                            .unwrap_or_default();
                        node(i, "    ", &format!("{label}{elapsed}"), error, lines);
                        let full = self.open.contains(&i);
                        if full || (active.is_some() && i == g.last) {
                            let columns = width.saturating_sub(5).max(1);
                            if full && label.width() + 6 > width + 2 {
                                for row in wrapped(&display_text(label), columns) {
                                    lines.push(Line::styled(
                                        format!("       {row}"),
                                        Style::default().fg(Color::Cyan),
                                    ));
                                }
                            }
                            let text = display_text(output);
                            let rows = wrapped(text.trim_end_matches('\n'), columns);
                            let skip = if full {
                                0
                            } else {
                                rows.len().saturating_sub(4)
                            };
                            let color = if error {
                                Color::Red
                            } else if full {
                                Color::Reset
                            } else {
                                Color::Rgb(140, 152, 163)
                            };
                            for (n, row) in rows.into_iter().skip(skip).enumerate() {
                                let prefix = if n == 0 && skip > 0 { "…" } else { "│" };
                                lines.push(Line::styled(
                                    format!("     {prefix} {row}"),
                                    Style::default().fg(color),
                                ));
                            }
                        }
                    }
                } else if m.role != Role::Assistant || expanded {
                    normal(lines, m);
                }
                i += 1;
            }
        }
        self.focus = false;
        target
    }
}
