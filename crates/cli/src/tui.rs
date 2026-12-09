use std::io::{self, Stdout};
use std::sync::mpsc::{self, Sender};
use std::time::Duration;

use crate::agent::Agent;
use anyhow::Result;
use crossterm::{
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEventKind,
        KeyModifiers,
    },
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
    Frame, Terminal,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub enum UiEvent {
    Delta(String),
    ToolStart { name: String, arguments: String },
    ToolEnd { error: bool, output: String },
    Finished(Result<(), String>),
}

enum Command {
    Run(String),
    New,
}

#[derive(Clone, Copy, PartialEq)]
enum Role {
    User,
    Assistant,
    Tool,
    Notice,
}
struct Message {
    role: Role,
    text: String,
}

struct App {
    model: String,          // 当前使用的模型名，如 "gpt-4o"
    cwd: String,            // 当前工作目录（current working directory）
    messages: Vec<Message>, // 对话历史，消息列表
    input: String,          // 用户正在输入的那行文本
    cursor: usize,          // 输入框里的光标位置（字节/字符下标）
    busy: bool,             // 是否正在处理请求（用于显示 spinner、禁用输入等）
    scroll: usize,          // 消息区的滚动偏移量
    help: bool,             // 是否显示帮助面板/快捷键提示
}

impl App {
    fn new(agent: &Agent) -> Self {
        let messages = agent
            .session()
            .messages
            .iter()
            .filter_map(|item| {
                let role = match item.get("role")?.as_str()? {
                    "user" => Role::User,
                    "assistant" => Role::Assistant,
                    _ => return None,
                };
                let text = item.get("content")?.as_str()?.to_owned();
                if text.is_empty() {
                    None
                } else {
                    Some(Message { role, text })
                }
            })
            .collect();
        Self {
            model: agent.model().to_owned(),
            cwd: agent.cwd().display().to_string(),
            messages,
            input: String::new(),
            cursor: 0,
            busy: false,
            scroll: 0,
            help: false,
        }
    }

    fn submit(&mut self, sender: &Sender<Command>) -> Result<bool> {
        let prompt = self.input.trim().to_owned();
        if prompt.is_empty() {
            return Ok(false);
        }
        if prompt == "/exit" || prompt == "/quit" {
            return Ok(true);
        }
        if self.busy {
            return Ok(false);
        }
        self.input.clear();
        self.cursor = 0;
        self.scroll = 0;
        if prompt == "/help" {
            self.help = true;
        } else if prompt == "/new" {
            sender.send(Command::New)?;
            self.messages.clear();
        } else {
            self.messages.push(Message {
                role: Role::User,
                text: prompt.clone(),
            });
            self.busy = true;
            sender.send(Command::Run(prompt))?;
        }
        Ok(false)
    }

    fn receive(&mut self, event: UiEvent) {
        match event {
            UiEvent::Delta(text) => {
                if self
                    .messages
                    .last()
                    .is_none_or(|message| message.role != Role::Assistant)
                {
                    self.messages.push(Message {
                        role: Role::Assistant,
                        text: String::new(),
                    });
                }
                self.messages.last_mut().unwrap().text.push_str(&text);
            }
            UiEvent::ToolStart { name, arguments } => self.messages.push(Message {
                role: Role::Tool,
                text: format!("{name}  {arguments}"),
            }),
            UiEvent::ToolEnd { error, output } => {
                if let Some(message) = self
                    .messages
                    .last_mut()
                    .filter(|message| message.role == Role::Tool)
                {
                    let preview: String = output.chars().take(1200).collect();
                    message.text.push_str(if error { "\n错误: " } else { "\n" });
                    message.text.push_str(&preview);
                    if output.chars().count() > 1200 {
                        message.text.push_str("…");
                    }
                }
            }
            UiEvent::Finished(result) => {
                self.busy = false;
                if let Err(error) = result {
                    self.messages.push(Message {
                        role: Role::Notice,
                        text: format!("错误: {error}"),
                    });
                }
            }
        }
    }
}

struct Screen {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}
impl Screen {
    fn open() -> Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(error) = execute!(stdout, EnterAlternateScreen, EnableBracketedPaste) {
            let _ = disable_raw_mode();
            return Err(error.into());
        }
        match Terminal::new(CrosstermBackend::new(stdout)) {
            Ok(terminal) => Ok(Self { terminal }),
            Err(error) => {
                let _ = execute!(io::stdout(), DisableBracketedPaste, LeaveAlternateScreen);
                let _ = disable_raw_mode();
                Err(error.into())
            }
        }
    }
}
impl Drop for Screen {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(
            self.terminal.backend_mut(),
            DisableBracketedPaste,
            LeaveAlternateScreen
        );
        let _ = self.terminal.show_cursor();
    }
}

pub fn interactive(
    mut agent: Agent,
    runtime: tokio::runtime::Runtime,
    initial: Option<String>,
) -> Result<()> {
    let mut app = App::new(&agent);
    let (event_tx, event_rx) = mpsc::channel();
    let (command_tx, command_rx) = mpsc::channel();
    agent.set_ui(event_tx.clone());
    std::thread::spawn(move || {
        while let Ok(command) = command_rx.recv() {
            match command {
                Command::New => agent.clear(),
                Command::Run(prompt) => {
                    let result = runtime
                        .block_on(agent.turn(&prompt))
                        .map_err(|error| format!("{error:#}"));
                    if event_tx.send(UiEvent::Finished(result)).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let mut screen = Screen::open()?;
    if let Some(prompt) = initial {
        app.input = prompt;
        app.cursor = app.input.len();
        app.submit(&command_tx)?;
    }
    loop {
        while let Ok(event) = event_rx.try_recv() {
            app.receive(event);
        }
        screen.terminal.draw(|frame| draw(frame, &app))?;
        if !event::poll(Duration::from_millis(50))? {
            continue;
        }
        match event::read()? {
            Event::Paste(text) => {
                app.input
                    .insert_str(app.cursor, &text.replace("\r\n", "\n"));
                app.cursor += text.replace("\r\n", "\n").len();
            }
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('d'))
                {
                    break;
                }
                if app.help {
                    if matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('?')) {
                        app.help = false;
                    }
                    continue;
                }
                match key.code {
                    KeyCode::Esc if !app.input.is_empty() => {
                        app.input.clear();
                        app.cursor = 0;
                    }
                    KeyCode::Enter
                        if key
                            .modifiers
                            .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) =>
                    {
                        app.input.insert(app.cursor, '\n');
                        app.cursor += 1;
                    }
                    KeyCode::Enter => {
                        // 回车提交消息到列表和后台
                        if app.submit(&command_tx)? {
                            break;
                        }
                    }
                    KeyCode::Char(ch)
                        if !key
                            .modifiers
                            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                    {
                        app.input.insert(app.cursor, ch);
                        app.cursor += ch.len_utf8();
                    }
                    KeyCode::Backspace if app.cursor > 0 => {
                        let prev = app.input[..app.cursor]
                            .char_indices()
                            .next_back()
                            .unwrap()
                            .0;
                        app.input.drain(prev..app.cursor);
                        app.cursor = prev;
                    }
                    KeyCode::Delete if app.cursor < app.input.len() => {
                        let end =
                            app.cursor + app.input[app.cursor..].chars().next().unwrap().len_utf8();
                        app.input.drain(app.cursor..end);
                    }
                    KeyCode::Left if app.cursor > 0 => {
                        app.cursor = app.input[..app.cursor]
                            .char_indices()
                            .next_back()
                            .unwrap()
                            .0
                    }
                    KeyCode::Right if app.cursor < app.input.len() => {
                        app.cursor += app.input[app.cursor..].chars().next().unwrap().len_utf8()
                    }
                    KeyCode::Home => app.cursor = 0,
                    KeyCode::End => app.cursor = app.input.len(),
                    KeyCode::PageUp => app.scroll = app.scroll.saturating_add(10),
                    KeyCode::PageDown => app.scroll = app.scroll.saturating_sub(10),
                    _ => {}
                }
            }
            Event::Mouse(mouse) => match mouse.kind {
                event::MouseEventKind::ScrollUp => app.scroll = app.scroll.saturating_add(3),
                event::MouseEventKind::ScrollDown => app.scroll = app.scroll.saturating_sub(3),
                _ => {}
            },
            _ => {}
        }
    }
    Ok(())
}

fn wrapped(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut result = Vec::new();
    for line in text.split('\n') {
        let mut current = String::new();
        let mut columns = 0;
        for ch in line.chars() {
            let n = ch.width().unwrap_or(0);
            if columns + n > width && !current.is_empty() {
                result.push(std::mem::take(&mut current));
                columns = 0;
            }
            current.push(ch);
            columns += n;
        }
        result.push(current);
    }
    result
}

fn draw(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let input_width = area.width.saturating_sub(6).max(1) as usize;
    let input_lines = wrapped(&app.input, input_width);
    let input_height = (input_lines.len() as u16 + 2)
        .clamp(3, 7)
        .min(area.height.saturating_sub(3));
    let layout = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(1),
        Constraint::Length(input_height),
        Constraint::Length(1),
    ])
    .split(area);
    let accent = Color::Rgb(104, 185, 165);
    let muted = Color::Rgb(130, 140, 145);
    let title = Line::from(vec![
        Span::styled(
            " ✳ aster ",
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        ),
        Span::styled("  coding agent", Style::default().fg(muted)),
        Span::raw("    "),
        Span::styled(&app.cwd, Style::default().fg(muted)),
    ]);
    frame.render_widget(
        Paragraph::new(title).block(
            Block::default()
                .borders(Borders::BOTTOM)
                .border_style(Style::default().fg(Color::DarkGray)),
        ),
        layout[0],
    );
    let width = layout[1].width.saturating_sub(4).max(1) as usize;
    let mut lines: Vec<Line> = Vec::new();
    if app.messages.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "  你好，我是 aster。",
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(Span::styled(
            "  描述任务，或输入 /help 查看命令。",
            Style::default().fg(muted),
        )));
    }
    for message in &app.messages {
        let (label, color) = match message.role {
            Role::User => ("› 你", accent),
            Role::Assistant => ("✳ aster", Color::Cyan),
            Role::Tool => ("  工具", Color::Yellow),
            Role::Notice => ("  提示", Color::Red),
        };
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!("  {label}"),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        )));
        for line in wrapped(&message.text, width) {
            lines.push(Line::from(Span::styled(
                format!("  {line}"),
                Style::default().fg(if message.role == Role::Tool {
                    muted
                } else {
                    Color::White
                }),
            )));
        }
    }
    if app.busy {
        lines.push(Line::from(Span::styled(
            "  · 正在处理…",
            Style::default().fg(accent),
        )));
    }
    let visible = layout[1].height as usize;
    let start = lines
        .len()
        .saturating_sub(visible)
        .saturating_sub(app.scroll);
    frame.render_widget(
        Paragraph::new(
            lines
                .into_iter()
                .skip(start)
                .take(visible)
                .collect::<Vec<_>>(),
        ),
        layout[1],
    );
    let input_block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(if app.busy { Color::DarkGray } else { accent }))
        .title(if app.busy {
            " 输入 · 处理中 "
        } else {
            " 输入消息 "
        });
    let inner = input_block.inner(layout[2]);
    frame.render_widget(input_block, layout[2]);
    let prompt = if app.input.is_empty() {
        "描述任务，输入 / 查看命令"
    } else {
        &app.input
    };
    let text = wrapped(prompt, inner.width.saturating_sub(2).max(1) as usize);
    let shown_start = text.len().saturating_sub(inner.height as usize);
    let rows: Vec<Line> = text
        .into_iter()
        .skip(shown_start)
        .take(inner.height as usize)
        .enumerate()
        .map(|(i, text)| {
            Line::from(vec![
                Span::styled(
                    if i == 0 { "› " } else { "  " },
                    Style::default().fg(accent),
                ),
                Span::styled(
                    text,
                    Style::default().fg(if app.input.is_empty() {
                        muted
                    } else {
                        Color::White
                    }),
                ),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(rows), inner);
    if !app.help && inner.height > 0 && inner.width > 2 {
        let before = &app.input[..app.cursor];
        let cursor_lines = wrapped(before, inner.width.saturating_sub(2).max(1) as usize);
        let row = cursor_lines
            .len()
            .saturating_sub(1)
            .saturating_sub(shown_start)
            .min(inner.height.saturating_sub(1) as usize) as u16;
        let col = cursor_lines
            .last()
            .map_or(0, |s| s.width())
            .min(inner.width.saturating_sub(3) as usize) as u16;
        frame.set_cursor_position((inner.x + 2 + col, inner.y + row));
    }
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(format!(" {} ", app.model), Style::default().fg(accent)),
            Span::styled(
                "  Enter 发送  ·  Alt+Enter 换行  ·  PgUp/PgDn 滚动  ·  /help 帮助  ·  Ctrl+C 退出",
                Style::default().fg(muted),
            ),
        ])),
        layout[3],
    );
    if app.help {
        let area = centered(60, 10, area);
        frame.render_widget(Clear, area);
        frame.render_widget(Paragraph::new("/new    新建会话\n/help   显示帮助\n/exit   退出\n\nEnter 发送  ·  Alt+Enter 换行\nPageUp / PageDown 滚动消息\nEsc 关闭帮助或清空输入")
            .block(Block::default().title(" 帮助 ").borders(Borders::ALL).border_style(Style::default().fg(accent))).style(Style::default().bg(Color::Rgb(30, 34, 36)).fg(Color::White)), area);
    }
}
fn centered(width: u16, height: u16, area: Rect) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    #[test]
    fn draws_welcome_and_unicode_input() {
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let app = App {
            model: "test-model".into(),
            cwd: "project".into(),
            messages: vec![],
            input: "你好".into(),
            cursor: "你好".len(),
            busy: false,
            scroll: 0,
            help: false,
        };
        terminal.draw(|f| draw(f, &app)).unwrap();
        let screen = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect::<String>();
        assert!(screen.contains("aster"));
        assert!(screen.contains("test-model"));
        assert!(screen.contains('你'));
        assert!(screen.contains('好'));
    }
    #[test]
    fn wraps_wide_characters_by_display_width() {
        assert_eq!(wrapped("你好ab", 4), vec!["你好", "ab"]);
    }

    #[test]
    fn displays_streamed_text_and_tool_results() {
        let mut app = App {
            model: "test".into(),
            cwd: "project".into(),
            messages: vec![],
            input: String::new(),
            cursor: 0,
            busy: true,
            scroll: 0,
            help: false,
        };
        app.receive(UiEvent::Delta("你".into()));
        app.receive(UiEvent::Delta("好".into()));
        app.receive(UiEvent::ToolStart {
            name: "read".into(),
            arguments: "file".into(),
        });
        app.receive(UiEvent::ToolEnd {
            error: false,
            output: "content".into(),
        });
        app.receive(UiEvent::Finished(Ok(())));
        assert_eq!(app.messages[0].text, "你好");
        assert!(app.messages[1].text.contains("content"));
        assert!(!app.busy);
    }
}
