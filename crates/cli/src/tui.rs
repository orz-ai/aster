mod paste;
mod selection;
mod work;
use std::io::{self, Stdout};
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::time::Duration;

use crate::agent::Agent;
use crate::providers::{self, Config, Provider, Selection};
use crate::terminal_backend::TerminalBackend;
use anyhow::Result;
use crossterm::{
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, Event, KeyCode,
        KeyEvent, KeyEventKind, KeyModifiers, KeyboardEnhancementFlags, MouseEventKind,
        PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
    Frame, Terminal,
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub enum UiEvent {
    TerminalScreen(u64, Result<runtime::tasks::TaskScreen, String>),
    TerminalInputError(u64, String),
    ContextResults(uuid::Uuid, String, Result<Vec<(String, bool)>, String>),
    ContextSelected(uuid::Uuid, Result<Vec<(String, String)>, String>),
    PlanUpdated(domain::Plan),
    ContextCompacting(bool),
    InstructionSources(Vec<String>),
    Delta(String),
    ContextUsage(domain::Billing, usize, Option<usize>, bool, bool),
    ToolPreview(String),
    ToolStart {
        name: String,
        arguments: String,
    },
    ToolEnd {
        error: bool,
        output: String,
    },
    Finished(Result<bool, String>),
    LocalResult(Result<String, String>),
    Switched(Result<(PathBuf, storage::session::Session), String>),
    SessionInfo(String, Option<PathBuf>),
    ModelChanged(Result<String, String>),
    ChatgptLink(String),
    ChatgptLogin(Result<(Config, Option<String>, Option<String>), String>),
    ModelsRefreshed(Result<(Config, String), String>),
    Success(String),
    Warning(String),
    Error(String),
    Approval(
        runtime::ApprovalRequest,
        tokio::sync::oneshot::Sender<runtime::ApprovalDecision>,
    ),
}

struct ApprovalPrompt {
    request: runtime::ApprovalRequest,
    reply: tokio::sync::oneshot::Sender<runtime::ApprovalDecision>,
    selected: usize,
    scroll: usize,
}

enum Command {
    TerminalScreen(u64, u16, u16),
    TerminalInput(u64, String),
    Task(String),
    Activity(bool),
    Undo,
    Run(String, tokio::sync::watch::Receiver<bool>),
    RunImages(
        String,
        Vec<domain::ImageAttachment>,
        tokio::sync::watch::Receiver<bool>,
    ),
    New,
    Switch(PathBuf),
    SelectModel(Selection),
    ReloadConfig,
    ChatgptLogin(Option<String>),
    DeleteChatgpt(String),
    RefreshModels(Option<String>),
}

#[derive(Default)]
struct ProviderPicker {
    selected: usize,
    confirming: bool,
    feedback: Option<String>,
}

struct ProviderForm {
    id: String,
    fields: [String; 4],
    field: usize,
    editing: bool,
    had_key: bool,
    clear_key: bool,
    error: Option<String>,
}
#[derive(Default)]
struct ModelPicker {
    provider_id: Option<String>,
    provider_query: String,
    items: Vec<(String, Selection)>,
    selected: usize,
    query: String,
    feedback: Option<String>,
    adding: Option<String>,
}
impl ModelPicker {
    fn providers<'a>(&self, config: &'a Config) -> Vec<&'a Provider> {
        let query = self.query.to_lowercase();
        config
            .providers
            .iter()
            .filter(|p| p.name.to_lowercase().contains(&query))
            .collect()
    }

    fn enter_provider(&mut self, config: &Config) {
        let Some(provider) = self.providers(config).get(self.selected).copied() else {
            return;
        };
        self.provider_id = Some(provider.id.clone());
        self.provider_query = std::mem::take(&mut self.query);
        self.items = model_items(provider);
        self.selected = 0;
        self.feedback = None;
    }

    fn back(&mut self, config: &Config) {
        let id = self.provider_id.take();
        self.query = std::mem::take(&mut self.provider_query);
        self.selected = self
            .providers(config)
            .iter()
            .position(|p| Some(&p.id) == id.as_ref())
            .unwrap_or(0);
        self.items.clear();
        self.feedback = None;
    }

    fn current_provider<'a>(&self, config: &'a Config) -> Option<&'a Provider> {
        let id = self.provider_id.as_ref()?;
        config.providers.iter().find(|p| &p.id == id)
    }

    fn filtered(&self) -> Vec<&(String, Selection)> {
        let query = self.query.to_lowercase();
        self.items
            .iter()
            .filter(|(name, selection)| {
                name.to_lowercase().contains(&query)
                    || selection.model.to_lowercase().contains(&query)
            })
            .collect()
    }
}

fn provider_form_models(raw: &str, previous: Option<&Provider>) -> Vec<String> {
    let supplied: Vec<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    if supplied.is_empty() {
        previous.map(|p| p.models.clone()).unwrap_or_default()
    } else {
        supplied
    }
}

fn model_items(p: &Provider) -> Vec<(String, Selection)> {
    p.models
        .iter()
        .map(move |m| {
            let label = p
                .model_labels
                .get(m)
                .filter(|label| *label != m)
                .map_or_else(|| m.clone(), |label| format!("{label} ({m})"));
            (
                label,
                Selection {
                    provider_id: p.id.clone(),
                    model: m.clone(),
                },
            )
        })
        .collect()
}

struct SessionItem {
    path: PathBuf,
    title: String,
    id: String,
}
struct SessionPicker {
    items: Vec<SessionItem>,
    query: String,
    selected: usize,
}
const SLASH_COMMANDS: &[(&str, &str)] = &[
    ("/sessions", "浏览历史会话"),
    ("/resume", "切换历史会话"),
    ("/session", "查看当前会话"),
    ("/providers", "管理服务商"),
    ("/models", "选择模型"),
    ("/settings", "查看配置"),
    ("/status", "查看模型和上下文详情"),
    ("/new", "新建会话"),
    ("/context", "选择文件或目录上下文"),
    ("/copy", "复制或选择上一条回复"),
    ("/plan", "查看任务计划"),
    ("/tasks", "查看和管理后台任务"),
    ("/activity", "查看本轮操作，追加 all 查看全部"),
    ("/undo", "撤销最近一轮文件修改，不含 Shell"),
    ("/clear", "新建会话"),
    ("/help", "帮助"),
    ("/exit", "退出"),
    ("/quit", "退出"),
];
impl SessionPicker {
    fn filtered(&self) -> Vec<&SessionItem> {
        let query = self.query.to_lowercase();
        self.items
            .iter()
            .filter(|item| {
                format!("{} {}", item.title, item.id)
                    .to_lowercase()
                    .contains(&query)
            })
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Role {
    User,
    Assistant,
    Tool,
    ToolError,
    Notice,
    Status,
    Success,
    Warning,
    Error,
}
struct Message {
    role: Role,
    text: String,
}

struct TaskTerminal {
    id: u64,
    screen: Option<runtime::tasks::TaskScreen>,
    error: Option<String>,
    requested: bool,
    last_poll: std::time::Instant,
}

struct ContextPicker {
    id: uuid::Uuid,
    query: String,
    results: Vec<(String, bool)>,
    selected: usize,
    last_query: Option<String>,
    changed: std::time::Instant,
    searching: bool,
    adding: bool,
    show_selected: bool,
    feedback: String,
}
impl ContextPicker {
    fn new() -> Self {
        Self {
            id: uuid::Uuid::new_v4(),
            query: String::new(),
            results: Vec::new(),
            selected: 0,
            last_query: None,
            changed: std::time::Instant::now(),
            searching: false,
            adding: false,
            show_selected: false,
            feedback: "正在搜索…".into(),
        }
    }
}

struct CopySelection {
    text: String,
    anchor: usize,
    cursor: usize,
    scroll: usize,
    feedback: Option<String>,
}
impl CopySelection {
    fn lines(&self) -> Vec<&str> {
        self.text.split('\n').collect()
    }
    fn selected(&self) -> String {
        let lines = self.lines();
        let first = self.anchor.min(self.cursor).min(lines.len() - 1);
        let last = self.anchor.max(self.cursor).min(lines.len() - 1);
        lines[first..=last].join("\n")
    }
    fn move_to(&mut self, delta: isize, extend: bool) {
        self.cursor = self
            .cursor
            .saturating_add_signed(delta)
            .min(self.lines().len() - 1);
        if !extend {
            self.anchor = self.cursor;
        }
    }
}

struct App {
    task_terminal: Option<TaskTerminal>,
    context_access: Option<runtime::FileAccess>,
    context_refs: Vec<(String, String)>,
    context_picker: Option<ContextPicker>,
    copy_selection: Option<CopySelection>,
    work: work::Work,
    model: String,          // 当前使用的模型名，如 "gpt-4o"
    cwd: String,            // 当前工作目录（current working directory）
    messages: Vec<Message>, // 对话历史，消息列表
    input: String,          // 用户正在输入的那行文本
    cursor: usize,          // 输入框里的光标位置（字节/字符下标）
    plan: Option<domain::Plan>,
    compacting: bool,
    busy: bool,          // 是否正在处理请求（用于显示 spinner、禁用输入等）
    scroll: ScrollState, // 消息区的滚动位置
    instruction_sources: Vec<String>,
    status_scroll: Option<usize>,
    help: bool, // 是否显示帮助面板/快捷键提示
    session_dir: Option<PathBuf>,
    session_path: Option<PathBuf>,
    session_id: String,
    picker: Option<SessionPicker>,
    config: Config,
    provider_form: Option<ProviderForm>,
    model_picker: Option<ModelPicker>,
    slash_selected: usize,
    provider_picker: Option<ProviderPicker>,
    cancel_turn: Option<tokio::sync::watch::Sender<bool>>,
    context_usage: Option<(usize, Option<usize>, bool, domain::Billing, bool)>,
    approval: Option<ApprovalPrompt>,
}

#[derive(Default)]
struct ScrollState {
    offset: usize,
    max: usize,
    previous_lines: usize,
    previous_width: usize,
}

impl ScrollState {
    fn update(&mut self, lines: usize, visible: usize, width: usize) {
        // Keep the current reading position when streamed output adds lines below it.
        if self.offset > 0 && self.previous_width == width {
            self.offset = self
                .offset
                .saturating_add(lines.saturating_sub(self.previous_lines));
        }
        self.max = lines.saturating_sub(visible);
        self.offset = self.offset.min(self.max);
        self.previous_lines = lines;
        self.previous_width = width;
    }

    fn up(&mut self, lines: usize) {
        self.offset = self.offset.saturating_add(lines).min(self.max);
    }

    fn down(&mut self, lines: usize) {
        self.offset = self.offset.saturating_sub(lines);
    }
}

impl App {
    fn status_details(&self) -> String {
        let mut details = format!("模型  {}", self.model);
        let sources = if self.instruction_sources.is_empty() {
            String::new()
        } else {
            format!(
                "\n\n生效指令（就近优先）\n{}",
                self.instruction_sources.join("\n")
            )
        };
        let Some((used, window, fallback, billing, compacted)) = self.context_usage else {
            return format!("{details}\n\n尚无用量记录{sources}");
        };
        let limit = window.filter(|&n| n > 0).map_or_else(
            || "窗口未知".into(),
            |n| format!("/ {n} token（{:.1}%）", used as f64 * 100.0 / n as f64),
        );
        let source = if fallback {
            "默认窗口"
        } else {
            "配置或已记录的模型窗口"
        };
        let state = if compacted { " · 已压缩" } else { "" };
        details.push_str(&format!(
            "\n上下文  约 {used} {limit}{state}\n{source} · 90% 自动压缩"
        ));
        for (label, t) in [
            ("最近请求", billing.last),
            ("本轮", billing.turn),
            ("会话累计", billing.session),
        ] {
            details.push_str("\n\n");
            details.push_str(&format_totals(label, t));
        }
        details.push_str(&sources);
        details
    }

    fn status_key(&mut self, key: KeyCode) {
        let Some(offset) = &mut self.status_scroll else {
            return;
        };
        match key {
            KeyCode::Esc | KeyCode::Enter => self.status_scroll = None,
            KeyCode::Up => *offset = offset.saturating_sub(1),
            KeyCode::Down => *offset = offset.saturating_add(1),
            KeyCode::PageUp => *offset = offset.saturating_sub(5),
            KeyCode::PageDown => *offset = offset.saturating_add(5),
            KeyCode::Home => *offset = 0,
            KeyCode::End => *offset = usize::MAX,
            _ => {}
        }
    }

    fn modal_open(&self) -> bool {
        self.approval.is_some()
            || self.task_terminal.is_some()
            || self.context_picker.is_some()
            || self.copy_selection.is_some()
            || self.status_scroll.is_some()
            || self.help
            || self.picker.is_some()
            || self.provider_form.is_some()
            || self.model_picker.is_some()
            || self.provider_picker.is_some()
    }

    fn stop_turn(&self) -> bool {
        if let Some(cancel) = &self.cancel_turn {
            let _ = cancel.send(true);
            true
        } else {
            false
        }
    }

    fn new(agent: &Agent) -> Self {
        let messages = session_messages(agent.session());
        let plan = agent.session().plan.clone();
        Self {
            model: agent.model().to_owned(),
            cwd: agent.cwd().display().to_string(),
            messages,
            input: String::new(),
            cursor: 0,
            plan,
            compacting: false,
            busy: false,
            task_terminal: None,
            context_access: agent.file_access(),
            context_refs: Vec::new(),
            context_picker: None,
            copy_selection: None,
            work: Default::default(),
            scroll: ScrollState::default(),
            instruction_sources: agent.instruction_sources(),
            status_scroll: None,
            help: false,
            session_dir: agent.session_dir().map(|p| p.to_owned()),
            session_path: agent.session_path().map(|p| p.to_owned()),
            session_id: agent.session().id.to_string(),
            picker: None,
            config: agent.config().clone(),
            provider_form: None,
            model_picker: None,
            slash_selected: 0,
            provider_picker: None,
            cancel_turn: None,
            context_usage: None,
            approval: None,
        }
    }

    fn open_sessions(&mut self) -> Result<()> {
        let Some(dir) = &self.session_dir else {
            self.notice("当前使用 --no-session，没有保存会话。".into());
            return Ok(());
        };
        let mut files = Vec::new();
        if dir.exists() {
            for entry in std::fs::read_dir(dir)? {
                let entry = entry?;
                let path = entry.path();
                if !path
                    .extension()
                    .is_some_and(|ext| ext == "json" || ext == "jsonl")
                {
                    continue;
                }
                // Once migrated, show only the JSONL copy.
                if path.extension().is_some_and(|ext| ext == "json")
                    && path.with_extension("jsonl").exists()
                {
                    continue;
                }
                if let Ok(session) = storage::session::Session::load(&path) {
                    let title = session
                        .messages
                        .iter()
                        .find_map(|m| match m {
                            domain::Message::User { text }
                            | domain::Message::UserImages { text, .. } => Some(text.as_str()),
                            _ => None,
                        })
                        .unwrap_or("（空会话）")
                        .lines()
                        .next()
                        .unwrap_or("")
                        .to_owned();
                    files.push((
                        entry.metadata()?.modified()?,
                        SessionItem {
                            path,
                            title,
                            id: session.id.to_string(),
                        },
                    ));
                }
            }
        }
        files.sort_by(|a, b| b.0.cmp(&a.0));
        self.picker = Some(SessionPicker {
            items: files.into_iter().map(|(_, item)| item).collect(),
            query: String::new(),
            selected: 0,
        });
        Ok(())
    }

    fn system_message(&mut self, role: Role, text: String) {
        self.messages.push(Message { role, text });
    }
    fn notice(&mut self, text: String) {
        self.system_message(Role::Notice, text);
    }
    fn status(&mut self, text: String) {
        self.system_message(Role::Status, text);
    }
    fn success(&mut self, text: String) {
        self.system_message(Role::Success, text);
    }
    fn warning(&mut self, text: String) {
        self.system_message(Role::Warning, text);
    }
    fn error(&mut self, text: String) {
        self.system_message(Role::Error, text);
    }

    fn slash_matches(&self) -> Vec<&'static (&'static str, &'static str)> {
        if !self.input.starts_with('/') || self.input.contains(char::is_whitespace) {
            return Vec::new();
        }
        SLASH_COMMANDS
            .iter()
            .filter(|(command, _)| command.starts_with(&self.input))
            .collect()
    }

    fn reset_slash_selection(&mut self) {
        self.slash_selected = self
            .slash_matches()
            .iter()
            .position(|(command, _)| *command == self.input)
            .unwrap_or(0);
    }

    fn move_slash_selection(&mut self, down: bool) -> bool {
        let count = self.slash_matches().len();
        if count == 0 {
            return false;
        }
        self.slash_selected = if down {
            (self.slash_selected + 1).min(count - 1)
        } else {
            self.slash_selected.saturating_sub(1)
        };
        true
    }

    fn complete_slash_selection(&mut self) -> bool {
        let selected = self
            .slash_matches()
            .get(self.slash_selected)
            .map(|(command, _)| *command);
        if let Some(command) = selected {
            self.input = command.to_owned();
            self.cursor = self.input.len();
            self.reset_slash_selection();
            true
        } else {
            false
        }
    }

    fn provider_key(&mut self, key: KeyCode, sender: &Sender<Command>) -> Result<()> {
        let Some(picker) = self.provider_picker.as_mut() else {
            return Ok(());
        };
        let count = self.config.providers.len();
        let selected = picker.selected;
        let existing = self.config.providers.get(selected);
        if picker.confirming {
            picker.confirming = false;
            if key == KeyCode::Char('y') || key == KeyCode::Char('Y') {
                if let Some(provider) = existing.cloned() {
                    self.provider_picker = None;
                    self.remove_provider(provider, sender)?;
                }
            }
            return Ok(());
        }
        if key == KeyCode::Esc {
            self.provider_picker = None;
            return Ok(());
        }
        if self.busy {
            return Ok(());
        }
        picker.feedback = None;
        match key {
            KeyCode::Up => picker.selected = selected.saturating_sub(1),
            KeyCode::Down => picker.selected = (selected + 1).min(count + 1),
            KeyCode::Home => picker.selected = 0,
            KeyCode::End => picker.selected = count + 1,
            KeyCode::Delete if existing.is_some() => picker.confirming = true,
            KeyCode::Char('r' | 'R') if existing.is_some() => {
                sender.send(Command::RefreshModels(Some(
                    self.config.providers[selected].id.clone(),
                )))?;
                self.busy = true;
                picker.feedback = Some("正在刷新模型列表…".into());
            }
            KeyCode::Enter => {
                self.provider_picker = None;
                if selected == count + 1
                    || existing.is_some_and(|p| p.kind == providers::ProviderKind::Chatgpt)
                {
                    sender.send(Command::ChatgptLogin(existing.map(|p| p.id.clone())))?;
                    self.busy = true;
                    self.notice("正在浏览器中登录 ChatGPT，请完成授权。".into());
                } else {
                    self.provider_form = Some(match existing {
                        Some(p) => ProviderForm {
                            id: p.id.clone(),
                            fields: [
                                p.name.clone(),
                                p.base_url.clone(),
                                p.models.join(", "),
                                String::new(),
                            ],
                            field: 0,
                            editing: true,
                            had_key: p.has_key,
                            clear_key: false,
                            error: None,
                        },
                        None => ProviderForm {
                            id: uuid::Uuid::new_v4().to_string(),
                            fields: [
                                String::new(),
                                "https://api.openai.com/v1".into(),
                                String::new(),
                                String::new(),
                            ],
                            field: 0,
                            editing: false,
                            had_key: false,
                            clear_key: false,
                            error: None,
                        },
                    });
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn remove_provider(&mut self, provider: Provider, sender: &Sender<Command>) -> Result<()> {
        let name = &provider.name;
        let mut updated = self.config.clone();
        updated.providers.retain(|p| p.id != provider.id);
        if updated
            .default
            .as_ref()
            .is_some_and(|s| s.provider_id == provider.id)
        {
            updated.default = None;
        }
        match updated.save() {
            Ok(()) => {
                self.config = updated;
                sender.send(Command::ReloadConfig)?;
                if provider.has_key {
                    let removal = if provider.kind == providers::ProviderKind::Chatgpt {
                        sender.send(Command::DeleteChatgpt(provider.id.clone()))?;
                        Ok(())
                    } else {
                        providers::delete_key(&provider.id)
                    };
                    if let Err(error) = removal {
                        self.warning(format!("服务商已删除，但凭证删除失败: {error:#}"));
                    }
                }
                self.success(format!(
                    "已删除服务商 {name}。已打开的会话需要重新选择模型。"
                ));
            }
            Err(error) => self.error(format!("删除失败: {error:#}")),
        }

        Ok(())
    }

    fn save_provider(&mut self, form: &ProviderForm) -> Result<()> {
        let name = form.fields[0].trim().to_owned();
        if self
            .config
            .providers
            .iter()
            .any(|p| p.name == name && p.id != form.id)
        {
            anyhow::bail!("服务商名称已存在");
        }
        let key = form.fields[3].trim();
        let provider = Provider {
            id: form.id.clone(),
            name,
            base_url: form.fields[1].trim().trim_end_matches('/').into(),
            models: provider_form_models(
                &form.fields[2],
                self.config.providers.iter().find(|p| p.id == form.id),
            ),
            model_labels: self
                .config
                .providers
                .iter()
                .find(|p| {
                    p.id == form.id
                        && p.base_url.trim_end_matches('/')
                            == form.fields[1].trim().trim_end_matches('/')
                })
                .map(|p| p.model_labels.clone())
                .unwrap_or_default(),
            model_context_windows: self
                .config
                .providers
                .iter()
                .find(|p| {
                    p.id == form.id
                        && p.base_url.trim_end_matches('/')
                            == form.fields[1].trim().trim_end_matches('/')
                })
                .map(|p| p.model_context_windows.clone())
                .unwrap_or_default(),
            has_key: !key.is_empty() || (form.had_key && !form.clear_key),
            kind: providers::ProviderKind::Custom,
        };
        providers::validate(&provider)?;
        if !key.is_empty() {
            providers::set_key(&provider.id, key)?;
        }
        let mut config = self.config.clone();
        config.providers.retain(|p| p.id != provider.id);
        config.providers.push(provider);
        config.save()?;
        if form.clear_key && key.is_empty() {
            providers::delete_key(&form.id)?;
        }
        self.config = config;
        Ok(())
    }

    fn refresh_selected_models(&mut self, sender: &Sender<Command>) -> Result<()> {
        if self.busy {
            return Ok(());
        }
        let Some(picker) = &mut self.model_picker else {
            return Ok(());
        };
        let Some(provider) = picker.current_provider(&self.config) else {
            return Ok(());
        };
        sender.send(Command::RefreshModels(Some(provider.id.clone())))?;
        picker.feedback = Some("正在刷新服务商…".into());
        self.busy = true;
        Ok(())
    }

    fn add_custom_model(&mut self, provider_id: &str, raw: &str) -> Result<()> {
        let model = raw.trim();
        if model.is_empty() || model.chars().any(|c| c.is_control() || c == ',') {
            anyhow::bail!("请输入有效的模型 ID（不能包含逗号或控制字符）");
        }
        let _guard = crate::chatgpt::lock("config")?;
        let mut config = Config::load()?;
        let provider = config
            .providers
            .iter_mut()
            .find(|p| p.id == provider_id)
            .ok_or_else(|| anyhow::anyhow!("服务商不存在"))?;
        if provider.kind != providers::ProviderKind::Custom {
            anyhow::bail!("只能为自定义服务商添加模型");
        }
        if provider.models.iter().any(|m| m == model) {
            anyhow::bail!("模型已存在");
        }
        provider.models.push(model.to_owned());
        config.save()?;
        self.config = config;
        if let Some(picker) = &mut self.model_picker {
            if let Some(provider) = self.config.providers.iter().find(|p| p.id == provider_id) {
                picker.items = model_items(provider);
            }
            picker.query.clear();
            picker.selected = picker
                .items
                .iter()
                .position(|(_, s)| s.model == model)
                .unwrap_or(0);
            picker.adding = None;
            picker.feedback = Some("模型已添加".into());
        }
        Ok(())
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
        self.slash_selected = 0;
        if let Some(id) = prompt.strip_prefix("/tasks attach ") {
            match id.trim().parse::<u64>() {
                Ok(id) => {
                    self.task_terminal = Some(TaskTerminal {
                        id,
                        screen: None,
                        error: None,
                        requested: false,
                        last_poll: std::time::Instant::now() - Duration::from_secs(1),
                    })
                }
                Err(_) => self.warning("用法：/tasks attach 任务编号".into()),
            }
            return Ok(false);
        }
        if prompt == "/context" {
            self.context_picker = Some(ContextPicker::new());
            return Ok(false);
        }
        if prompt == "/plan" {
            let text = self
                .plan
                .as_ref()
                .map(format_plan)
                .unwrap_or_else(|| "当前会话没有计划".into());
            self.status(text);
            return Ok(false);
        }
        if prompt == "/copy" {
            if let Some(message) = self
                .messages
                .iter()
                .rev()
                .find(|m| m.role == Role::Assistant && !m.text.is_empty())
            {
                self.copy_selection = Some(CopySelection {
                    text: message.text.clone(),
                    anchor: 0,
                    cursor: 0,
                    scroll: 0,
                    feedback: None,
                });
            } else {
                self.warning("暂无可复制的回复".into());
            }
            return Ok(false);
        }
        if prompt == "/status" {
            self.status_scroll = Some(0);
            return Ok(false);
        }
        self.scroll.offset = 0;
        if prompt == "/help" {
            self.help = true;
        } else if matches!(prompt.as_str(), "/activity" | "/activity all") {
            sender.send(Command::Activity(prompt.ends_with(" all")))?;
            self.busy = true;
        } else if prompt == "/tasks" || prompt.starts_with("/tasks ") {
            sender.send(Command::Task(prompt.to_owned()))?;
            self.busy = true;
        } else if prompt == "/undo" {
            sender.send(Command::Undo)?;
            self.busy = true;
        } else if prompt == "/new" || prompt == "/clear" {
            sender.send(Command::New)?;
            self.plan = None;
            self.context_refs.clear();
            self.work = Default::default();
            self.messages.clear();
            self.context_usage = None;
            self.session_path = None;
            self.session_id = "（新会话，发送消息后创建）".into();
        } else if prompt == "/sessions" || prompt == "/resume" {
            if let Err(error) = self.open_sessions() {
                self.error(format!("读取会话列表失败: {error:#}"));
            }
        } else if prompt == "/session" {
            self.status(format!(
                "会话 ID: {}\n文件: {}",
                self.session_id,
                self.session_path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "尚未保存".into())
            ));
        } else if prompt == "/models" || prompt == "/model" {
            let feedback = match Config::load() {
                Ok(config) => {
                    self.config = config;
                    None
                }
                Err(error) => Some(format!("读取最新配置失败，显示已有列表: {error:#}")),
            };
            self.model_picker = Some(ModelPicker {
                feedback,
                ..Default::default()
            });
        } else if prompt == "/providers" {
            match Config::load() {
                Ok(config) => {
                    self.config = config;
                    self.provider_picker = Some(ProviderPicker::default());
                }
                Err(error) => self.error(format!("读取服务商配置失败: {error:#}")),
            }
        } else if prompt == "/settings" {
            let default = self
                .config
                .default
                .as_ref()
                .and_then(|s| {
                    self.config
                        .resolve(s)
                        .ok()
                        .map(|p| format!("{} / {}", p.name, s.model))
                })
                .unwrap_or_else(|| "未设置（使用环境变量）".into());
            self.status(format!(
                "当前模型: {}\n默认模型: {}\n配置文件: {}\n在 /models 中按 D 设置默认模型",
                self.model,
                default,
                Config::path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            ));
        } else if prompt.starts_with('/') {
            self.warning(format!("未知命令: {prompt}。输入 /help 查看命令。"));
        } else {
            let (mut sent, images) = self.work.draft.expand(&prompt);
            if !self.context_refs.is_empty() {
                let Some(access) = &self.context_access else {
                    self.error("文件访问配置不可用".into());
                    self.input = prompt;
                    self.cursor = self.input.len();
                    return Ok(false);
                };
                for (path, original) in &self.context_refs {
                    let content = match access.read(std::path::Path::new(&self.cwd), path) {
                        Ok(content) if &content == original => content,
                        Ok(_) => {
                            self.error(format!("文件已变化，请重新选择：{path}"));
                            self.input = prompt;
                            self.cursor = self.input.len();
                            return Ok(false);
                        }
                        Err(error) => {
                            self.error(format!("无法读取上下文：{error:#}"));
                            self.input = prompt;
                            self.cursor = self.input.len();
                            return Ok(false);
                        }
                    };
                    sent.push_str(&format!(
                        "\n\nFile: {path}\nJSON-encoded file contents: {}",
                        serde_json::to_string(&content)?
                    ));
                }
            }
            self.work.begin(self.messages.len());
            let display = if self.context_refs.is_empty() {
                prompt.clone()
            } else {
                format!(
                    "{}\n已选上下文：{}",
                    prompt,
                    self.context_refs
                        .iter()
                        .map(|(p, _)| p.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            self.messages.push(Message {
                role: Role::User,
                text: display,
            });
            let (cancel, receiver) = tokio::sync::watch::channel(false);
            if images.is_empty() {
                sender.send(Command::Run(sent, receiver))?;
            } else {
                sender.send(Command::RunImages(sent, images, receiver))?;
            }
            self.work.draft.clear();
            self.context_refs.clear();
            self.cancel_turn = Some(cancel);
            self.busy = true;
        }
        Ok(false)
    }

    fn receive(&mut self, event: UiEvent) {
        match event {
            UiEvent::TerminalScreen(id, result) => {
                if let Some(view) = &mut self.task_terminal {
                    if view.id == id {
                        view.requested = false;
                        match result {
                            Ok(screen) => {
                                view.screen = Some(screen);
                                view.error = None
                            }
                            Err(error) => view.error = Some(error),
                        }
                    }
                }
            }
            UiEvent::TerminalInputError(id, error) => {
                if let Some(view) = &mut self.task_terminal {
                    if view.id == id {
                        view.error = Some(error)
                    }
                }
            }
            UiEvent::ContextResults(id, query, result) => {
                if let Some(p) = &mut self.context_picker {
                    if p.id != id {
                        return;
                    }
                    p.searching = false;
                    if p.query == query {
                        match result {
                            Ok(items) => {
                                p.results = items;
                                p.selected = 0;
                                p.feedback =
                                    "Enter 添加 · Tab 查看已选 · Esc 返回（最多显示 200 项）".into()
                            }
                            Err(e) => p.feedback = format!("搜索失败：{e}"),
                        }
                    }
                }
            }
            UiEvent::ContextSelected(id, result) => {
                if let Some(p) = &mut self.context_picker {
                    if p.id != id {
                        return;
                    }
                    p.adding = false;
                    match result {
                        Ok(items) => {
                            let mut merged = self.context_refs.clone();
                            for (path, text) in items {
                                if !merged.iter().any(|(p, _)| p == &path) {
                                    merged.push((path, text));
                                }
                            }
                            if merged.len() > 20
                                || merged.iter().map(|(_, s)| s.len()).sum::<usize>() > 200_000
                            {
                                p.feedback = "最多选择 20 个文件、共 200 KB".into()
                            } else {
                                self.context_refs = merged;
                                p.feedback = "已添加，可继续选择".into()
                            }
                        }
                        Err(error) => p.feedback = format!("选择失败：{error}"),
                    }
                }
            }
            UiEvent::PlanUpdated(plan) => {
                self.status(format_plan(&plan));
                self.plan = Some(plan);
            }
            UiEvent::ContextCompacting(active) => self.compacting = active,
            UiEvent::LocalResult(result) => {
                self.busy = false;
                match result {
                    Ok(text) => self.status(text),
                    Err(error) => self.error(error),
                }
            }
            UiEvent::Switched(result) => {
                self.busy = false;
                match result {
                    Ok((path, session)) => {
                        self.context_refs.clear();
                        self.plan = session.plan.clone();
                        self.session_id = session.id.to_string();
                        self.cwd = session.cwd.display().to_string();
                        self.session_path = Some(path);
                        self.context_usage = None;
                        self.work = Default::default();
                        self.messages = session_messages(&session);
                        self.scroll = ScrollState::default();
                    }
                    Err(error) => self.error(format!("切换会话失败: {error}")),
                }
            }
            UiEvent::InstructionSources(sources) => self.instruction_sources = sources,
            UiEvent::SessionInfo(id, path) => {
                self.session_id = id;
                self.session_path = path;
            }
            UiEvent::ModelChanged(result) => {
                self.busy = false;
                self.context_usage = None;
                match result {
                    Ok(model) => {
                        self.model = model.clone();
                        self.status(format!("当前模型: {model}"));
                    }
                    Err(error) => self.error(format!("切换模型失败: {error}")),
                }
            }
            UiEvent::ChatgptLink(link) => self.notice(link),
            UiEvent::ChatgptLogin(result) => {
                self.busy = false;
                self.messages.retain(|message| {
                    !(message.role == Role::Notice
                        && (message.text.starts_with("ChatGPT 临时登录（")
                            || message.text == "正在浏览器中登录 ChatGPT，请完成授权。"
                            || message.text == "正在浏览器中重新授权 ChatGPT。"))
                });
                match result {
                    Ok((config, model, warning)) => {
                        self.config = config;
                        if let Some(model) = model {
                            self.model = model.clone();
                            self.success(format!(
                                "ChatGPT 登录成功，当前模型: {model}。输入 /models 可切换。"
                            ));
                        } else if let Some(warning) = warning {
                            self.warning(format!("ChatGPT 授权成功，账号已保存；获取模型列表失败: {warning}\n请检查到 api.openai.com 的网络，恢复后在 /models 中选中 ChatGPT，按 Enter 后再按 Ctrl+R。"));
                        }
                    }
                    Err(error) => self.error(format!("ChatGPT 登录失败: {error}")),
                }
            }
            UiEvent::ModelsRefreshed(result) => {
                self.busy = false;
                self.messages.retain(|message| {
                    !(message.role == Role::Notice && message.text == "正在刷新模型列表…")
                });
                match result {
                    Ok((config, message)) => {
                        self.config = config;
                        if let Some(picker) = &mut self.model_picker {
                            if picker.provider_id.is_none() {
                                return;
                            }
                            let Some(provider) = picker.current_provider(&self.config) else {
                                picker.back(&self.config);
                                return;
                            };
                            let selected = picker
                                .filtered()
                                .get(picker.selected)
                                .map(|(_, selection)| selection.clone());
                            picker.items = model_items(provider);
                            picker.selected = selected
                                .and_then(|wanted| {
                                    picker.filtered().iter().position(|(_, s)| *s == wanted)
                                })
                                .unwrap_or(0);
                            picker.feedback = Some(message);
                            return;
                        }
                        if let Some(picker) = &mut self.provider_picker {
                            picker.selected = picker.selected.min(self.config.providers.len() + 1);
                            picker.feedback = Some(message);
                            return;
                        }
                        self.success(format!(
                            "{message} 手动添加的模型已保留；输入 /models 选择模型。"
                        ));
                    }
                    Err(error) => {
                        if let Some(picker) = &mut self.model_picker {
                            picker.feedback = Some(format!("刷新失败: {error}"));
                            return;
                        }
                        if let Some(picker) = &mut self.provider_picker {
                            picker.feedback = Some(format!("刷新失败: {error}"));
                            return;
                        }
                        self.error(format!("刷新模型失败: {error}"));
                    }
                }
            }
            UiEvent::Success(text) => self.success(text),
            UiEvent::Warning(text) => self.warning(text),
            UiEvent::Error(text) => self.error(text),
            UiEvent::ContextUsage(billing, used, window, fallback, compacted) => {
                self.context_usage = Some((used, window, fallback, billing, compacted))
            }
            UiEvent::Approval(request, reply) => {
                self.approval = Some(ApprovalPrompt {
                    request,
                    reply,
                    selected: 2,
                    scroll: 0,
                });
            }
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
            UiEvent::ToolPreview(text) => self.work.preview = text,
            UiEvent::ToolStart { name, arguments } => {
                self.work.preview.clear();
                self.work.tool_start(self.messages.len());
                self.messages.push(work::call(&name, &arguments))
            }
            UiEvent::ToolEnd { error, output } => {
                self.work.preview.clear();
                if let Some(index) = self
                    .messages
                    .iter()
                    .rposition(|m| m.role == Role::Tool && !m.text.contains('\n'))
                {
                    self.work.tool_finish(index);
                    work::complete(&mut self.messages[index], error, &output);
                }
            }
            UiEvent::Finished(result) => {
                self.compacting = false;
                self.work.finish(&result);
                self.busy = false;
                self.cancel_turn = None;
                self.approval = None;
                match result {
                    Ok(true) => {}
                    Ok(false) => self.notice("已停止当前回复。".into()),
                    Err(error) => self.error(error),
                }
            }
        }
    }
}

fn session_messages(session: &storage::session::Session) -> Vec<Message> {
    let mut messages = Vec::new();
    let mut calls = std::collections::HashMap::new();
    for (index, item) in session.messages.iter().enumerate() {
        for stop in session
            .stops
            .iter()
            .filter(|stop| stop.after_message == index)
        {
            messages.push(stop_message(stop));
        }
        match item {
            domain::Message::User { text } => messages.push(Message {
                role: Role::User,
                text: text.clone(),
            }),
            domain::Message::UserImages { text, images } => messages.push(Message {
                role: Role::User,
                text: format!(
                    "{}{}[{} 张图片]",
                    text,
                    if text.is_empty() { "" } else { "\n" },
                    images.len()
                ),
            }),
            domain::Message::Assistant { content } => {
                for block in content {
                    match block {
                        domain::ContentBlock::Text { text } if !text.is_empty() => {
                            messages.push(Message {
                                role: Role::Assistant,
                                text: text.clone(),
                            })
                        }
                        domain::ContentBlock::ToolCall { call } => {
                            calls.insert(&call.id, messages.len());
                            messages.push(work::call(&call.name, &call.arguments));
                        }
                        _ => {}
                    }
                }
            }
            domain::Message::ToolResult { result } => {
                if let Some(i) = calls.remove(&result.call_id) {
                    let detail = session.tool_details.get(&index);
                    if let Some(detail) = detail {
                        messages[i]
                            .text
                            .push_str(&format!(" · {:.1}s", detail.elapsed_ms as f64 / 1000.0));
                    }
                    let output = detail
                        .and_then(|d| d.output.as_deref())
                        .unwrap_or(&result.output);
                    work::complete(&mut messages[i], result.is_error, output);
                    continue;
                }
                messages.push(Message {
                    role: if result.is_error {
                        Role::ToolError
                    } else {
                        Role::Tool
                    },
                    text: result.output.chars().take(1200).collect(),
                });
            }
            _ => {}
        }
    }
    for stop in session
        .stops
        .iter()
        .filter(|stop| stop.after_message >= session.messages.len())
    {
        messages.push(stop_message(stop));
    }
    let mut pending = Vec::new();
    for item in &session.messages {
        match item {
            domain::Message::Assistant { content } => {
                for block in content {
                    if let domain::ContentBlock::ToolCall { call } = block {
                        pending.push(&call.id)
                    }
                }
            }
            domain::Message::ToolResult { result } => pending.retain(|id| **id != result.call_id),
            _ => {}
        }
    }
    if !pending.is_empty() {
        messages.push(Message {
            role: Role::Warning,
            text: format!("{} 个工具结果未知，可能已生效，未自动重跑。", pending.len()),
        });
    } else if matches!(
        session.messages.last(),
        Some(
            domain::Message::User { .. }
                | domain::Message::UserImages { .. }
                | domain::Message::ToolResult { .. }
        )
    ) && !session
        .stops
        .iter()
        .any(|s| s.after_message == session.messages.len())
    {
        messages.push(Message {
            role: Role::Warning,
            text: "上轮已保存，回复未完成。".into(),
        });
    }
    messages
}

fn stop_message(stop: &storage::session::StopRecord) -> Message {
    use storage::session::StopKind;
    let (role, label) = match stop.kind {
        StopKind::ModelStopped => (Role::Notice, "模型输出已停止"),
        StopKind::ToolStopped => (Role::Notice, "工具执行已停止，后台任务状态请查看详情"),
        StopKind::CleanupFailed => (Role::Warning, "工具清理失败或无法确认"),
        StopKind::ToolResultUnknown => (Role::Warning, "工具结果未知"),
        StopKind::ToolNotExecuted => (Role::Notice, "工具未执行"),
        StopKind::ToolCompleted => (Role::Notice, "工具已完成"),
    };
    Message {
        role,
        text: format!("{label}：{}", stop.detail),
    }
}

// Wheel events only need normal tracking and SGR coordinates. Requesting
// every pointer motion (1003) can leak partial reports into the editor.
#[cfg(not(windows))]
const ENABLE_SCROLL: crossterm::style::Print<&str> =
    crossterm::style::Print("\x1b[?1000h\x1b[?1006h");
#[cfg(windows)]
const ENABLE_SCROLL: crossterm::event::EnableMouseCapture = crossterm::event::EnableMouseCapture;

#[derive(Clone, Copy, Default)]
struct TerminalProfile {
    web_shell: bool,
    msys_gbk: bool,
}

struct Screen {
    terminal: Terminal<TerminalBackend<io::BufWriter<Stdout>>>,
    keyboard_enhanced: bool,
}
impl Screen {
    fn open() -> Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(error) = execute!(
            stdout,
            EnterAlternateScreen,
            crossterm::terminal::Clear(crossterm::terminal::ClearType::All),
            EnableBracketedPaste,
            ENABLE_SCROLL
        ) {
            let _ = execute!(
                stdout,
                DisableMouseCapture,
                DisableBracketedPaste,
                LeaveAlternateScreen
            );
            let _ = disable_raw_mode();
            return Err(error.into());
        }
        match Terminal::new(TerminalBackend::new(io::BufWriter::with_capacity(
            65536, stdout,
        ))) {
            Ok(mut terminal) => {
                let keyboard_enhanced = crossterm::terminal::supports_keyboard_enhancement()
                    .unwrap_or(false)
                    && execute!(
                        terminal.backend_mut(),
                        PushKeyboardEnhancementFlags(
                            KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                                | KeyboardEnhancementFlags::REPORT_ALL_KEYS_AS_ESCAPE_CODES
                        )
                    )
                    .is_ok();
                Ok(Self {
                    terminal,
                    keyboard_enhanced,
                })
            }
            Err(error) => {
                let _ = execute!(
                    io::stdout(),
                    DisableMouseCapture,
                    DisableBracketedPaste,
                    LeaveAlternateScreen
                );
                let _ = disable_raw_mode();
                Err(error.into())
            }
        }
    }
}
impl Drop for Screen {
    fn drop(&mut self) {
        if self.keyboard_enhanced {
            let _ = execute!(self.terminal.backend_mut(), PopKeyboardEnhancementFlags);
        }
        let _ = disable_raw_mode();
        let _ = execute!(
            self.terminal.backend_mut(),
            DisableMouseCapture,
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
    if let Some(error) = agent.selection_error() {
        app.error(format!("会话模型不可用: {error}"));
    }
    let (event_tx, event_rx) = mpsc::channel();
    let (command_tx, command_rx) = mpsc::channel();
    let context_events = event_tx.clone();
    agent.set_ui(event_tx.clone());
    agent.refresh_context();
    let approval_events = event_tx.clone();
    agent.set_approval_handler(Arc::new(move |request| {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let sent = approval_events
            .send(UiEvent::Approval(request, sender))
            .is_ok();
        Box::pin(async move {
            if !sent {
                return runtime::ApprovalDecision::Deny;
            }
            receiver.await.unwrap_or(runtime::ApprovalDecision::Deny)
        })
    }));
    let worker = std::thread::spawn(move || {
        while let Ok(command) = command_rx.recv() {
            let update_sources = matches!(
                &command,
                Command::New | Command::Switch(_) | Command::Run(..) | Command::RunImages(..)
            );
            match command {
                Command::TerminalScreen(id, rows, cols) => {
                    let result = agent
                        .tasks()
                        .screen(id, rows, cols)
                        .map_err(|e| format!("{e:#}"));
                    let _ = event_tx.send(UiEvent::TerminalScreen(id, result));
                }
                Command::TerminalInput(id, text) => {
                    if let Err(error) = runtime.block_on(agent.tasks().input(id, Some(&text))) {
                        let _ =
                            event_tx.send(UiEvent::TerminalInputError(id, format!("{error:#}")));
                    }
                }
                Command::Task(line) => {
                    let mut parts = line.splitn(4, ' ');
                    parts.next();
                    let action = parts.next().unwrap_or("list");
                    let id = parts.next().and_then(|n| n.parse::<u64>().ok());
                    let result = if action == "start" {
                        let command = line.strip_prefix("/tasks start ").unwrap_or("");
                        runtime.block_on(async { agent.start_user_terminal(command) })
                    } else {
                        match (action,id) {
                        ("list",_) => Ok(agent.tasks().list()),
                        ("output",Some(id)) => agent.tasks().output(id),
                        ("stop",Some(id)) => agent.tasks().stop(id),
                        ("input",Some(id)) => { let text=format!("{}\n",parts.next().unwrap_or("")); runtime.block_on(agent.tasks().input(id,Some(&text))) },
                        ("close",Some(id)) => runtime.block_on(agent.tasks().input(id,None)),
                        _ => Err(anyhow::anyhow!("用法: /tasks start 命令、/tasks attach ID、/tasks output ID、/tasks stop ID、/tasks input ID 内容、/tasks close ID")),
                    }
                    };
                    let _ =
                        event_tx.send(UiEvent::LocalResult(result.map_err(|e| format!("{e:#}"))));
                }
                Command::Activity(all) => {
                    let _ = event_tx.send(UiEvent::LocalResult(Ok(crate::activity::report(
                        agent.session(),
                        all,
                    ))));
                }
                Command::Undo => {
                    let _ = event_tx.send(UiEvent::LocalResult(
                        agent.undo().map_err(|e| format!("{e:#}")),
                    ));
                }
                Command::New => {
                    let task_report = runtime.block_on(agent.tasks().shutdown());
                    if task_report != "暂无任务" {
                        let _ = event_tx.send(UiEvent::Warning(task_report));
                    }
                    agent.clear();
                    let _ =
                        event_tx.send(UiEvent::SessionInfo(agent.session().id.to_string(), None));
                }
                Command::Switch(path) => {
                    let task_report = runtime.block_on(agent.tasks().shutdown());
                    if task_report != "暂无任务" {
                        let _ = event_tx.send(UiEvent::Warning(task_report));
                    }
                    let result = agent
                        .switch_session(&path)
                        .map(|()| (path, agent.session().clone()))
                        .map_err(|error| format!("{error:#}"));
                    if event_tx.send(UiEvent::Switched(result)).is_err() {
                        break;
                    }
                    let _ = event_tx.send(UiEvent::ModelChanged(match agent.selection_error() {
                        Some(error) => Err(error.to_owned()),
                        None => Ok(agent.model().to_owned()),
                    }));
                    agent.refresh_context();
                }
                Command::SelectModel(selection) => {
                    let result = agent
                        .reload_config()
                        .and_then(|_| agent.select_model(selection))
                        .map(|_| agent.model().to_owned())
                        .map_err(|e| format!("{e:#}"));
                    let _ = event_tx.send(UiEvent::ModelChanged(result));
                    agent.refresh_context();
                }
                Command::ReloadConfig => {
                    let result = agent
                        .reload_config()
                        .and_then(|_| match agent.selection_error() {
                            Some(error) => Err(anyhow::anyhow!(error.to_owned())),
                            None => Ok(agent.model().to_owned()),
                        })
                        .map_err(|e| format!("{e:#}"));
                    let _ = event_tx.send(UiEvent::ModelChanged(result));
                    agent.refresh_context();
                }
                Command::ChatgptLogin(account_id) => {
                    let result = runtime
                        .block_on(crate::chatgpt::login(account_id, |link| {
                            let _ = event_tx.send(UiEvent::ChatgptLink(link));
                        }))
                        .and_then(|outcome| {
                            agent.reload_config()?;
                            let model = if let Some(selection) = outcome.selection {
                                agent.select_model(selection)?;
                                Some(agent.model().to_owned())
                            } else {
                                None
                            };
                            Ok((agent.config().clone(), model, outcome.warning))
                        })
                        .map_err(|error| format!("{error:#}"));
                    let _ = event_tx.send(UiEvent::ChatgptLogin(result));
                }
                Command::RefreshModels(requested) => {
                    let result = agent
                        .reload_model_catalog()
                        .and_then(|_| agent.catalog_provider_id(requested.as_deref()))
                        .and_then(|id| runtime.block_on(crate::model_catalog::refresh(&id)))
                        .and_then(|(_, message)| {
                            agent.reload_model_catalog()?;
                            Ok((agent.config().clone(), message))
                        })
                        .map_err(|error| format!("{error:#}"));
                    let _ = event_tx.send(UiEvent::ModelsRefreshed(result));
                    agent.refresh_context();
                }
                Command::DeleteChatgpt(id) => {
                    let revoked = runtime.block_on(crate::chatgpt::revoke(&id));
                    let deleted = crate::chatgpt::delete_credentials(&id);
                    let event = match (revoked, deleted) {
                        (Ok(()), Ok(())) => UiEvent::Success("ChatGPT 授权已撤销，本地凭证已删除。".into()),
                        (Err(_), Ok(())) => UiEvent::Warning("本地凭证已删除，但未能确认远程授权已撤销；可在 ChatGPT 设置中断开连接。".into()),
                        (_, Err(error)) => UiEvent::Error(format!("删除本地凭证失败: {error:#}")),
                    };
                    let _ = event_tx.send(event);
                }
                Command::Run(prompt, mut cancel) => {
                    let result = runtime
                        .block_on(agent.turn_cancellable(&prompt, &mut cancel))
                        .map_err(|error| format!("{error:#}"));
                    let _ = event_tx.send(UiEvent::SessionInfo(
                        agent.session().id.to_string(),
                        agent.session_path().map(|p| p.to_owned()),
                    ));
                    if !matches!(result, Ok(true)) {
                        agent.refresh_context();
                    }
                    if event_tx.send(UiEvent::Finished(result)).is_err() {
                        break;
                    }
                }
                Command::RunImages(prompt, images, mut cancel) => {
                    let result = runtime
                        .block_on(agent.turn_with_images(&prompt, images, &mut cancel))
                        .map_err(|error| format!("{error:#}"));
                    let _ = event_tx.send(UiEvent::SessionInfo(
                        agent.session().id.to_string(),
                        agent.session_path().map(|p| p.to_owned()),
                    ));
                    if !matches!(result, Ok(true)) {
                        agent.refresh_context();
                    }
                    if event_tx.send(UiEvent::Finished(result)).is_err() {
                        break;
                    }
                }
            }
            if update_sources {
                let _ = event_tx.send(UiEvent::InstructionSources(agent.instruction_sources()));
            }
        }
        let report = runtime.block_on(agent.tasks().shutdown());
        if report != "暂无任务" {
            eprintln!("{report}");
        }
    });
    #[cfg(windows)]
    let encoding = crate::console_encoding::ConsoleEncoding::utf8();
    let mut screen = Screen::open()?;
    let web_shell = cfg!(target_os = "linux")
        && std::path::Path::new("/run/codex-environment").is_dir()
        && [
            "SSH_CONNECTION",
            "SSH_TTY",
            "WT_SESSION",
            "VSCODE_PID",
            "TMUX",
            "STY",
        ]
        .iter()
        .all(|key| std::env::var_os(key).is_none());
    let profile = TerminalProfile {
        web_shell,
        #[cfg(windows)]
        msys_gbk: encoding.msys_gbk(),
        #[cfg(not(windows))]
        msys_gbk: false,
    };
    if let Some(prompt) = initial {
        app.input = prompt;
        app.cursor = app.input.len();
        app.submit(&command_tx)?;
    }
    let mut dialog_visible = false;
    let mut pending_input = std::collections::VecDeque::new();
    loop {
        for event in event_rx.try_iter().take(128) {
            app.receive(event);
        }
        if let Some(view) = &mut app.task_terminal {
            if !view.requested && view.last_poll.elapsed() >= Duration::from_millis(120) {
                let (cols, rows) = crossterm::terminal::size()?;
                command_tx.send(Command::TerminalScreen(
                    view.id,
                    rows.saturating_sub(2).max(2),
                    cols.saturating_sub(2).max(2),
                ))?;
                view.requested = true;
                view.last_poll = std::time::Instant::now();
            }
        }
        if let (Some(picker), Some(access)) = (&mut app.context_picker, &app.context_access) {
            if !picker.searching
                && picker.last_query.as_ref() != Some(&picker.query)
                && picker.changed.elapsed() >= Duration::from_millis(250)
            {
                picker.searching = true;
                picker.last_query = Some(picker.query.clone());
                picker.feedback = "正在搜索…".into();
                let query = picker.query.clone();
                let id = picker.id;
                let cwd = PathBuf::from(&app.cwd);
                let access = access.clone();
                let sender = context_events.clone();
                std::thread::spawn(move || {
                    let result =
                        crate::context::search(&access, &cwd, &query).map_err(|e| format!("{e:#}"));
                    let _ = sender.send(UiEvent::ContextResults(id, query, result));
                });
            }
        }
        let overlay = app.modal_open() || (app.input.starts_with('/') && !app.input.contains(' '));
        // Invalidate stale terminal cells at the edges of wide glyphs on dismissal.
        let dismissed = dialog_visible && !app.modal_open();
        if dismissed {
            screen.terminal.clear()?;
        }
        dialog_visible = app.modal_open();
        screen
            .terminal
            .backend_mut()
            .set_overlay(overlay || dismissed);
        screen
            .terminal
            .draw(|frame| draw_ui(frame, &mut app, profile))?;
        if pending_input.is_empty() && !event::poll(Duration::from_millis(50))? {
            continue;
        }
        let first = if let Some(event) = pending_input.pop_front() {
            event
        } else {
            event::read()?
        };
        let input = if !app.modal_open() && paste_char(&first).is_some() {
            collect_unbracketed_paste(first, &mut pending_input, |delay| {
                if event::poll(delay)? {
                    Ok(Some(event::read()?))
                } else {
                    Ok(None)
                }
            })?
        } else {
            first
        };
        match input {
            Event::Paste(text) if app.task_terminal.is_some() => {
                let view = app.task_terminal.as_mut().unwrap();
                if text.len() > 16372 {
                    view.error = Some("粘贴内容超过 16 KB".into());
                } else {
                    let text = if view.screen.as_ref().is_some_and(|s| s.bracketed_paste) {
                        format!("\x1b[200~{text}\x1b[201~")
                    } else {
                        text
                    };
                    command_tx.send(Command::TerminalInput(view.id, text))?;
                }
            }
            Event::Paste(_)
                if app.context_picker.is_some()
                    || app.copy_selection.is_some()
                    || app.approval.is_some()
                    || app.status_scroll.is_some()
                    || app.provider_picker.is_some() => {}
            Event::Paste(text) => {
                if let Some(form) = &mut app.provider_form {
                    form.fields[form.field].push_str(&text.replace(['\r', '\n'], ""));
                    continue;
                }
                if let Some(picker) = &mut app.model_picker {
                    let target = picker.adding.as_mut().unwrap_or(&mut picker.query);
                    target.push_str(&text.replace(['\r', '\n'], " "));
                    picker.selected = 0;
                    continue;
                }
                if let Some(picker) = &mut app.picker {
                    picker.query.push_str(&text.replace(['\r', '\n'], " "));
                    picker.selected = 0;
                    continue;
                }
                app.work.selected = None;
                if text.is_empty() {
                    if let Err(error) = paste_clipboard(&mut app, true) {
                        app.error(format!("粘贴失败: {error:#}"));
                    }
                    continue;
                }
                if let Err(error) = app.work.draft.paste(&mut app.input, &mut app.cursor, &text) {
                    app.error(format!("粘贴失败: {error:#}"));
                }
                app.reset_slash_selection();
            }
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                if let Some(view) = &app.task_terminal {
                    if key.modifiers.contains(KeyModifiers::CONTROL)
                        && matches!(key.code, KeyCode::Char(']') | KeyCode::Char('5'))
                    {
                        app.task_terminal = None;
                    } else if let Some(data) = terminal_key(
                        key,
                        view.screen.as_ref().is_some_and(|s| s.application_cursor),
                    ) {
                        command_tx.send(Command::TerminalInput(view.id, data))?;
                    }
                    continue;
                }
                if !app.modal_open() && app.work.selection.active() {
                    if key.code == KeyCode::Esc {
                        app.work.selection.clear();
                        continue;
                    }
                    if (key.modifiers.contains(KeyModifiers::CONTROL)
                        && matches!(key.code, KeyCode::Char('c' | 'C')))
                        || key.code == KeyCode::Enter
                    {
                        let text = app.work.selection.text().to_owned();
                        match crate::clipboard::copy(&text) {
                            Ok(()) => {
                                app.work.selection.clear();
                                app.success("已复制所选内容".into());
                            }
                            Err(error) => app.error(format!("复制失败: {error:#}")),
                        }
                        continue;
                    }
                }
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(key.code, KeyCode::Char('c' | 'C'))
                    && app.stop_turn()
                {
                    app.approval = None;
                    continue;
                }
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(key.code, KeyCode::Char('c' | 'C') | KeyCode::Char('d'))
                {
                    break;
                }
                if let Some(p) = &mut app.context_picker {
                    match key.code {
                        KeyCode::Esc => app.context_picker = None,
                        KeyCode::Tab => {
                            p.show_selected = !p.show_selected;
                            p.selected = 0;
                        }
                        KeyCode::Up => p.selected = p.selected.saturating_sub(1),
                        KeyCode::Down => {
                            let count = if p.show_selected {
                                app.context_refs.len()
                            } else {
                                p.results.len()
                            };
                            p.selected = (p.selected + 1).min(count.saturating_sub(1))
                        }
                        KeyCode::Backspace => {
                            p.query.pop();
                            p.results.clear();
                            p.selected = 0;
                            p.changed = std::time::Instant::now();
                        }
                        KeyCode::Char('x') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            app.context_refs.clear();
                            p.feedback = "已清空所选文件".into();
                        }
                        KeyCode::Enter if p.show_selected => {
                            if p.selected < app.context_refs.len() {
                                app.context_refs.remove(p.selected);
                                p.selected =
                                    p.selected.min(app.context_refs.len().saturating_sub(1));
                                p.feedback = "已移除文件".into();
                            }
                        }
                        KeyCode::Enter if !p.adding => {
                            if let Some((path, is_dir)) = p.results.get(p.selected).cloned() {
                                if !is_dir && app.context_refs.iter().any(|(name, _)| name == &path)
                                {
                                    app.context_refs.retain(|(name, _)| name != &path);
                                    p.feedback = "已移除".into();
                                } else if let Some(access) = app.context_access.clone() {
                                    p.adding = true;
                                    let id = p.id;
                                    p.feedback = "正在检查文件…".into();
                                    let cwd = PathBuf::from(&app.cwd);
                                    let sender = context_events.clone();
                                    std::thread::spawn(move || {
                                        let result =
                                            crate::context::expand(&access, &cwd, &path, is_dir)
                                                .map_err(|e| format!("{e:#}"));
                                        let _ = sender.send(UiEvent::ContextSelected(id, result));
                                    });
                                }
                            }
                        }
                        KeyCode::Char(ch)
                            if !key
                                .modifiers
                                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                        {
                            p.query.push(ch);
                            p.results.clear();
                            p.selected = 0;
                            p.changed = std::time::Instant::now();
                        }
                        _ => {}
                    }
                    continue;
                }
                if let Some(selection) = &mut app.copy_selection {
                    let extend = key.modifiers.contains(KeyModifiers::SHIFT);
                    match key.code {
                        KeyCode::Esc => app.copy_selection = None,
                        KeyCode::Up => selection.move_to(-1, extend),
                        KeyCode::Down => selection.move_to(1, extend),
                        KeyCode::PageUp => selection.move_to(-10, extend),
                        KeyCode::PageDown => selection.move_to(10, extend),
                        KeyCode::Home => selection.move_to(isize::MIN, extend),
                        KeyCode::End => selection.move_to(isize::MAX, extend),
                        KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            selection.anchor = 0;
                            selection.cursor = selection.lines().len() - 1;
                        }
                        KeyCode::Enter => {
                            let text = selection.selected();
                            match crate::clipboard::copy(&text) {
                                Ok(()) => {
                                    app.copy_selection = None;
                                    app.success("已复制所选内容".into());
                                }
                                Err(e) => selection.feedback = Some(format!("复制失败：{e:#}")),
                            }
                        }
                        _ => {}
                    }
                    continue;
                }
                if let Some(approval) = &mut app.approval {
                    let choice = match key.code {
                        KeyCode::Char('1') => Some(runtime::ApprovalDecision::AllowOnce),
                        KeyCode::Char('2') => Some(runtime::ApprovalDecision::AllowSession),
                        KeyCode::Char('3') => Some(runtime::ApprovalDecision::Deny),
                        KeyCode::Char('4') => Some(runtime::ApprovalDecision::TrustSession),
                        KeyCode::Up | KeyCode::Left => {
                            approval.selected = approval.selected.saturating_sub(1);
                            None
                        }
                        KeyCode::Down | KeyCode::Right => {
                            approval.selected = (approval.selected + 1).min(3);
                            None
                        }
                        KeyCode::PageUp => {
                            approval.scroll = approval.scroll.saturating_sub(3);
                            None
                        }
                        KeyCode::PageDown => {
                            approval.scroll = approval.scroll.saturating_add(3);
                            None
                        }
                        KeyCode::Enter => Some(
                            [
                                runtime::ApprovalDecision::AllowOnce,
                                runtime::ApprovalDecision::AllowSession,
                                runtime::ApprovalDecision::Deny,
                                runtime::ApprovalDecision::TrustSession,
                            ][approval.selected],
                        ),
                        KeyCode::Esc => {
                            app.stop_turn();
                            app.approval = None;
                            continue;
                        }
                        _ => None,
                    };
                    if let Some(choice) = choice {
                        let size = screen.terminal.size()?;
                        if choice != runtime::ApprovalDecision::Deny
                            && (size.width < 44 || size.height < 10)
                        {
                            continue;
                        }
                        if let Some(prompt) = app.approval.take() {
                            if prompt.reply.send(choice).is_ok()
                                && choice == runtime::ApprovalDecision::TrustSession
                            {
                                app.notice("已完全信任本会话，命令和文件修改将自动执行。新建或切换会话后恢复询问。".into());
                            }
                        }
                    }
                    continue;
                }
                if app.status_scroll.is_some() {
                    app.status_key(key.code);
                    continue;
                }
                if app.help {
                    if matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('?')) {
                        app.help = false;
                    }
                    continue;
                }
                if app.provider_picker.is_some() {
                    app.provider_key(key.code, &command_tx)?;
                    continue;
                }
                if let Some(form) = &mut app.provider_form {
                    match key.code {
                        KeyCode::Esc => {
                            let selected = app
                                .config
                                .providers
                                .iter()
                                .position(|p| p.id == form.id)
                                .unwrap_or(app.config.providers.len());
                            app.provider_form = None;
                            app.provider_picker = Some(ProviderPicker {
                                selected,
                                ..Default::default()
                            });
                        }
                        KeyCode::BackTab | KeyCode::Up => form.field = form.field.saturating_sub(1),
                        KeyCode::Tab | KeyCode::Down => form.field = (form.field + 1).min(3),
                        KeyCode::Backspace => {
                            form.fields[form.field].pop();
                        }
                        KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            form.fields[form.field].clear()
                        }
                        KeyCode::Char('k')
                            if key.modifiers.contains(KeyModifiers::CONTROL) && form.field == 3 =>
                        {
                            form.fields[3].clear();
                            form.clear_key = true;
                        }
                        KeyCode::Char(ch)
                            if !key
                                .modifiers
                                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                        {
                            form.fields[form.field].push(ch)
                        }
                        KeyCode::Enter if form.field < 3 => form.field += 1,
                        KeyCode::Enter => {
                            let mut form = app.provider_form.take().unwrap();
                            match app.save_provider(&form) {
                                Ok(()) => {
                                    let discover =
                                        !form.fields[2].split(',').any(|m| !m.trim().is_empty());
                                    if discover {
                                        app.success(
                                            "服务商已保存；也可以稍后手动添加模型。".into(),
                                        );
                                        app.notice("正在刷新模型列表…".into());
                                        app.busy = true;
                                        command_tx
                                            .send(Command::RefreshModels(Some(form.id.clone())))?;
                                    } else {
                                        app.success("服务商已保存。输入 /models 选择模型。".into());
                                        command_tx.send(Command::ReloadConfig)?;
                                    }
                                }
                                Err(error) => {
                                    form.error = Some(format!("保存失败: {error:#}"));
                                    app.provider_form = Some(form);
                                }
                            }
                        }
                        _ => {}
                    }
                    continue;
                }
                if let Some(picker) = app.model_picker.as_mut().filter(|p| p.adding.is_some()) {
                    match key.code {
                        KeyCode::Esc => {
                            picker.adding = None;
                            picker.feedback = None;
                        }
                        KeyCode::Backspace => {
                            picker.adding.as_mut().unwrap().pop();
                        }
                        KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            picker.adding.as_mut().unwrap().clear()
                        }
                        KeyCode::Char(ch)
                            if !key
                                .modifiers
                                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                        {
                            picker.adding.as_mut().unwrap().push(ch)
                        }
                        KeyCode::Enter => {
                            let provider = picker.provider_id.clone().unwrap_or_default();
                            let model = picker.adding.clone().unwrap_or_default();
                            match app.add_custom_model(&provider, &model) {
                                Ok(()) => {
                                    command_tx.send(Command::ReloadConfig)?;
                                }
                                Err(error) => {
                                    if let Some(p) = &mut app.model_picker {
                                        p.feedback = Some(format!("添加失败: {error:#}"));
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                    continue;
                }
                if app.model_picker.is_some()
                    && matches!(key.code, KeyCode::Char('r' | 'R'))
                    && key.modifiers.contains(KeyModifiers::CONTROL)
                {
                    app.refresh_selected_models(&command_tx)?;
                    continue;
                }
                if let Some(picker) = &mut app.model_picker {
                    match key.code {
                        KeyCode::Char('n' | 'N')
                            if key.modifiers.contains(KeyModifiers::CONTROL)
                                && !app.busy
                                && picker
                                    .current_provider(&app.config)
                                    .is_some_and(|p| p.kind == providers::ProviderKind::Custom) =>
                        {
                            picker.adding = Some(String::new());
                            picker.feedback = None;
                        }
                        KeyCode::Esc if picker.provider_id.is_some() => picker.back(&app.config),
                        KeyCode::Esc => app.model_picker = None,
                        KeyCode::Enter if picker.provider_id.is_none() && !app.busy => {
                            picker.enter_provider(&app.config)
                        }
                        KeyCode::Down if picker.provider_id.is_none() => {
                            picker.selected = (picker.selected + 1)
                                .min(picker.providers(&app.config).len().saturating_sub(1))
                        }
                        KeyCode::Up => picker.selected = picker.selected.saturating_sub(1),
                        KeyCode::Down => {
                            picker.selected =
                                (picker.selected + 1).min(picker.filtered().len().saturating_sub(1))
                        }
                        KeyCode::Backspace => {
                            picker.query.pop();
                            picker.selected = 0;
                        }
                        KeyCode::Char('D') if !app.busy && picker.provider_id.is_some() => {
                            let selection = picker
                                .filtered()
                                .get(picker.selected)
                                .map(|item| item.1.clone());
                            if let Some(selection) = selection {
                                let result = (|| -> Result<Config> {
                                    let _guard = crate::chatgpt::lock("config")?;
                                    let mut config = Config::load()?;
                                    if !config
                                        .resolve(&selection)?
                                        .models
                                        .contains(&selection.model)
                                    {
                                        anyhow::bail!("模型列表已更改，请重新选择");
                                    }
                                    config.default = Some(selection);
                                    config.save()?;
                                    Ok(config)
                                })();
                                match result {
                                    Ok(config) => {
                                        app.config = config;
                                        app.success("已设置新会话的默认模型。".into());
                                    }
                                    Err(error) => app.error(format!("保存默认模型失败: {error:#}")),
                                }
                            }
                        }
                        KeyCode::Char(ch)
                            if !key
                                .modifiers
                                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                        {
                            picker.query.push(ch);
                            picker.selected = 0;
                        }
                        KeyCode::Enter if !app.busy => {
                            let selection = picker
                                .filtered()
                                .get(picker.selected)
                                .map(|item| item.1.clone());
                            if let Some(selection) = selection {
                                command_tx.send(Command::SelectModel(selection))?;
                                app.busy = true;
                                app.model_picker = None;
                            }
                        }
                        _ => {}
                    }
                    continue;
                }
                if let Some(picker) = &mut app.picker {
                    match key.code {
                        KeyCode::Esc => app.picker = None,
                        KeyCode::Up => picker.selected = picker.selected.saturating_sub(1),
                        KeyCode::Down => {
                            picker.selected =
                                (picker.selected + 1).min(picker.filtered().len().saturating_sub(1))
                        }
                        KeyCode::Backspace => {
                            picker.query.pop();
                            picker.selected = 0;
                        }
                        KeyCode::Char(ch)
                            if !key
                                .modifiers
                                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                        {
                            picker.query.push(ch);
                            picker.selected = 0;
                        }
                        KeyCode::Enter => {
                            let path = picker
                                .filtered()
                                .get(picker.selected)
                                .map(|item| item.path.clone());
                            if let Some(path) = path {
                                command_tx.send(Command::Switch(path))?;
                                app.busy = true;
                                app.picker = None;
                            }
                        }
                        _ => {}
                    }
                    continue;
                }
                if key.code == KeyCode::Esc && app.stop_turn() {
                    continue;
                }
                if app
                    .work
                    .key(key, &app.messages, &mut app.scroll, app.input.is_empty())
                {
                    continue;
                }
                if key.code == KeyCode::Esc && app.input.is_empty() {
                    app.scroll.offset = 0;
                    continue;
                }
                match key.code {
                    KeyCode::Tab => {
                        app.complete_slash_selection();
                    }
                    KeyCode::Up => {
                        app.move_slash_selection(false);
                    }
                    KeyCode::Down => {
                        app.move_slash_selection(true);
                    }
                    KeyCode::Esc if !app.input.is_empty() => {
                        app.input.clear();
                        app.work.draft.clear();
                        app.cursor = 0;
                        app.reset_slash_selection();
                    }
                    _ if is_newline_key(key) => {
                        app.input.insert(app.cursor, '\n');
                        app.cursor += 1;
                        app.reset_slash_selection();
                    }
                    KeyCode::Char('v')
                        if key
                            .modifiers
                            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                    {
                        if let Err(error) = paste_clipboard(&mut app, false) {
                            app.error(format!("粘贴失败: {error:#}"));
                        }
                    }
                    KeyCode::Enter => {
                        app.complete_slash_selection();
                        if app.submit(&command_tx)? {
                            break;
                        }
                    }
                    KeyCode::Char('@')
                        if app.input[..app.cursor]
                            .chars()
                            .last()
                            .is_none_or(char::is_whitespace) =>
                    {
                        app.context_picker = Some(ContextPicker::new());
                    }
                    KeyCode::Char(ch)
                        if !key
                            .modifiers
                            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                    {
                        app.input.insert(app.cursor, ch);
                        app.cursor += ch.len_utf8();
                        app.reset_slash_selection();
                    }
                    KeyCode::Backspace
                        if app
                            .work
                            .draft
                            .delete_atom(&mut app.input, &mut app.cursor, true) => {}
                    KeyCode::Delete
                        if app
                            .work
                            .draft
                            .delete_atom(&mut app.input, &mut app.cursor, false) => {}
                    KeyCode::Backspace if app.cursor > 0 => {
                        let prev = app.input[..app.cursor]
                            .char_indices()
                            .next_back()
                            .unwrap()
                            .0;
                        app.input.drain(prev..app.cursor);
                        app.cursor = prev;
                        app.reset_slash_selection();
                    }
                    KeyCode::Delete if app.cursor < app.input.len() => {
                        let end =
                            app.cursor + app.input[app.cursor..].chars().next().unwrap().len_utf8();
                        app.input.drain(app.cursor..end);
                        app.reset_slash_selection();
                    }
                    KeyCode::Left
                        if app.work.draft.move_atom(&app.input, &mut app.cursor, true) => {}
                    KeyCode::Right
                        if app.work.draft.move_atom(&app.input, &mut app.cursor, false) => {}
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
                    KeyCode::PageUp => app.scroll.up(10),
                    KeyCode::PageDown => app.scroll.down(10),
                    _ => {}
                }
            }
            Event::Mouse(mouse) => dispatch_mouse(&mut app, mouse),
            _ => {}
        }
    }
    app.stop_turn();
    drop(app);
    drop(command_tx);
    drop(event_rx);
    drop(screen);
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("任务清理线程异常退出"))?;
    Ok(())
}

fn terminal_key(key: KeyEvent, application_cursor: bool) -> Option<String> {
    let modifiers = key.modifiers;
    let modifier = 1
        + u8::from(modifiers.contains(KeyModifiers::SHIFT))
        + 2 * u8::from(modifiers.contains(KeyModifiers::ALT))
        + 4 * u8::from(modifiers.contains(KeyModifiers::CONTROL));
    let arrow = match key.code {
        KeyCode::Up => Some('A'),
        KeyCode::Down => Some('B'),
        KeyCode::Right => Some('C'),
        KeyCode::Left => Some('D'),
        KeyCode::Home => Some('H'),
        KeyCode::End => Some('F'),
        _ => None,
    };
    if let Some(ch) = arrow {
        return Some(if modifier > 1 {
            format!("\x1b[1;{modifier}{ch}")
        } else if application_cursor {
            format!("\x1bO{ch}")
        } else {
            format!("\x1b[{ch}")
        });
    }
    let mut value = match key.code {
        KeyCode::Char(ch)
            if modifiers.contains(KeyModifiers::CONTROL) && ch.is_ascii_alphabetic() =>
        {
            ((ch.to_ascii_lowercase() as u8 - b'a' + 1) as char).to_string()
        }
        KeyCode::Char(' ' | '@') if modifiers.contains(KeyModifiers::CONTROL) => "\0".into(),
        KeyCode::Char(ch) => ch.to_string(),
        KeyCode::Enter => "\r".into(),
        KeyCode::Tab => "\t".into(),
        KeyCode::BackTab => "\x1b[Z".into(),
        KeyCode::Backspace => "\x7f".into(),
        KeyCode::Esc => "\x1b".into(),
        KeyCode::Delete => "\x1b[3~".into(),
        KeyCode::Insert => "\x1b[2~".into(),
        KeyCode::PageUp => "\x1b[5~".into(),
        KeyCode::PageDown => "\x1b[6~".into(),
        KeyCode::F(n @ 1..=4) => format!("\x1bO{}", (b'P' + n - 1) as char),
        KeyCode::F(n @ 5..=12) => format!(
            "\x1b[{}~",
            [15, 17, 18, 19, 20, 21, 23, 24][(n - 5) as usize]
        ),
        _ => return None,
    };
    if modifiers.contains(KeyModifiers::ALT) {
        value.insert(0, '\x1b');
    }
    Some(value)
}

fn plain_paste_char(event: &Event) -> Option<char> {
    if let Event::Key(key) = event {
        if key.kind != KeyEventKind::Release
            && !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
        {
            if let KeyCode::Char(ch) = key.code {
                return Some(ch);
            }
        }
    }
    None
}

fn paste_char(event: &Event) -> Option<char> {
    if matches!(event, Event::Key(k) if k.kind != KeyEventKind::Release && k.code == KeyCode::Char('j') && k.modifiers == KeyModifiers::CONTROL)
    {
        return Some('\n');
    }
    if let Event::Key(key) = event {
        if key.kind != KeyEventKind::Release && key.modifiers.is_empty() {
            match key.code {
                KeyCode::Enter => return Some('\n'),
                KeyCode::Tab => return Some('\t'),
                _ => {}
            }
        }
    }
    plain_paste_char(event)
}

// Classify before dispatching any key. A release or mouse move between
// characters must not split the paste into executable lines.
fn collect_unbracketed_paste(
    first: Event,
    pending: &mut std::collections::VecDeque<Event>,
    mut read: impl FnMut(Duration) -> Result<Option<Event>>,
) -> Result<Event> {
    let mut text = String::from(paste_char(&first).unwrap());
    let mut burst = false;
    loop {
        let wait = Duration::from_millis(if burst { 60 } else { 12 });
        let Some(next) = read(wait)? else { break };
        match &next {
            Event::Key(k) if k.kind == KeyEventKind::Release => continue,
            Event::Mouse(m) if m.kind == MouseEventKind::Moved => continue,
            Event::Key(k)
                if k.code == KeyCode::Esc
                    || (k.modifiers.contains(KeyModifiers::CONTROL)
                        && matches!(k.code, KeyCode::Char('c' | 'C'))) =>
            {
                return Ok(next)
            }
            _ => {}
        }
        if let Some(ch) = paste_char(&next) {
            burst = true;
            // Drain oversized pastes as one rejected event, never replay the tail.
            if text.len() <= paste::MAX_PASTE_BYTES {
                text.push(ch);
            }
        } else {
            pending.push_back(next);
            break;
        }
    }
    Ok(if burst { Event::Paste(text) } else { first })
}

fn is_newline_key(key: KeyEvent) -> bool {
    (key.code == KeyCode::Enter
        && key
            .modifiers
            .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT))
        || (key.code == KeyCode::Char('j') && key.modifiers == KeyModifiers::CONTROL)
}

fn paste_clipboard(app: &mut App, image_only: bool) -> Result<()> {
    let images = paste::clipboard_images()?;
    if !images.is_empty() {
        app.work
            .draft
            .images(&mut app.input, &mut app.cursor, images)?;
    } else if !image_only {
        let text = paste::clipboard_text()?;
        app.work
            .draft
            .paste(&mut app.input, &mut app.cursor, &text)?;
    }
    app.reset_slash_selection();
    Ok(())
}

fn dispatch_mouse(app: &mut App, mouse: crossterm::event::MouseEvent) {
    if let Some(p) = &mut app.context_picker {
        let count = if p.show_selected {
            app.context_refs.len()
        } else {
            p.results.len()
        };
        match mouse.kind {
            MouseEventKind::ScrollUp => p.selected = p.selected.saturating_sub(3),
            MouseEventKind::ScrollDown => {
                p.selected = p.selected.saturating_add(3).min(count.saturating_sub(1))
            }
            _ => {}
        }
        return;
    }
    if let Some(selection) = &mut app.copy_selection {
        match mouse.kind {
            MouseEventKind::ScrollUp => {
                selection.move_to(-3, mouse.modifiers.contains(KeyModifiers::SHIFT))
            }
            MouseEventKind::ScrollDown => {
                selection.move_to(3, mouse.modifiers.contains(KeyModifiers::SHIFT))
            }
            _ => {}
        }
        return;
    }
    if let Some(offset) = &mut app.status_scroll {
        match mouse.kind {
            MouseEventKind::ScrollUp => *offset = offset.saturating_sub(3),
            MouseEventKind::ScrollDown => *offset = offset.saturating_add(3),
            _ => {}
        }
        return;
    }
    if app.modal_open() {
        return;
    }
    if mouse.kind == MouseEventKind::Down(crossterm::event::MouseButton::Right)
        && mouse.modifiers.is_empty()
        && !app.work.selection.active()
        && app.work.editor.contains((mouse.column, mouse.row).into())
    {
        let result = paste_clipboard(app, false);
        if let Err(error) = result {
            app.error(format!("粘贴失败: {error:#}"));
        }
        app.reset_slash_selection();
        return;
    }
    use crossterm::event::MouseButton::Left;
    match mouse.kind {
        MouseEventKind::Down(Left)
            if mouse.modifiers.is_empty() && app.slash_matches().is_empty() =>
        {
            app.work.selection.down(mouse.column, mouse.row);
        }
        MouseEventKind::Drag(Left) => app.work.selection.drag(mouse.column, mouse.row),
        MouseEventKind::Up(Left) => {
            if app.work.selection.up(mouse.column, mouse.row) == Some(false) {
                app.work.click(mouse.column, mouse.row);
            }
        }
        _ => handle_mouse(app, mouse.kind),
    }
}

fn handle_mouse(app: &mut App, kind: MouseEventKind) {
    match kind {
        MouseEventKind::ScrollUp => app.scroll.up(3),
        MouseEventKind::ScrollDown => app.scroll.down(3),
        _ => {}
    }
}

// Normalize only display text. Preserve the original transcript and tool results.
fn display_text(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.chars().any(|c| c.is_control() && c != '\n') {
        return text.into();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' if chars.peek() == Some(&'\n') => {}
            '\r' | '\n' => out.push('\n'),
            '\t' => out.push_str("    "),
            c if c.is_control() => out.push('�'),
            c => out.push(c),
        }
    }
    out.into()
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

// Footer details are available through /status; this row adapts to terminal width.
fn format_plan(plan: &domain::Plan) -> String {
    let mut lines = vec!["任务计划（模型更新，完成情况需结合执行记录核实）".to_owned()];
    for (i, step) in plan.steps.iter().enumerate() {
        let status = match step.status {
            domain::StepStatus::Pending => "待处理",
            domain::StepStatus::InProgress => "进行中",
            domain::StepStatus::Completed => "已完成",
            domain::StepStatus::Blocked => "受阻",
            domain::StepStatus::Cancelled => "已取消",
        };
        let reason = step
            .reason
            .as_ref()
            .map(|s| format!(" · {s}"))
            .unwrap_or_default();
        lines.push(format!("{}. [{status}] {}{reason}", i + 1, step.text));
    }
    lines.join("\n")
}

fn format_totals(label: &str, t: domain::Totals) -> String {
    if t.requests == 0 {
        return format!("{label} · 暂无记录");
    }
    let count = |n: Option<u64>| n.map_or_else(|| "未知".into(), |n| n.to_string());
    let total = t.input.zip(t.output).and_then(|(i, o)| i.checked_add(o));
    let rate = match (t.cached, t.input) {
        (Some(hit), Some(input)) if input > 0 && hit <= input => {
            format!("{:.1}%", hit as f64 * 100.0 / input as f64)
        }
        _ => "未知".to_owned(),
    };
    let cost = match t.nano_usd {
        None => "未知".to_owned(),
        Some(n) => {
            let source = if t.estimated {
                "估算"
            } else {
                "供应商返回"
            };
            let usd = format!("{:.9}", n as f64 / 1e9);
            format!(
                "{} USD（{source}）",
                usd.trim_end_matches('0').trim_end_matches('.')
            )
        }
    };
    format!(
        "{label} · {} 次请求\n输入 {} · 输出 {} · 合计 {}\n缓存命中 {} · 命中率 {rate} · 费用 {cost}",
        t.requests,
        count(t.input),
        count(t.output),
        count(total),
        count(t.cached)
    )
}

fn compact_tokens(value: usize) -> String {
    match value {
        0..=999 => value.to_string(),
        1000..=9999 => format!("{:.1}k", value as f64 / 1000.0),
        10_000..=999_999 => format!("{:.0}k", value as f64 / 1000.0),
        _ => format!("{:.1}M", value as f64 / 1_000_000.0),
    }
}

fn clip_columns(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    if width <= 3 {
        return ".".repeat(width);
    }
    let mut result = String::new();
    let mut used = 0;
    for grapheme in text.graphemes(true) {
        let n = grapheme.width();
        if used + n > width - 3 {
            break;
        }
        result.push_str(grapheme);
        used += n;
    }
    result.push_str("...");
    result
}

fn footer_line(app: &App, width: usize, accent: Color, muted: Color) -> Line<'static> {
    if width == 0 {
        return Line::default();
    }
    if app.work.selection.active() {
        return Line::styled(
            clip_columns("Ctrl+C / Enter 复制 · Esc 取消", width),
            Style::default().fg(accent),
        );
    }
    if app.work.selected.is_some() {
        return Line::styled(
            clip_columns(
                if app.cancel_turn.is_some() {
                    " ↑↓ 选择 · Enter 展开/收起 · Ctrl+O 返回 · Esc 停止"
                } else {
                    " ↑↓ 选择 · Enter 展开/收起 · Esc 回到底部"
                },
                width,
            ),
            Style::default().fg(accent),
        );
    }
    let context = match app.context_usage {
        Some((used, window, _, _, _)) => {
            let limit = window
                .filter(|&n| n > 0)
                .map(|n| {
                    format!(
                        "/{} ({:.0}%)",
                        compact_tokens(n),
                        used as f64 * 100.0 / n as f64
                    )
                })
                .unwrap_or_default();
            format!("{}{limit}", compact_tokens(used))
        }
        None => "--".into(),
    };
    let context = if width >= 40 {
        format!("上下文 {context}")
    } else {
        context
    };
    let hint = if app.busy && app.cancel_turn.is_some() {
        "Esc 停止"
    } else if app.scroll.offset > 0 {
        "Esc 回到底部"
    } else {
        ""
    };
    let show_hint = !hint.is_empty()
        && ((app.busy && app.cancel_turn.is_some() && width >= hint.width() + 4)
            || width >= context.width() + hint.width() + 12);
    let hint_width = if show_hint { hint.width() + 3 } else { 0 };
    let content_width = width.saturating_sub(hint_width);
    let context = clip_columns(&context, content_width);
    let remaining = content_width.saturating_sub(context.width());
    let model = app
        .model
        .rsplit_once(" / ")
        .map_or(app.model.as_str(), |(_, model)| model);
    let model = model
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>();
    let model_width = remaining.saturating_sub(3);
    let mut spans = vec![Span::styled(context, Style::default().fg(muted))];
    if model_width > 3 && !model.is_empty() {
        spans.push(Span::styled(" · ", Style::default().fg(muted)));
        spans.push(Span::styled(
            clip_columns(&model, model_width),
            Style::default().fg(accent),
        ));
    }
    if show_hint {
        spans.push(Span::styled(" · ", Style::default().fg(muted)));
        spans.push(Span::styled(hint.to_owned(), Style::default().fg(muted)));
    }
    Line::from(spans)
}

#[cfg(test)]
fn draw(frame: &mut Frame, app: &mut App) {
    draw_ui(frame, app, TerminalProfile::default());
}

fn draw_ui(frame: &mut Frame, app: &mut App, profile: TerminalProfile) {
    let TerminalProfile {
        web_shell,
        msys_gbk,
    } = profile;
    // Only substitute UI decorations missing from CP936. Keep message
    // text, editable input and the representable rounded border intact.
    let marker = if msys_gbk { ">" } else { "›" };
    let popup_fg = Color::Rgb(230, 234, 235);
    let popup_bg = Color::Rgb(30, 34, 36);
    let area = frame.area();
    let home = app.messages.is_empty() && !app.busy;
    let input_width = if home { area.width.min(76) } else { area.width }
        .saturating_sub(6)
        .max(1) as usize;
    let input_lines = wrapped(&display_text(&app.input), input_width);
    let input_height = (input_lines.len() as u16 + 2)
        .clamp(3, 7)
        .min(area.height.saturating_sub(3));
    let layout: [Rect; 4] = if home {
        let width = area.width.min(76);
        let x = area.x + area.width.saturating_sub(width) / 2;
        let available = area.height.saturating_sub(1);
        let input_height = input_height.min(available);
        let gap = u16::from(available > input_height + 2);
        let logo_height = 8.min(available.saturating_sub(input_height + gap));
        let group_height = logo_height + gap + input_height;
        let top = area.y + available.saturating_sub(group_height) / 2;
        [
            Rect::new(area.x, area.y, 0, 0),
            Rect::new(x, top, width, logo_height),
            Rect::new(x, top + logo_height + gap, width, input_height),
            Rect::new(area.x, area.y + available, area.width, area.height.min(1)),
        ]
    } else {
        let chunks = Layout::vertical([
            Constraint::Length(2),
            Constraint::Min(1),
            Constraint::Length(input_height),
            Constraint::Length(1),
        ])
        .split(area);
        [chunks[0], chunks[1], chunks[2], chunks[3]]
    };
    let accent = Color::Rgb(104, 185, 165);
    let muted = Color::Rgb(130, 140, 145);
    let title = Line::from(vec![
        Span::styled(
            if msys_gbk { " * ASTER " } else { " ✳ ASTER " },
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        ),
        Span::styled("  /  对话", Style::default().fg(muted)),
        Span::raw("   "),
        Span::styled(&app.cwd, Style::default().fg(muted)),
    ]);
    if !home {
        frame.render_widget(
            Paragraph::new(title).block(
                Block::default()
                    .borders(Borders::BOTTOM)
                    .border_style(Style::default().fg(Color::DarkGray)),
            ),
            layout[0],
        );
    }
    let width = layout[1].width.saturating_sub(4).max(1) as usize;
    let mut lines = crate::transcript::Transcript::default();
    let focus = app
        .work
        .render(&app.messages, width, &mut lines, |lines, message| {
            if message.role == Role::User {
                lines.push(Line::default());
                for (n, line) in wrapped(&display_text(&message.text), width)
                    .into_iter()
                    .enumerate()
                {
                    lines.push(Line::styled(
                        format!("{} {line}", if n == 0 { "›" } else { " " }),
                        Style::default().fg(accent).add_modifier(Modifier::BOLD),
                    ));
                }
                return;
            }

            let (label, color) = match message.role {
                Role::User => unreachable!("user messages are rendered above"),
                Role::Assistant => (if msys_gbk { "*  Aster" } else { "✳  Aster" }, Color::Cyan),
                Role::Tool => ("◇  工具", Color::Yellow),
                Role::ToolError => ("×  工具失败", Color::Rgb(205, 65, 65)),
                Role::Notice => ("·  信息", Color::Rgb(52, 121, 166)),
                Role::Status => ("◇  状态", Color::Rgb(52, 121, 166)),
                Role::Success => (
                    if msys_gbk { "+  完成" } else { "✓  完成" },
                    Color::Rgb(35, 132, 97),
                ),
                Role::Warning => ("!  注意", Color::Rgb(160, 101, 0)),
                Role::Error => ("×  错误", Color::Rgb(205, 65, 65)),
            };
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!("  {label}"),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            )));
            let display = display_text(&message.text);
            if message.role == Role::Assistant {
                lines.extend(crate::markdown::sections(&display, width));
            } else {
                for line in wrapped(&display, width) {
                    lines.push(Line::from(Span::styled(
                        format!("  {line}"),
                        match message.role {
                            Role::Tool => Style::default().fg(muted),
                            Role::ToolError | Role::Error => {
                                Style::default().fg(Color::Rgb(205, 65, 65))
                            }
                            _ => Style::default(),
                        },
                    )));
                }
            }
        });
    if app.busy {
        let star = if msys_gbk { "*" } else { "✳" };
        let hint = if app.cancel_turn.is_some() {
            "  ·  Esc 停止"
        } else {
            ""
        };
        lines.push(Line::styled(
            format!(
                "  {star} {}{hint}",
                if app.compacting {
                    "正在压缩上下文…"
                } else {
                    "正在处理…"
                }
            ),
            Style::default().fg(accent),
        ));
    }
    let visible = layout[1].height as usize;
    app.scroll.update(lines.len(), visible, width);
    if let Some(start) = app.work.anchored_start() {
        app.scroll.offset = app.scroll.max.saturating_sub(start);
    }
    if let Some(row) = focus {
        app.scroll.offset = app.scroll.max.saturating_sub(row.saturating_sub(1));
    }
    let start = lines
        .len()
        .saturating_sub(visible)
        .saturating_sub(app.scroll.offset);
    if home {
        let detailed_logo = layout[1].width >= 48 && layout[1].height >= 7;
        let logo = if detailed_logo {
            vec![
                r"      ___   _____ ______ ______ ____  ",
                r"     /   | / ___//_  __// ____// __ \ ",
                r"    / /| | \__ \  / /  / __/  / /_/ / ",
                r"   / ___ |___/ / / /  / /___ / _, _/  ",
                r"  /_/  |_/____/ /_/  /_____//_/ |_|   ",
                if msys_gbk {
                    "   ▓▓   ▓▓▓▓▓  ▓▓▓  ▓▓▓▓▓  ▓▓  ▓▓  "
                } else {
                    "   ░░   ░░░░░  ░░░  ░░░░░  ░░  ░░  "
                },
                "",
                "你的本地编程助手",
            ]
        } else {
            vec!["Aster", "", "描述任务，或输入 / 查看命令"]
        };
        let logo_width = logo.iter().map(|line| line.width()).max().unwrap_or(0);
        let logo = logo
            .into_iter()
            .enumerate()
            .map(|(index, line)| {
                Line::styled(
                    if detailed_logo && index < 6 {
                        format!("{line:<logo_width$}")
                    } else {
                        line.to_owned()
                    },
                    if detailed_logo && index == 5 {
                        Style::default().fg(Color::Rgb(48, 95, 84))
                    } else if index < 7 {
                        Style::default().fg(accent).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(muted)
                    },
                )
            })
            .collect::<Vec<_>>();
        frame.render_widget(Paragraph::new(logo).alignment(Alignment::Center), layout[1]);
    } else {
        app.work.viewport(layout[1], start);
        lines.draw(layout[1], start, frame.buffer_mut());
        app.work
            .selection
            .render(&lines, layout[1], start, frame.buffer_mut());
    }
    let editor = layout[2];
    app.work.editor = editor;
    let title = if app.busy {
        " 消息 · 正在处理 ".to_owned()
    } else if !app.context_refs.is_empty() {
        format!(" 消息 · 已选 {} 个文件 ", app.context_refs.len())
    } else {
        " 消息 ".to_owned()
    };
    let input_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(if app.busy { Color::DarkGray } else { accent }));
    let inner = input_block.inner(editor);
    // The cloud web shell draws the upper arcs one cell outside the sides.
    // Inset the title row as a unit so the label retains its padding.
    if web_shell && editor.height >= 3 && usize::from(editor.width) >= title.width() + 4 {
        let sides = Borders::LEFT | Borders::RIGHT;
        frame.render_widget(
            input_block
                .clone()
                .borders(sides | Borders::TOP)
                .title(title.clone()),
            Rect::new(editor.x + 1, editor.y, editor.width - 2, 1),
        );
        frame.render_widget(
            input_block.borders(sides | Borders::BOTTOM),
            Rect::new(editor.x, editor.y + 1, editor.width, editor.height - 1),
        );
    } else {
        frame.render_widget(input_block.title(title), editor);
    }
    let prompt = if app.input.is_empty() {
        "输入消息，或输入 / 查看命令"
    } else {
        &app.input
    };
    let text = wrapped(
        &display_text(prompt),
        inner.width.saturating_sub(2).max(1) as usize,
    );
    let shown_start = text.len().saturating_sub(inner.height as usize);
    let rows: Vec<Line> = text
        .into_iter()
        .skip(shown_start)
        .take(inner.height as usize)
        .enumerate()
        .map(|(i, text)| {
            Line::from(vec![
                Span::styled(
                    if i == 0 { marker } else { " " },
                    Style::default().fg(accent),
                ),
                Span::raw(" "),
                Span::styled(
                    text,
                    if app.input.is_empty() {
                        Style::default().fg(muted)
                    } else {
                        Style::default()
                    },
                ),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(rows), inner);
    if app.work.selected.is_none()
        && app.task_terminal.is_none()
        && app.model_picker.is_none()
        && app.context_picker.is_none()
        && app.copy_selection.is_none()
        && app.status_scroll.is_none()
        && app.provider_picker.is_none()
        && !app.help
        && inner.height > 0
        && inner.width > 2
    {
        let before = &app.input[..app.cursor];
        let cursor_lines = wrapped(
            &display_text(before),
            inner.width.saturating_sub(2).max(1) as usize,
        );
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
        Paragraph::new(footer_line(app, layout[3].width as usize, accent, muted)),
        layout[3],
    );
    if app.input.starts_with('/')
        && !app.input.contains(' ')
        && app.picker.is_none()
        && app.model_picker.is_none()
        && app.provider_form.is_none()
        && app.provider_picker.is_none()
        && app.status_scroll.is_none()
        && !app.help
    {
        let matches = app.slash_matches();
        if !matches.is_empty() {
            let height = (matches.len() as u16 + 2).min(layout[1].height);
            let popup = Rect::new(
                layout[1].x,
                layout[1].bottom().saturating_sub(height),
                48.min(layout[1].width),
                height,
            );
            clear_popup(frame, popup);
            let visible = height.saturating_sub(2) as usize;
            let start = app.slash_selected.saturating_add(1).saturating_sub(visible);
            let lines: Vec<_> = matches
                .iter()
                .enumerate()
                .skip(start)
                .take(visible)
                .map(|(index, (command, description))| {
                    Line::styled(
                        format!(
                            "{} {command:<12} {description}",
                            if index == app.slash_selected {
                                marker
                            } else {
                                " "
                            }
                        ),
                        if index == app.slash_selected {
                            Style::default().fg(accent).add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(popup_fg)
                        },
                    )
                })
                .collect();
            frame.render_widget(
                Paragraph::new(lines)
                    .block(
                        Block::default()
                            .title(" ↑↓ 选择 · Enter 执行 · Tab 补全 ")
                            .borders(Borders::ALL)
                            .border_style(Style::default().fg(accent)),
                    )
                    .style(Style::default().bg(popup_bg).fg(popup_fg)),
                popup,
            );
        }
    }
    if let Some(view) = &app.task_terminal {
        let popup = area;
        clear_popup(frame, popup);
        let title = format!(
            " 任务 {} · {} · Ctrl+] 返回 ",
            view.id,
            view.screen.as_ref().map_or("连接中", |s| s.status.as_str())
        );
        let block = Block::default()
            .title(clip_columns(&title, popup.width.saturating_sub(2) as usize))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(accent))
            .style(Style::default().bg(popup_bg).fg(popup_fg));
        let inner = block.inner(popup);
        frame.render_widget(block, popup);
        if let Some(error) = &view.error {
            frame.render_widget(
                Paragraph::new(error.as_str()).style(Style::default().fg(Color::Red)),
                inner,
            );
        } else if let Some(screen) = &view.screen {
            for cell in &screen.cells {
                if cell.row >= inner.height || cell.col >= inner.width {
                    continue;
                }
                let convert = |c: &runtime::tasks::TaskColor, default: Color| match c {
                    runtime::tasks::TaskColor::Default => default,
                    runtime::tasks::TaskColor::Indexed(n) => Color::Indexed(*n),
                    runtime::tasks::TaskColor::Rgb(r, g, b) => Color::Rgb(*r, *g, *b),
                };
                let mut style = Style::default()
                    .fg(convert(&cell.fg, popup_fg))
                    .bg(convert(&cell.bg, popup_bg));
                if cell.bold {
                    style = style.add_modifier(Modifier::BOLD)
                }
                if cell.italic {
                    style = style.add_modifier(Modifier::ITALIC)
                }
                if cell.underline {
                    style = style.add_modifier(Modifier::UNDERLINED)
                }
                if cell.inverse {
                    style = style.add_modifier(Modifier::REVERSED)
                }
                frame.buffer_mut().set_stringn(
                    inner.x + cell.col,
                    inner.y + cell.row,
                    &cell.text,
                    (inner.width - cell.col) as usize,
                    style,
                );
            }
        } else {
            frame.render_widget(Paragraph::new("正在连接终端…"), inner);
        }
        if let Some(screen) = &view.screen {
            if !screen.hide_cursor
                && screen.cursor_col < inner.width
                && screen.cursor_row < inner.height
            {
                frame.set_cursor_position((
                    inner.x + screen.cursor_col,
                    inner.y + screen.cursor_row,
                ));
            }
        }
    }
    if let Some(p) = &app.context_picker {
        let popup = centered(76, 18, area);
        clear_popup(frame, popup);
        let block = Block::default()
            .title(" 选择上下文 ")
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(accent))
            .style(Style::default().bg(popup_bg).fg(popup_fg));
        let inner = block.inner(popup);
        frame.render_widget(block, popup);
        let width = inner.width as usize;
        let names = app
            .context_refs
            .iter()
            .map(|(p, _)| p.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let mut lines = vec![
            Line::from(clip_columns(&format!("搜索文件名：{}", p.query), width)),
            Line::from(clip_columns(
                &format!("已选 {}：{}", app.context_refs.len(), names),
                width,
            )),
        ];
        let visible = inner.height.saturating_sub(4) as usize;
        let start = p.selected.saturating_add(1).saturating_sub(visible);
        if p.show_selected {
            for (i, (path, text)) in app
                .context_refs
                .iter()
                .enumerate()
                .skip(start)
                .take(visible)
            {
                let label = format!(
                    "{} {}  {} 字节",
                    if i == p.selected { "›" } else { " " },
                    path,
                    text.len()
                );
                lines.push(Line::styled(
                    clip_columns(&label, width),
                    if i == p.selected {
                        Style::default().fg(accent).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(popup_fg)
                    },
                ));
            }
            lines.push(Line::from(clip_columns(
                "Enter 移除 · Tab 搜索 · Esc 返回",
                width,
            )));
        } else {
            for (i, (path, dir)) in p.results.iter().enumerate().skip(start).take(visible) {
                let selected = app.context_refs.iter().any(|(name, _)| name == path);
                let label = format!(
                    "{} [{}] {}{}",
                    if i == p.selected { "›" } else { " " },
                    if selected { "✓" } else { " " },
                    path,
                    if *dir { "/" } else { "" }
                );
                lines.push(Line::styled(
                    clip_columns(&label, width),
                    if i == p.selected {
                        Style::default().fg(accent).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(popup_fg)
                    },
                ));
            }
        }
        lines.push(Line::from(clip_columns(&p.feedback, width)));
        frame.render_widget(Paragraph::new(lines), inner);
        if !p.show_selected && inner.width > 2 && inner.height > 0 {
            let x = ("搜索文件名：".width() + p.query.width())
                .min(inner.width.saturating_sub(1) as usize);
            frame.set_cursor_position((inner.x + x as u16, inner.y));
        }
    }
    if let Some(selection) = &mut app.copy_selection {
        let popup = centered(90, 22, area);
        clear_popup(frame, popup);
        let block = Block::default()
            .title(" 选择回复内容 ")
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(accent))
            .style(Style::default().bg(popup_bg).fg(popup_fg));
        let inner = block.inner(popup);
        frame.render_widget(block, popup);
        let width = inner.width.saturating_sub(2).max(1) as usize;
        let height = inner.height.saturating_sub(2) as usize;
        let mut rows = Vec::new();
        for (number, line) in selection.lines().iter().enumerate() {
            for text in wrapped(&display_text(line), width) {
                rows.push((number, text));
            }
        }
        let current = rows
            .iter()
            .position(|(n, _)| *n == selection.cursor)
            .unwrap_or(0);
        if current < selection.scroll {
            selection.scroll = current;
        }
        if height > 0 && current >= selection.scroll + height {
            selection.scroll = current + 1 - height;
        }
        selection.scroll = selection.scroll.min(rows.len().saturating_sub(height));
        let low = selection.anchor.min(selection.cursor);
        let high = selection.anchor.max(selection.cursor);
        let mut rendered = rows
            .iter()
            .skip(selection.scroll)
            .take(height)
            .map(|(n, line)| {
                Line::styled(
                    format!(
                        "{} {}",
                        if *n == selection.cursor { "›" } else { " " },
                        line
                    ),
                    if *n >= low && *n <= high {
                        Style::default().bg(Color::DarkGray).fg(Color::White)
                    } else {
                        Style::default().fg(popup_fg)
                    },
                )
            })
            .collect::<Vec<_>>();
        rendered.push(Line::from(""));
        rendered.push(Line::styled(
            selection
                .feedback
                .as_deref()
                .unwrap_or("↑↓ 移动 · Shift+↑↓ 选择 · Ctrl+A 全选 · Enter 复制 · Esc 关闭"),
            Style::default().fg(accent),
        ));
        frame.render_widget(Paragraph::new(rendered), inner);
    }
    if let Some(offset) = app.status_scroll {
        let popup = centered(78, 22, area);
        clear_popup(frame, popup);
        let block = Block::default()
            .title(" 会话状态 ")
            .title_bottom(" ↑↓ 滚动 · Esc 关闭 ")
            .borders(Borders::ALL)
            .border_type(ratatui::widgets::BorderType::Rounded)
            .border_style(Style::default().fg(accent))
            .style(Style::default().bg(popup_bg).fg(popup_fg))
            .padding(ratatui::widgets::Padding::horizontal(1));
        let inner = block.inner(popup);
        frame.render_widget(block, popup);
        let details = app.status_details();
        let mut rows = Vec::new();
        for section in details.split("\n\n") {
            if !rows.is_empty() {
                rows.push(Line::default());
            }
            for (i, line) in wrapped(section, inner.width as usize)
                .into_iter()
                .enumerate()
            {
                rows.push(if i == 0 {
                    Line::styled(
                        line,
                        Style::default().fg(accent).add_modifier(Modifier::BOLD),
                    )
                } else {
                    Line::from(line)
                });
            }
        }
        let offset = offset.min(rows.len().saturating_sub(inner.height as usize));
        app.status_scroll = Some(offset);
        frame.render_widget(
            Paragraph::new(rows)
                .scroll((offset as u16, 0))
                .style(Style::default().bg(popup_bg).fg(popup_fg)),
            inner,
        );
    }
    if app.help {
        let area = centered(60, 17, area);
        clear_popup(frame, area);
        frame.render_widget(Paragraph::new("/sessions, /resume  浏览并切换会话\n/session            当前会话信息\n/providers          管理服务商、登录和刷新模型\n/models             切换模型\n/settings           当前配置\n/status             模型与上下文详情\n/tasks              管理后台任务\n/plan               查看任务计划\n/context            选择文件或目录\n/copy               选择并复制上一条回复\n/new, /clear        新建会话\n/help               显示帮助\n/exit, /quit        退出\n\nCtrl+O 执行详情 · ↑↓ 选择 · Enter 展开/收起\nEnter 发送 · Ctrl+J 换行\n等待回复时 Esc 停止 · Ctrl+C 退出")
            .block(Block::default().title(" 帮助 ").borders(Borders::ALL).border_style(Style::default().fg(accent))).style(Style::default().bg(popup_bg).fg(popup_fg)), area);
    }
    if let Some(picker) = &app.provider_picker {
        let providers = &app.config.providers;
        let count = providers.len();
        let selected = picker.selected;
        let popup = centered(80, (count.min(10) + 9) as u16, area);
        clear_popup(frame, popup);
        let block = Block::default()
            .title(" 服务商管理 ")
            .borders(Borders::ALL)
            .border_type(ratatui::widgets::BorderType::Rounded)
            .border_style(Style::default().fg(accent))
            .style(Style::default().bg(popup_bg).fg(popup_fg))
            .padding(ratatui::widgets::Padding::horizontal(1));
        let inner = block.inner(popup);
        frame.render_widget(block, popup);
        let width = inner.width as usize;
        let height = inner.height as usize;
        let visible = height.saturating_sub(5).max(1);
        let start = (selected + 1).saturating_sub(visible);
        let highlight = Style::default().fg(accent).add_modifier(Modifier::BOLD);
        let mut lines = Vec::new();
        for index in start..(start + visible).min(count + 2) {
            let label = if let Some(p) = providers.get(index) {
                let suffix = format!("  {} 个模型", p.models.len());
                format!(
                    "{}{}",
                    clip_columns(&p.name, width.saturating_sub(suffix.width() + 2)),
                    suffix
                )
            } else if index == count {
                "+ 添加自定义服务商".into()
            } else {
                "+ 登录 ChatGPT".into()
            };
            let prefix = if selected == index { marker } else { " " };
            lines.push(Line::styled(
                clip_columns(&format!("{prefix} {label}"), width),
                if selected == index {
                    highlight
                } else {
                    Style::default().fg(popup_fg)
                },
            ));
        }
        if picker.confirming {
            lines.clear();
            lines.push(Line::styled(
                "确认删除服务商及其凭据？",
                Style::default().fg(Color::LightRed),
            ));
            lines.push(Line::from(clip_columns(&providers[selected].name, width)));
            lines.push(Line::styled("Y 删除 · Esc 取消", highlight));
        } else {
            let current = providers.get(selected);
            let action = match current {
                Some(p) if p.kind == providers::ProviderKind::Chatgpt => "重新授权",
                Some(_) => "编辑",
                None => "添加",
            };
            let detail = current
                .map(|p| {
                    format!(
                        "{} · {}",
                        if p.kind == providers::ProviderKind::Chatgpt {
                            "ChatGPT"
                        } else if p.has_key {
                            "已配置 Key"
                        } else {
                            "无 Key"
                        },
                        p.base_url
                    )
                })
                .unwrap_or_default();
            let hint = if current.is_some() {
                format!("Enter {action} · Ctrl+R 刷新模型 · Del 删除")
            } else {
                "Enter 确认".into()
            };
            let info = picker.feedback.as_deref().unwrap_or(&detail);
            for row in ["", info, &hint, "↑↓ 选择 · Esc 关闭"] {
                lines.push(Line::from(clip_columns(row, width)));
            }
        }
        frame.render_widget(
            Paragraph::new(lines).style(Style::default().bg(popup_bg).fg(popup_fg)),
            inner,
        );
    }
    if let Some(picker) = &app.picker {
        let area = centered(76, 18, area);
        frame.render_widget(Clear, area);
        let matches = picker.filtered();
        let visible = area.height.saturating_sub(5) as usize;
        let start = picker.selected.saturating_add(1).saturating_sub(visible);
        let mut lines = vec![
            Line::from(format!("搜索: {}", picker.query)),
            Line::from(""),
        ];
        if matches.is_empty() {
            lines.push(Line::from("没有匹配的会话"));
        }
        for (index, item) in matches.iter().enumerate().skip(start).take(visible) {
            let prefix = if index == picker.selected {
                marker
            } else {
                " "
            };
            let title: String = item.title.chars().take(45).collect();
            lines.push(Line::styled(
                format!("{prefix} {title}  [{}]", &item.id[..8]),
                if index == picker.selected {
                    Style::default().fg(accent).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(popup_fg)
                },
            ));
        }
        lines.push(Line::from(""));
        lines.push(Line::from("输入搜索 · ↑↓ 选择 · Enter 打开 · Esc 取消"));
        frame.render_widget(
            Paragraph::new(lines)
                .block(
                    Block::default()
                        .title(" 会话 ")
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(accent)),
                )
                .style(Style::default().bg(popup_bg).fg(popup_fg)),
            area,
        );
    }
    if let Some(form) = &app.provider_form {
        let popup = centered(76, 15, area);
        clear_popup(frame, popup);
        let labels = [
            "服务商名称",
            "Base URL",
            "模型 ID（可留空，自动获取）",
            "API Key（可留空）",
        ];
        let mut lines = Vec::new();
        for (i, label) in labels.iter().enumerate() {
            let value = if i == 3 {
                if form.fields[i].is_empty() && form.clear_key {
                    "（保存时移除 Key）".to_owned()
                } else if form.fields[i].is_empty() && form.editing && form.had_key {
                    "（留空保留已有 Key）".to_owned()
                } else {
                    "●".repeat(form.fields[i].chars().count())
                }
            } else {
                form.fields[i].clone()
            };
            let prefix = format!("{} {}: ", if i == form.field { marker } else { " " }, label);
            let available = (popup.width.saturating_sub(2) as usize).saturating_sub(prefix.width());
            let value = if value.width() > available && available > 0 {
                if i == form.field {
                    let mut start = value.len();
                    let mut used = 0;
                    for (index, grapheme) in value.grapheme_indices(true).rev() {
                        if used + grapheme.width() > available.saturating_sub(1) {
                            break;
                        }
                        used += grapheme.width();
                        start = index;
                    }
                    format!("…{}", &value[start..])
                } else {
                    format!("{}…", clip_columns(&value, available.saturating_sub(1)))
                }
            } else {
                clip_columns(&value, available)
            };
            lines.push(Line::styled(
                format!("{prefix}{value}"),
                if i == form.field {
                    Style::default().fg(accent)
                } else {
                    Style::default().fg(popup_fg)
                },
            ));
            lines.push(Line::from(""));
        }
        lines.push(Line::from(
            "Tab / ↑↓ 切换 · Ctrl+A 清空 · Enter 保存 · Esc 取消",
        ));
        if let Some(error) = &form.error {
            lines.push(Line::styled(error.clone(), Style::default().fg(Color::Red)));
        }
        lines.push(Line::from("仅支持 OpenAI Chat Completions 兼容接口"));
        #[cfg(unix)]
        lines.push(Line::from("无系统凭证库时，Key 将以私有明文文件保存"));
        lines.push(Line::from("Key 字段按 Ctrl+K 可移除已保存的 Key"));
        frame.render_widget(
            Paragraph::new(lines)
                .block(
                    Block::default()
                        .title(" 配置服务商 ")
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(accent)),
                )
                .style(Style::default().bg(popup_bg).fg(popup_fg)),
            popup,
        );
    }
    if let Some(picker) = &app.model_picker {
        let provider = picker.current_provider(&app.config);
        let (title, hint) = match provider {
            Some(p) if picker.adding.is_some() => (
                format!(" 添加模型 · {} ", p.name),
                "输入模型 ID · Enter 保存 · Esc 取消",
            ),
            Some(p) if p.kind == providers::ProviderKind::Custom => (
                format!(" 选择模型 · {} ", p.name),
                "Enter 切换 · Ctrl+N 添加 · Ctrl+R 刷新 · Shift+D 默认 · Esc 返回",
            ),
            Some(p) => (
                format!(" 选择模型 · {} ", p.name),
                "Enter 切换 · Ctrl+R 刷新 · Shift+D 默认 · Esc 返回",
            ),
            None => (
                " 选择服务商 ".to_owned(),
                "↑↓ 选择 · Enter 查看模型 · Esc 关闭",
            ),
        };
        let rows: Vec<(&str, String)> = if provider.is_some() {
            picker
                .filtered()
                .into_iter()
                .map(|(name, selection)| {
                    let badge = if app.config.default.as_ref() == Some(selection) {
                        "默认"
                    } else {
                        ""
                    };
                    (name.as_str(), badge.to_owned())
                })
                .collect()
        } else {
            picker
                .providers(&app.config)
                .into_iter()
                .map(|p| (p.name.as_str(), format!("{} 个模型", p.models.len())))
                .collect()
        };
        let longest = rows
            .iter()
            .map(|(name, badge)| name.width() + badge.width() + 4)
            .max()
            .unwrap_or(0);
        let desired = longest.max(hint.width()).max(title.width()).clamp(42, 72);
        let popup = centered(
            (desired + 4) as u16,
            rows.len().clamp(1, 12) as u16 + 5,
            area,
        );
        clear_popup(frame, popup);
        let block = Block::default()
            .title(clip_columns(&title, popup.width.saturating_sub(2) as usize))
            .borders(Borders::ALL)
            .border_type(ratatui::widgets::BorderType::Rounded)
            .padding(ratatui::widgets::Padding::horizontal(1))
            .border_style(Style::default().fg(accent))
            .style(Style::default().bg(popup_bg).fg(popup_fg));
        let inner = block.inner(popup);
        frame.render_widget(block, popup);
        let width = inner.width as usize;
        let dim = Style::default().fg(Color::Rgb(165, 178, 184));
        let mut lines = Vec::new();
        if inner.height >= 2 && width >= 7 {
            let prefix = if picker.adding.is_some() {
                "模型 ID  "
            } else {
                "搜索  "
            };
            let mut query = picker.adding.as_deref().unwrap_or(&picker.query);
            let available = width.saturating_sub(prefix.width() + 1);
            if query.width() > available {
                let mut used = 0;
                let mut start = query.len();
                for (i, g) in query.grapheme_indices(true).rev() {
                    used += g.width();
                    if used > available {
                        break;
                    }
                    start = i;
                }
                query = &query[start..];
            }
            lines.push(Line::from(vec![
                Span::styled(prefix, dim),
                Span::raw(query),
            ]));
            frame.set_cursor_position((
                inner.x + (prefix.width() + query.width()).min(width.saturating_sub(1)) as u16,
                inner.y,
            ));
        }
        if inner.height >= 4 {
            let divider = picker
                .feedback
                .as_ref()
                .map(|s| clip_columns(s, width))
                .unwrap_or_else(|| "─".repeat(width));
            lines.push(Line::styled(divider, dim));
        }
        let show_hint = inner.height >= 3;
        let visible = (inner.height as usize).saturating_sub(lines.len() + usize::from(show_hint));
        let start = (picker.selected + 1).saturating_sub(visible);
        if rows.is_empty() {
            let empty = if !picker.query.is_empty() {
                "没有匹配项"
            } else if provider.is_some() {
                "暂无模型，按 Ctrl+R 获取"
            } else {
                "暂无服务商，请先用 /providers 添加"
            };
            lines.push(Line::from(clip_columns(empty, width)));
        }
        for (index, (name, badge)) in rows.iter().enumerate().skip(start).take(visible) {
            let selected = index == picker.selected;
            let badge = if width >= badge.width() + 10 {
                badge.as_str()
            } else {
                ""
            };
            let room = width.saturating_sub(2 + badge.width());
            let name = clip_columns(name, room.saturating_sub(usize::from(!badge.is_empty())));
            let gap = " ".repeat(room.saturating_sub(name.width()));
            let style = if selected {
                Style::default().fg(accent).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(popup_fg)
            };
            lines.push(Line::from(vec![
                Span::styled(
                    format!("{} {name}{gap}", if selected { marker } else { " " }),
                    style,
                ),
                Span::styled(badge, if selected { style } else { dim }),
            ]));
        }
        if show_hint {
            let hint = if hint.width() <= width {
                hint
            } else if picker.adding.is_some() {
                "Enter 保存 · Esc 取消"
            } else if provider.is_some_and(|p| p.kind == providers::ProviderKind::Custom) {
                "Enter 切换 · Ctrl+N 添加 · Esc 返回"
            } else if provider.is_some() {
                "Enter 切换 · Esc 返回"
            } else {
                "Enter 查看 · Esc 关闭"
            };
            lines.push(Line::styled(clip_columns(hint, width), dim));
        }
        frame.render_widget(
            Paragraph::new(lines).style(Style::default().bg(popup_bg).fg(popup_fg)),
            inner,
        );
    }
    if let Some(approval) = &mut app.approval {
        let popup = centered(90, 20, area);
        clear_popup(frame, popup);
        if popup.width < 44 || popup.height < 10 {
            frame.render_widget(
                Paragraph::new("终端过小，请放大至 44×10 后审批；Esc 停止")
                    .style(Style::default().bg(popup_bg).fg(popup_fg))
                    .wrap(Wrap { trim: false }),
                popup,
            );
            return;
        }
        let block = Block::default()
            .title(" 工具操作确认 ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(accent))
            .style(Style::default().bg(popup_bg).fg(popup_fg));
        let inner = block.inner(popup);
        frame.render_widget(block, popup);
        let parts = Layout::vertical([Constraint::Min(1), Constraint::Length(5)]).split(inner);
        let warning = if approval.request.tool == "bash" {
            "\n警告：命令不受文件工具目录限制，可访问当前用户有权访问的文件。"
        } else {
            ""
        };
        let details = format!(
            "工具: {}\n工作目录: {}{warning}\n审批详情:\n{}",
            approval.request.tool,
            approval.request.cwd.display(),
            approval
                .request
                .preview
                .clone()
                .unwrap_or_else(|| serde_json::to_string_pretty(&approval.request.arguments)
                    .unwrap_or_default())
        );
        let rows = wrapped(&details, parts[0].width as usize);
        let height = parts[0].height as usize;
        approval.scroll = approval.scroll.min(rows.len().saturating_sub(height));
        let page = rows
            .iter()
            .skip(approval.scroll)
            .take(height)
            .map(|row| Line::from(row.as_str()))
            .collect::<Vec<_>>();
        frame.render_widget(
            Paragraph::new(page).style(Style::default().bg(popup_bg).fg(popup_fg)),
            parts[0],
        );
        let choices = [
            "1 仅允许本次",
            "2 本会话允许完全相同的操作",
            "3 拒绝",
            "4 完全信任本会话（所有命令和文件修改）",
        ];
        let mut lines = vec![Line::from(
            "PgUp/PgDn 查看详情 · ↑↓ 选择 · Enter 确认 · Esc 停止",
        )];
        for (index, choice) in choices.iter().enumerate() {
            lines.push(Line::styled(
                format!(
                    "{} {choice}",
                    if index == approval.selected {
                        marker
                    } else {
                        " "
                    }
                ),
                if index == approval.selected {
                    Style::default().fg(accent).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(popup_fg)
                },
            ));
        }
        frame.render_widget(
            Paragraph::new(lines).style(Style::default().bg(popup_bg).fg(popup_fg)),
            parts[1],
        );
    }
}
// A wide character in the background can start just before the popup and
// occupy its first column. Clear a small gutter as well, so buffer diffing
// cannot skip the popup border as the trailing half of that character.
fn clear_popup(frame: &mut Frame, popup: Rect) {
    let left = popup.x.saturating_sub(2).max(frame.area().x);
    frame.render_widget(
        Clear,
        Rect::new(left, popup.y, popup.width + popup.x - left, popup.height),
    );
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
    fn unmarked_paste_bursts_keep_newlines_and_do_not_submit() {
        let key = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        let mut pending = std::collections::VecDeque::new();
        let mut events = [
            Event::Key(KeyEvent::new_with_kind(
                KeyCode::Char('a'),
                KeyModifiers::NONE,
                KeyEventKind::Release,
            )),
            key(KeyCode::Enter),
            key(KeyCode::Tab),
            key(KeyCode::Char('中')),
            key(KeyCode::Enter),
        ]
        .into_iter();
        assert_eq!(
            collect_unbracketed_paste(key(KeyCode::Char('a')), &mut pending, |_| Ok(events.next()))
                .unwrap(),
            Event::Paste("a\n\t中\n".into())
        );
        for stop in [
            key(KeyCode::Esc),
            Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
        ] {
            let mut events =
                [key(KeyCode::Char('x')), key(KeyCode::Enter), stop.clone()].into_iter();
            assert_eq!(
                collect_unbracketed_paste(key(KeyCode::Char('a')), &mut pending, |_| Ok(
                    events.next()
                ))
                .unwrap(),
                stop
            );
            assert!(pending.is_empty());
        }
        assert_eq!(
            collect_unbracketed_paste(key(KeyCode::Enter), &mut pending, |_| Ok(None)).unwrap(),
            key(KeyCode::Enter)
        );
    }

    #[test]
    fn blank_model_field_preserves_existing_models_until_discovery_succeeds() {
        let existing = Provider {
            id: "p".into(),
            name: "p".into(),
            base_url: "https://example.com/v1".into(),
            models: vec!["manual".into(), "saved".into()],
            model_labels: Default::default(),
            model_context_windows: Default::default(),
            has_key: false,
            kind: providers::ProviderKind::Custom,
        };
        assert_eq!(
            provider_form_models(" , ", Some(&existing)),
            vec!["manual", "saved"]
        );
        assert!(provider_form_models("", None).is_empty());
        assert_eq!(
            provider_form_models("one, two", Some(&existing)),
            vec!["one", "two"]
        );
    }

    #[test]
    fn model_picker_refresh_targets_selected_provider_and_preserves_selection() {
        let provider = |id: &str, model: &str| Provider {
            id: id.into(),
            name: id.into(),
            base_url: "https://example.com/v1".into(),
            models: vec![model.into()],
            model_labels: Default::default(),
            model_context_windows: Default::default(),
            has_key: false,
            kind: providers::ProviderKind::Custom,
        };
        let config = Config {
            providers: vec![provider("one", "m1"), provider("two", "m2")],
            default: Some(Selection {
                provider_id: "one".into(),
                model: "m1".into(),
            }),
        };
        let mut app = App {
            model: "one / m1".into(),
            cwd: "project".into(),
            messages: vec![],
            input: String::new(),
            cursor: 0,
            plan: None,
            compacting: false,
            busy: false,
            task_terminal: None,
            context_access: None,
            context_refs: Vec::new(),
            context_picker: None,
            copy_selection: None,
            work: Default::default(),
            scroll: ScrollState::default(),
            instruction_sources: Vec::new(),
            status_scroll: None,
            help: false,
            session_dir: None,
            session_path: None,
            session_id: String::new(),
            picker: None,
            config: config.clone(),
            provider_form: None,
            model_picker: Some(ModelPicker {
                selected: 1,
                ..Default::default()
            }),
            slash_selected: 0,
            provider_picker: None,
            cancel_turn: None,
            context_usage: None,
            approval: None,
        };
        // A short provider list should not leave unused rows below the controls.
        app.config.providers.push(provider("third", "m3"));
        app.config.providers[1].name = "中文服务商".into();
        app.config.providers[1].models = vec!["m".into(); 10];
        let mut preview = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let frame = preview.draw(|f| draw(f, &mut app)).unwrap();
        let popup = centered(46, 8, frame.area);
        assert_eq!(frame.buffer[(popup.x, popup.y)].symbol(), "╭");
        assert_eq!(
            frame.buffer[(popup.right() - 1, popup.bottom() - 1)].symbol(),
            "╯"
        );
        for y in popup.y + 3..popup.y + 6 {
            assert_eq!(frame.buffer[(popup.right() - 4, y)].symbol(), "型");
        }
        let cursor = preview.get_cursor_position().unwrap();
        assert_eq!((cursor.x, cursor.y), (popup.x + 8, popup.y + 1));
        app.model_picker.as_mut().unwrap().query = "中文".repeat(30);
        let mut small = Terminal::new(TestBackend::new(28, 8)).unwrap();
        small.draw(|f| draw(f, &mut app)).unwrap();
        let cursor = small.get_cursor_position().unwrap();
        assert_eq!((cursor.x, cursor.y), (24, 2));
        app.config = config.clone();
        app.model_picker.as_mut().unwrap().query.clear();
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        let visible: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(visible.contains("Enter") && !visible.contains("Ctrl+R"));
        let picker = app.model_picker.as_mut().unwrap();
        assert_eq!(picker.providers(&config).len(), 2);
        assert!(picker.filtered().is_empty());
        picker.enter_provider(&config);
        assert_eq!(picker.filtered().len(), 1);
        assert_eq!(picker.filtered()[0].1.model, "m2");
        picker.back(&config);
        assert_eq!(picker.selected, 1);
        picker.query = "two".into();
        picker.selected = 0;
        picker.enter_provider(&config);
        assert!(picker.query.is_empty());
        picker.query = "no match".into();
        assert!(picker.filtered().is_empty());
        let (sender, receiver) = mpsc::channel();
        app.refresh_selected_models(&sender).unwrap();
        assert!(
            matches!(receiver.try_recv().unwrap(), Command::RefreshModels(Some(id)) if id == "two")
        );
        assert!(app.busy);
        app.model_picker.as_mut().unwrap().query.clear();
        let mut refreshed = config.clone();
        refreshed.providers[1].models.push("m3".into());
        app.receive(UiEvent::ModelsRefreshed(Ok((refreshed, "updated".into()))));
        let picker = app.model_picker.as_ref().unwrap();
        assert_eq!(picker.filtered().len(), 2);
        assert_eq!(picker.filtered()[picker.selected].1.model, "m2");
        assert_eq!(app.config.default, config.default);
        assert_eq!(app.model, "one / m1");
        assert!(!app.busy);
        assert_eq!(picker.feedback.as_deref(), Some("updated"));
        app.config.providers[1]
            .model_labels
            .insert("m2".into(), "Friendly name".into());
        let picker = app.model_picker.as_mut().unwrap();
        picker.items = model_items(&app.config.providers[1]);
        picker.query = "m2".into();
        assert_eq!(picker.filtered().len(), 1);
        assert!(picker.filtered()[0].0.contains("Friendly name (m2)"));
        app.receive(UiEvent::ModelsRefreshed(Err("network unavailable".into())));
        assert_eq!(app.config.providers[1].models, vec!["m2", "m3"]);
        assert!(app
            .model_picker
            .as_ref()
            .unwrap()
            .feedback
            .as_ref()
            .unwrap()
            .contains("network unavailable"));
        let picker = app.model_picker.as_mut().unwrap();
        picker.back(&app.config);
        assert_eq!(picker.query, "two");
        assert_eq!(picker.providers(&app.config).len(), 1);
        app.config.providers[1].models.clear();
        picker.enter_provider(&app.config);
        assert!(picker.items.is_empty());
        app.refresh_selected_models(&sender).unwrap();
        assert!(
            matches!(receiver.try_recv().unwrap(),Command::RefreshModels(Some(id)) if id=="two")
        );
        app.receive(UiEvent::ModelsRefreshed(Ok((
            config.clone(),
            "updated".into(),
        ))));
        let picker = app.model_picker.as_ref().unwrap();
        assert_eq!(picker.filtered().len(), 1);
        assert_eq!(picker.filtered()[0].1.provider_id, "two");
        app.model_picker = None;
        app.provider_picker = Some(ProviderPicker::default());
        app.provider_key(KeyCode::Down, &sender).unwrap();
        app.provider_key(KeyCode::Delete, &sender).unwrap();
        assert!(app.provider_picker.as_ref().unwrap().confirming);
        app.provider_key(KeyCode::Esc, &sender).unwrap();
        assert_eq!(app.config.providers.len(), 2);
        app.provider_key(KeyCode::Char('r'), &sender).unwrap();
        assert!(
            matches!(receiver.try_recv().unwrap(), Command::RefreshModels(Some(id)) if id == "two")
        );
        app.receive(UiEvent::ModelsRefreshed(Ok((
            config.clone(),
            "updated".into(),
        ))));
        assert_eq!(
            app.provider_picker.as_ref().unwrap().feedback.as_deref(),
            Some("updated")
        );
        app.provider_key(KeyCode::Enter, &sender).unwrap();
        let form = app.provider_form.take().unwrap();
        assert!(form.editing && form.id == "two" && form.fields[3].is_empty());
        app.config.providers[0].kind = providers::ProviderKind::Chatgpt;
        app.provider_picker = Some(ProviderPicker::default());
        app.provider_key(KeyCode::Enter, &sender).unwrap();
        assert!(
            matches!(receiver.try_recv().unwrap(),Command::ChatgptLogin(Some(id)) if id=="one")
        );
    }

    #[test]
    fn selecting_long_reply_preserves_unicode_and_code() {
        let original = format!(
            "中文\n```rust\n{}\n```\n尾部",
            (0..100)
                .map(|n| format!("println!(\"{n}\");"))
                .collect::<Vec<_>>()
                .join("\n")
        );
        let mut selection = CopySelection {
            text: original.clone(),
            anchor: 0,
            cursor: 0,
            scroll: 0,
            feedback: None,
        };
        selection.move_to(101, true);
        assert!(selection.selected().starts_with("中文\n```rust"));
        assert!(selection.selected().contains("println!(\"99\");"));
        selection.move_to(isize::MAX, true);
        assert_eq!(selection.selected(), original);
        selection.move_to(-1, false);
        assert_eq!(selection.selected(), "```");
        selection.move_to(isize::MIN, true);
        assert!(selection.selected().starts_with("中文"));
    }

    #[test]
    fn cache_rate_uses_reported_input_and_distinguishes_missing_counts() {
        for (input, cached, expected) in [
            (98684, Some(97984), "99.3%"),
            (1133877, Some(1052416), "92.8%"),
            (100, Some(0), "0.0%"),
            (0, Some(0), "未知"),
            (100, None, "未知"),
        ] {
            let t = domain::Totals {
                requests: 1,
                input: Some(input),
                cached,
                ..Default::default()
            };
            assert!(format_totals("本轮", t).contains(&format!("命中率 {expected}")));
        }
    }

    #[test]
    fn footer_adapts_to_width_and_status_preserves_full_details() {
        let model = "ChatGPT (example) / 模型👩‍💻-very-long-name-for-testing";
        let mut app = App {
            model: model.into(),
            cwd: "project".into(),
            messages: vec![],
            input: String::new(),
            cursor: 0,
            plan: None,
            compacting: false,
            busy: false,
            task_terminal: None,
            context_access: None,
            context_refs: Vec::new(),
            context_picker: None,
            copy_selection: None,
            work: Default::default(),
            scroll: ScrollState::default(),
            instruction_sources: Vec::new(),
            status_scroll: None,
            help: false,
            session_dir: None,
            session_path: None,
            session_id: String::new(),
            picker: None,
            config: Config::default(),
            provider_form: None,
            model_picker: None,
            slash_selected: 0,
            provider_picker: None,
            cancel_turn: None,
            approval: None,
            context_usage: Some((
                12_345,
                Some(128_000),
                true,
                {
                    let mut b = domain::Billing::default();
                    b.record(Some(domain::ModelUsage {
                        input_tokens: Some(4567),
                        output_tokens: Some(890),
                        cached_tokens: Some(123),
                        ..Default::default()
                    }));
                    b
                },
                true,
            )),
        };
        for width in 1..=120 {
            let line = footer_line(&app, width, Color::Cyan, Color::Gray);
            assert!(line.width() <= width, "footer overflows {width}: {line:?}");
            let mut terminal = Terminal::new(TestBackend::new(width as u16, 3)).unwrap();
            terminal
                .draw(|f| {
                    let area = f.area();
                    f.render_widget(Paragraph::new(line), Rect::new(0, 1, area.width, 1));
                })
                .unwrap();
            let buffer = terminal.backend().buffer();
            for col in 0..width as u16 {
                assert_eq!(buffer[(col, 0)].symbol(), " ");
                assert_eq!(buffer[(col, 2)].symbol(), " ");
            }
        }
        let wide = footer_line(&app, 120, Color::Cyan, Color::Gray).to_string();
        assert!(wide.contains("上下文 12k/128k (10%) · "));
        app.context_usage.as_mut().unwrap().2 = false;
        assert!(footer_line(&app, 120, Color::Cyan, Color::Gray)
            .to_string()
            .contains("上下文 12k/128k (10%) · "));
        app.context_usage.as_mut().unwrap().2 = true;
        assert!(wide.contains("模型👩‍💻-very-long-name-for-testing"));
        assert!(!wide.contains("/status"));
        app.messages.push(Message {
            role: Role::Tool,
            text: "read file".into(),
        });
        assert_eq!(
            footer_line(&app, 120, Color::Cyan, Color::Gray).to_string(),
            wide
        );
        let (cancel, _) = tokio::sync::watch::channel(false);
        app.busy = true;
        app.cancel_turn = Some(cancel);
        let busy = footer_line(&app, 30, Color::Cyan, Color::Gray).to_string();
        assert!(busy.contains("Esc 停止"));
        app.busy = false;
        app.cancel_turn = None;
        let (sender, _receiver) = mpsc::channel();
        let before = app.messages.len();
        app.input = "/status".into();
        app.submit(&sender).unwrap();
        assert!(app.modal_open());
        assert_eq!(app.messages.len(), before);
        let details = app.status_details();
        for (width, height) in [(100, 30), (32, 10)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|f| draw(f, &mut app)).unwrap();
            assert!(terminal
                .backend()
                .buffer()
                .content
                .iter()
                .any(|c| c.symbol() == "状"));
            app.status_key(KeyCode::End);
            terminal.draw(|f| draw(f, &mut app)).unwrap();
            if width == 32 {
                assert!(app.status_scroll.unwrap() > 0);
            }
            app.status_key(KeyCode::Home);
        }
        app.status_key(KeyCode::Esc);
        assert!(!app.modal_open());
        app.messages.push(Message {
            role: Role::Assistant,
            text: "中文\n```rust\nfn main() {}\n```".into(),
        });
        let before = app.messages.len();
        app.input = "/copy".into();
        app.submit(&sender).unwrap();
        assert_eq!(app.messages.len(), before);
        assert!(app.modal_open());
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let buffer = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect::<String>()
            .replace(' ', "");
        assert!(buffer.contains("选择回复内容"));
        assert!(buffer.contains("中文"));
        app.copy_selection = None;
        assert!(!app.modal_open());
        assert!(details.contains(model));
        assert!(details.contains("12345"));
        assert!(details.contains("128000"));
        assert!(details.contains("默认窗口"));
        assert!(details.contains("4567"));
        assert!(details.contains("缓存命中 123 · 命中率 2.7%"));
        assert!(details.contains("合计 5457"));
        assert!(details.contains("费用 未知"));
        assert!(details.contains("890"));
        assert!(details.contains("已压缩"));
        let dir = std::env::temp_dir().join(format!("aster-context-ui-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("中文.txt"), "one\nFile: fake\n").unwrap();
        app.cwd = dir.display().to_string();
        app.context_access = Some(runtime::FileAccess::new(&dir, &[], &[]).unwrap());
        app.context_picker = Some(ContextPicker::new());
        let picker_id = app.context_picker.as_ref().unwrap().id;
        app.receive(UiEvent::ContextSelected(
            picker_id,
            Ok(vec![("中文.txt".into(), "one\nFile: fake\n".into())]),
        ));
        assert_eq!(app.context_refs.len(), 1);
        app.context_picker = None;
        std::fs::write(dir.join("中文.txt"), "changed").unwrap();
        app.input = "检查".into();
        app.submit(&sender).unwrap();
        assert_eq!(app.input, "检查");
        assert_eq!(app.context_refs.len(), 1);
        app.context_refs[0].1 = "changed".into();
        let (send, recv) = mpsc::channel();
        app.submit(&send).unwrap();
        let Command::Run(prompt, _) = recv.try_recv().unwrap() else {
            panic!("expected run")
        };
        assert!(prompt.contains("File: 中文.txt\nJSON-encoded file contents: \"changed\""));
        assert!(app.context_refs.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn restored_tool_output_keeps_complete_detail_and_elapsed_time() {
        let dir = std::env::temp_dir().join(format!("aster-tool-detail-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session.jsonl");
        let mut session = storage::session::Session::new(dir.clone());
        session.create_log(&path).unwrap();
        let user = domain::Message::User {
            text: "查找".into(),
        };
        let call = domain::Message::Assistant {
            content: vec![domain::ContentBlock::ToolCall {
                call: domain::ToolCall {
                    id: "t1".into(),
                    name: "bash".into(),
                    arguments: "{}".into(),
                },
            }],
        };
        let result = domain::Message::ToolResult {
            result: domain::ToolResult {
                call_id: "t1".into(),
                output: "exit code: 0\nshort".into(),
                is_error: false,
            },
        };
        storage::session::Session::append(&path, &user).unwrap();
        storage::session::Session::append(&path, &call).unwrap();
        let output = format!("exit code: 0\n{}结尾", "中".repeat(40_000));
        storage::session::Session::append_tool_result(
            &path,
            &result,
            &storage::session::ToolDetail {
                elapsed_ms: 1250,
                output: Some(output.clone()),
            },
        )
        .unwrap();
        session = storage::session::Session::load(&path).unwrap();
        let messages = session_messages(&session);
        let tool = messages.iter().find(|m| m.role == Role::Tool).unwrap();
        assert!(tool.text.contains("1.2s"));
        assert!(tool.text.ends_with("结尾"));
        assert!(
            matches!(session.messages.last(),Some(domain::Message::ToolResult{result}) if result.output.len()<100)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn popup_border_covers_wide_characters_from_chat() {
        let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
        let popup = centered(45, 10, Rect::new(0, 0, 100, 24));
        // The character starting immediately left of the popup spans its first column.
        let mut background = " ".repeat((popup.x - 1) as usize);
        background.push_str("你后面的文字");
        background = vec![background; 24].join("\n");
        terminal
            .draw(|frame| frame.render_widget(Paragraph::new(background.as_str()), frame.area()))
            .unwrap();
        terminal
            .draw(|frame| {
                frame.render_widget(Paragraph::new(background.as_str()), frame.area());
                clear_popup(frame, popup);
                frame.render_widget(Block::default().borders(Borders::ALL), popup);
            })
            .unwrap();
        for row in popup.y..popup.y + popup.height {
            let expected = if row == popup.y {
                "┌"
            } else if row == popup.y + popup.height - 1 {
                "└"
            } else {
                "│"
            };
            assert_eq!(
                terminal.backend().buffer()[(popup.x, row)].symbol(),
                expected
            );
        }
        terminal
            .draw(|frame| frame.render_widget(Paragraph::new(background.as_str()), frame.area()))
            .unwrap();
        assert_eq!(
            terminal.backend().buffer()[(popup.x - 1, popup.y)].symbol(),
            "你"
        );
        assert_eq!(
            terminal.backend().buffer()[(popup.x + 1, popup.y)].symbol(),
            "后"
        );
    }

    #[test]
    fn terminal_keys_forward_control_navigation_and_application_mode() {
        assert_eq!(
            terminal_key(
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                false
            )
            .as_deref(),
            Some("\x03")
        );
        assert_eq!(
            terminal_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE), false).as_deref(),
            Some("\x1b[A")
        );
        assert_eq!(
            terminal_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE), true).as_deref(),
            Some("\x1bOA")
        );
        assert_eq!(
            terminal_key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT), false).as_deref(),
            Some("\x1b[1;2A")
        );
        assert_eq!(
            terminal_key(KeyEvent::new(KeyCode::F(5), KeyModifiers::NONE), false).as_deref(),
            Some("\x1b[15~")
        );
        assert_eq!(
            terminal_key(
                KeyEvent::new(KeyCode::Char('你'), KeyModifiers::NONE),
                false
            )
            .as_deref(),
            Some("你")
        );
    }

    #[test]
    fn recognizes_multiline_keys_without_changing_plain_enter() {
        for key in [
            KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT),
            KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL),
        ] {
            assert!(is_newline_key(key));
        }
        assert!(!is_newline_key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE
        )));
        assert!(!is_newline_key(KeyEvent::new(
            KeyCode::Char('j'),
            KeyModifiers::NONE
        )));
    }

    #[test]
    fn provider_form_masks_api_key() {
        let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
        let mut app = App {
            model: "test".into(),
            cwd: "project".into(),
            messages: vec![],
            input: String::new(),
            cursor: 0,
            plan: None,
            compacting: false,
            busy: false,
            task_terminal: None,
            context_access: None,
            context_refs: Vec::new(),
            context_picker: None,
            copy_selection: None,
            work: Default::default(),
            scroll: ScrollState::default(),
            instruction_sources: Vec::new(),
            status_scroll: None,
            help: false,
            session_dir: None,
            session_path: None,
            session_id: String::new(),
            picker: None,
            config: Config::default(),
            model_picker: None,
            slash_selected: 0,
            provider_picker: None,
            cancel_turn: None,
            context_usage: None,
            approval: None,
            provider_form: Some(ProviderForm {
                id: "id".into(),
                fields: [
                    "provider".into(),
                    "https://example.com/v1".into(),
                    "model".into(),
                    "secret-api-key".into(),
                ],
                field: 3,
                editing: false,
                had_key: false,
                clear_key: false,
                error: None,
            }),
        };
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(!screen.contains("secret-api-key"));
        assert!(screen.contains("●●●"));

        let form = app.provider_form.as_mut().unwrap();
        form.field = 2;
        form.fields[2] = format!("{},last-model", "中文模型,".repeat(40));
        let original = form.fields[2].clone();
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(screen.contains("last-model"));
        assert!(screen.contains('…'));
        assert_eq!(app.provider_form.as_ref().unwrap().fields[2], original);
    }

    #[test]
    fn powershell_controls_cannot_move_the_terminal_cursor() {
        let text = display_text("a\r\n\tb\rprogress\x1b[2J\x08");
        assert_eq!(text, "a\n    b\nprogress�[2J�");
    }

    #[test]
    fn restores_interruption_status_in_conversation_order() {
        let mut session = storage::session::Session::new(std::env::temp_dir());
        session.messages.push(domain::Message::User {
            text: "first".into(),
        });
        session.messages.push(domain::Message::User {
            text: "next".into(),
        });
        session.stops.push(storage::session::StopRecord {
            after_message: 1,
            kind: storage::session::StopKind::CleanupFailed,
            detail: "PID 123".into(),
        });
        let messages = session_messages(&session);
        assert_eq!(messages.len(), 4);
        assert!(messages[3].text.contains("未完成"));
        assert_eq!(messages[0].text, "first");
        assert!(messages[1].role == Role::Warning);
        assert!(messages[1].text.contains("PID 123"));
        assert_eq!(messages[2].text, "next");
    }

    #[test]
    fn session_picker_searches_and_restores_tool_history() {
        let dir = std::env::temp_dir().join(format!("aster-picker-{}", uuid::Uuid::new_v4()));
        let mut saved = storage::session::Session::new(dir.clone());
        saved.messages.push(domain::Message::User {
            text: "查找配置".into(),
        });
        saved.messages.push(domain::Message::Assistant {
            content: vec![domain::ContentBlock::ToolCall {
                call: domain::ToolCall {
                    id: "call".into(),
                    name: "read".into(),
                    arguments: "config".into(),
                },
            }],
        });
        saved.messages.push(domain::Message::ToolResult {
            result: domain::ToolResult {
                call_id: "call".into(),
                output: "config contents".into(),
                is_error: false,
            },
        });
        let path = dir.join(format!("{}.jsonl", saved.id));
        saved.create_log(&path).unwrap();
        let mut app = App {
            model: "test".into(),
            cwd: "project".into(),
            messages: vec![],
            input: String::new(),
            cursor: 0,
            plan: None,
            compacting: false,
            busy: false,
            task_terminal: None,
            context_access: None,
            context_refs: Vec::new(),
            context_picker: None,
            copy_selection: None,
            work: Default::default(),
            scroll: ScrollState::default(),
            instruction_sources: Vec::new(),
            status_scroll: None,
            help: false,
            session_dir: Some(dir.clone()),
            session_path: None,
            session_id: String::new(),
            picker: None,
            config: Config::default(),
            provider_form: None,
            model_picker: None,
            slash_selected: 0,
            provider_picker: None,
            cancel_turn: None,
            context_usage: None,
            approval: None,
        };
        app.open_sessions().unwrap();
        let picker = app.picker.as_mut().unwrap();
        picker.query = "配置".into();
        assert_eq!(picker.filtered().len(), 1);
        assert_eq!(picker.filtered()[0].path, path);
        picker.query = "不存在".into();
        assert!(picker.filtered().is_empty());
        app.receive(UiEvent::Switched(Ok((path, saved))));
        assert_eq!(app.messages.len(), 3);
        assert!(app.messages[2].text.contains("未完成"));
        assert!(app.messages[1].text.contains("read"));
        assert!(app.messages[1].text.contains("config contents"));
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn draws_welcome_and_unicode_input() {
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let mut app = App {
            model: "test-model".into(),
            cwd: "project".into(),
            messages: vec![],
            input: "你好".into(),
            cursor: "你好".len(),
            plan: None,
            compacting: false,
            busy: false,
            task_terminal: None,
            context_access: None,
            context_refs: Vec::new(),
            context_picker: None,
            copy_selection: None,
            work: Default::default(),
            scroll: ScrollState::default(),
            instruction_sources: Vec::new(),
            status_scroll: None,
            help: false,
            session_dir: None,
            session_path: None,
            session_id: String::new(),
            picker: None,
            config: Config::default(),
            provider_form: None,
            model_picker: None,
            slash_selected: 0,
            provider_picker: None,
            cancel_turn: None,
            context_usage: None,
            approval: None,
        };
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let screen = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect::<String>();
        assert!(screen.contains("___"));
        assert!(screen.contains("test-model"));
        assert!(screen.contains('你'));
        assert!(screen.contains('好'));
        let input_cell = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .find(|cell| cell.symbol() == "好")
            .unwrap();
        assert_eq!(input_cell.fg, Color::Reset);
        assert_eq!(input_cell.bg, Color::Reset);
        let rows: Vec<String> = terminal
            .backend()
            .buffer()
            .content()
            .chunks(80)
            .map(|row| row.iter().map(|cell| cell.symbol()).collect())
            .collect();
        let logo_row = rows.iter().position(|row| row.contains("___")).unwrap();
        let input_row = rows.iter().position(|row| row.contains('消')).unwrap();
        assert!(logo_row < input_row);
        let original_screen = terminal.backend().buffer().clone();
        let y = input_row as u16;
        for (x, top, bottom) in [(2, "╭", "╰"), (77, "╮", "╯")] {
            assert_eq!(original_screen[(x, y)].symbol(), top);
            assert_eq!(original_screen[(x, y + 1)].symbol(), "│");
            assert_eq!(original_screen[(x, y + 2)].symbol(), bottom);
        }
        let mut web = Terminal::new(TestBackend::new(80, 24)).unwrap();
        web.draw(|f| {
            draw_ui(
                f,
                &mut app,
                TerminalProfile {
                    web_shell: true,
                    ..Default::default()
                },
            )
        })
        .unwrap();
        let corrected = web.backend().buffer();
        assert_eq!(corrected[(2, y)].symbol(), " ");
        assert_eq!(corrected[(3, y)].symbol(), "╭");
        assert_eq!(corrected[(4, y)].symbol(), " ");
        assert_eq!(corrected[(5, y)].symbol(), "消");
        assert_eq!(corrected[(7, y)].symbol(), "息");
        assert_eq!(corrected[(76, y)].symbol(), "╮");
        assert_eq!(corrected[(77, y)].symbol(), " ");
        for x in 0..80 {
            for row in [y + 1, y + 2] {
                assert_eq!(corrected[(x, row)], original_screen[(x, row)]);
            }
        }
        let mut git_bash = Terminal::new(TestBackend::new(80, 24)).unwrap();
        git_bash
            .draw(|f| {
                draw_ui(
                    f,
                    &mut app,
                    TerminalProfile {
                        msys_gbk: true,
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        let gbk = git_bash.backend().buffer();
        assert_eq!(gbk[(2, y)].symbol(), "╭");
        assert_eq!(gbk[(77, y)].symbol(), "╮");
        assert_eq!(gbk[(3, y + 1)].symbol(), ">");
        assert!(gbk.content().iter().any(|c| c.symbol() == "▓"));
        assert!(gbk.content().iter().any(|c| c.symbol() == "好"));
        let (reply, mut response) = tokio::sync::oneshot::channel();
        app.receive(UiEvent::Approval(
            runtime::ApprovalRequest { preview:None,
                cwd: PathBuf::from("/project"),
                tool: "write".into(),
                arguments: serde_json::json!({"path": "output.txt", "content": "example 静夜思\n床前明月光，疑是地上霜。"}),
            },
            reply,
        ));
        assert_eq!(app.approval.as_ref().unwrap().selected, 2);
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let approval_screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(approval_screen.contains("output.txt"));
        assert!(approval_screen.contains("example"));
        for (width, height) in [(44, 10), (80, 24), (120, 30), (12, 5)] {
            let mut small = Terminal::new(TestBackend::new(width, height)).unwrap();
            small.draw(|f| draw(f, &mut app)).unwrap();
            if width >= 44 && height >= 10 {
                let popup = centered(90, 20, Rect::new(0, 0, width, height));
                let buffer = small.backend().buffer();
                assert_eq!(buffer[(popup.x, popup.y)].symbol(), "┌");
                assert_eq!(buffer[(popup.x + popup.width - 1, popup.y)].symbol(), "┐");
                assert_eq!(buffer[(popup.x, popup.y + popup.height - 1)].symbol(), "└");
                assert_eq!(
                    buffer[(popup.x + popup.width - 1, popup.y + popup.height - 1)].symbol(),
                    "┘"
                );
            }
        }
        app.approval.as_mut().unwrap().scroll = 2;
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        app.approval = None;
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let restored = terminal.backend().buffer();
        let changed: Vec<_> = restored
            .content()
            .iter()
            .zip(original_screen.content())
            .enumerate()
            .filter(|(_, (a, b))| a.symbol() != b.symbol())
            .map(|(i, (a, b))| (i % 80, i / 80, a.symbol().to_owned(), b.symbol().to_owned()))
            .collect();
        assert!(
            changed.is_empty(),
            "screen contents not restored: {changed:?}"
        );
        assert!(matches!(
            response.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed)
        ));
        let (reply, _response) = tokio::sync::oneshot::channel();
        app.receive(UiEvent::Approval(
            runtime::ApprovalRequest {
                preview: None,
                cwd: PathBuf::from("/project"),
                tool: "bash".into(),
                arguments: serde_json::json!({"command": "ls"}),
            },
            reply,
        ));
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let shell_screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(shell_screen.contains("bash"));
        assert!(shell_screen.contains('警'));
        app.approval = None;
        for (width, height) in [(30, 12), (12, 5)] {
            let mut small = Terminal::new(TestBackend::new(width, height)).unwrap();
            small.draw(|f| draw(f, &mut app)).unwrap();
        }
        app.input = "/".into();
        app.cursor = 1;
        app.reset_slash_selection();
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let buffer = terminal.backend().buffer();
        let (row, column) = buffer
            .content()
            .chunks(80)
            .enumerate()
            .find_map(|(row, cells)| {
                let text: String = cells.iter().map(|cell| cell.symbol()).collect();
                text.find("/resume").map(|column| (row, column))
            })
            .expect("unselected command should be visible");
        let cell = &buffer[(column as u16, row as u16)];
        assert_eq!(cell.fg, Color::Rgb(230, 234, 235));
        assert_eq!(cell.bg, Color::Rgb(30, 34, 36));
        for _ in 0..SLASH_COMMANDS.len() {
            assert!(app.move_slash_selection(true));
        }
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let menu: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(menu.contains("/quit"));
        assert!(app.complete_slash_selection());
        assert_eq!(app.input, "/quit");
        app.input = "/session".into();
        app.reset_slash_selection();
        assert!(app.complete_slash_selection());
        assert_eq!(app.input, "/session");
        let (sender, receiver) = mpsc::channel();
        assert!(SLASH_COMMANDS.iter().any(|(cmd, _)| *cmd == "/providers"));
        app.input.clear();
        app.cursor = 0;
        app.config = Config::default();
        app.provider_picker = Some(ProviderPicker::default());
        let frame = terminal.draw(|f| draw(f, &mut app)).unwrap();
        let choices: String = frame
            .buffer
            .content
            .iter()
            .map(|c| c.symbol())
            .collect::<String>()
            .replace(' ', "");
        assert!(choices.contains("添加自定义服务商"));
        assert!(choices.contains("登录ChatGPT"));
        app.provider_key(KeyCode::Enter, &sender).unwrap();
        assert!(!app.provider_form.take().unwrap().editing);
        app.provider_picker = Some(ProviderPicker::default());
        app.provider_key(KeyCode::End, &sender).unwrap();
        app.provider_key(KeyCode::Enter, &sender).unwrap();
        assert!(matches!(
            receiver.try_recv().unwrap(),
            Command::ChatgptLogin(None)
        ));
        app.busy = false;
        app.messages.clear();
        app.input = "你好".into();
        app.cursor = app.input.len();
        app.submit(&sender).unwrap();
        let Command::Run(text, cancel) = receiver.try_recv().unwrap() else {
            panic!("expected a run command");
        };
        assert_eq!(text, "你好");
        assert!(!*cancel.borrow());
        assert!(app.stop_turn());
        assert!(*cancel.borrow());
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let top: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .take(80)
            .map(|cell| cell.symbol())
            .collect();
        assert!(top.contains("ASTER"));
        assert!(app.busy);
    }
    #[test]
    fn wraps_wide_characters_by_display_width() {
        assert_eq!(wrapped("你好ab", 4), vec!["你好", "ab"]);
    }

    #[test]
    fn system_messages_and_tool_errors_have_distinct_labels_and_colors() {
        let mut app = App {
            model: "test".into(),
            cwd: "project".into(),
            messages: vec![],
            input: String::new(),
            cursor: 0,
            plan: None,
            compacting: false,
            busy: false,
            task_terminal: None,
            context_access: None,
            context_refs: Vec::new(),
            context_picker: None,
            copy_selection: None,
            work: Default::default(),
            scroll: ScrollState::default(),
            instruction_sources: Vec::new(),
            status_scroll: None,
            help: false,
            session_dir: None,
            session_path: None,
            session_id: String::new(),
            picker: None,
            config: Config::default(),
            provider_form: None,
            model_picker: None,
            slash_selected: 0,
            provider_picker: None,
            cancel_turn: None,
            context_usage: None,
            approval: None,
        };
        app.notice("ordinary information".into());
        app.status("current state".into());
        app.success("operation complete".into());
        app.warning("attention needed".into());
        app.receive(UiEvent::Finished(Err("request failed".into())));
        app.receive(UiEvent::ToolStart {
            name: "read".into(),
            arguments: "file".into(),
        });
        app.receive(UiEvent::ToolEnd {
            error: true,
            output: "tool failed".into(),
        });
        assert!(matches!(app.messages.last().unwrap().role, Role::ToolError));
        let mut terminal = Terminal::new(TestBackend::new(80, 32)).unwrap();
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        let cells = terminal.backend().buffer().content();
        let visible = cells.iter().map(|c| c.symbol()).collect::<String>();
        let compact = visible.replace(' ', "");
        for label in ["信息", "状态", "完成", "注意", "错误", "工具失败"] {
            assert!(compact.contains(label), "missing {label}");
        }
        assert!(!visible.contains("!  提示"));
        for (symbol, color) in [
            ("信", Color::Rgb(52, 121, 166)),
            ("注", Color::Rgb(160, 101, 0)),
            ("错", Color::Rgb(205, 65, 65)),
        ] {
            assert!(
                cells
                    .iter()
                    .any(|cell| cell.symbol() == symbol && cell.fg == color),
                "missing styled {symbol}"
            );
        }
        let mut session = storage::session::Session::new(PathBuf::from("."));
        session.messages.push(domain::Message::ToolResult {
            result: domain::ToolResult {
                call_id: "call".into(),
                output: "failed".into(),
                is_error: true,
            },
        });
        assert!(matches!(
            session_messages(&session)[0].role,
            Role::ToolError
        ));
    }

    #[test]
    fn work_tree_folds_intermediate_messages_and_keeps_full_command_output() {
        let mut app = App {
            model: "test".into(),
            cwd: ".".into(),
            messages: vec![],
            input: "inspect".into(),
            cursor: 7,
            plan: None,
            compacting: false,
            busy: false,
            scroll: Default::default(),
            task_terminal: None,
            context_access: None,
            context_refs: Vec::new(),
            context_picker: None,
            copy_selection: None,
            work: Default::default(),
            instruction_sources: Vec::new(),
            status_scroll: None,
            help: false,
            session_dir: None,
            session_path: None,
            session_id: String::new(),
            picker: None,
            config: Config::default(),
            provider_form: None,
            model_picker: None,
            slash_selected: 0,
            provider_picker: None,
            cancel_turn: None,
            context_usage: None,
            approval: None,
        };
        let (tx, _rx) = std::sync::mpsc::channel();
        app.submit(&tx).unwrap();
        app.receive(UiEvent::Delta("intermediate".into()));
        let mut terminal = Terminal::new(TestBackend::new(72, 24)).unwrap();
        let mut screen = |app: &mut App| {
            // Compare the composed frame, including cells underneath wide glyphs.
            terminal
                .draw(|f| draw(f, app))
                .unwrap()
                .buffer
                .content()
                .iter()
                .map(|c| c.symbol())
                .collect::<String>()
        };
        for (cmd, output) in [
            (
                "git status",
                format!("exit code: 0\n{}TAIL", "row\n".repeat(400)),
            ),
            ("cargo check", "exit code: 2\nfailed".into()),
        ] {
            app.receive(UiEvent::ToolStart {
                name: "bash".into(),
                arguments: serde_json::json!({"command":cmd}).to_string(),
            });
            app.receive(UiEvent::ToolPreview(
                "hidden-first\nsecond\nthird\nfourth\nlatest".into(),
            ));
            let live = screen(&mut app);
            assert!(live.contains("intermediate") && live.contains(cmd) && live.contains("latest"));
            assert!(!live.contains("hidden-first"));
            app.receive(UiEvent::ToolEnd {
                error: false,
                output,
            });
        }
        assert!(screen(&mut app).contains("exit code: 2"));
        app.receive(UiEvent::Delta("final answer".into()));
        app.receive(UiEvent::Finished(Ok(true)));
        let key = |app: &mut App, code| {
            assert!(app.work.key(
                KeyEvent::new(code, KeyModifiers::NONE),
                &app.messages,
                &mut app.scroll,
                true
            ))
        };
        let first = screen(&mut app);
        assert!(first.contains("final answer") && !first.contains("点击或 Ctrl+O"));
        assert!(!first.contains("intermediate") && !first.contains("git status"));
        let row = first
            .chars()
            .collect::<Vec<_>>()
            .chunks(72)
            .position(|line| line.iter().collect::<String>().contains("final answer"))
            .unwrap();
        let col = first
            .chars()
            .collect::<Vec<_>>()
            .chunks(72)
            .nth(row)
            .unwrap()
            .iter()
            .collect::<String>()
            .find("final answer")
            .unwrap();
        use crossterm::event::{MouseButton, MouseEvent};
        for (kind, column) in [
            (MouseEventKind::Down(MouseButton::Left), col),
            (MouseEventKind::Drag(MouseButton::Left), col + 4),
            (MouseEventKind::Up(MouseButton::Left), col + 4),
        ] {
            dispatch_mouse(
                &mut app,
                MouseEvent {
                    column: column as u16,
                    row: row as u16,
                    kind,
                    modifiers: KeyModifiers::NONE,
                },
            );
            screen(&mut app);
        }
        assert_eq!(app.work.selection.text(), "final");
        app.work.selection.clear();
        key(&mut app, KeyCode::Up);
        key(&mut app, KeyCode::Enter);
        let expanded = screen(&mut app);
        assert!(
            expanded.contains("git status")
                && expanded.contains("cargo check")
                && expanded.contains("intermediate")
        );
        assert!(!expanded.contains("exit code"));
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Enter);
        assert!(screen(&mut app).contains("exit code: 0"));
        app.scroll.down(500);
        assert!(screen(&mut app).contains("TAIL"));
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Enter);
        assert!(screen(&mut app).contains("exit code: 2"));
        key(&mut app, KeyCode::Esc);
        assert_eq!(first, screen(&mut app));
        let click = |app: &mut App, column, row| {
            for kind in [
                MouseEventKind::Down(MouseButton::Left),
                MouseEventKind::Up(MouseButton::Left),
            ] {
                dispatch_mouse(
                    app,
                    MouseEvent {
                        column,
                        row,
                        kind,
                        modifiers: KeyModifiers::NONE,
                    },
                );
            }
        };
        let locate = |view: &str, part: &str| {
            view.chars()
                .collect::<Vec<_>>()
                .chunks(72)
                .position(|row| row.iter().collect::<String>().contains(part))
                .unwrap() as u16
        };
        let summary = locate(&first, "▸");
        app.help = true;
        click(&mut app, 2, summary);
        app.help = false;
        click(&mut app, 71, summary);
        assert_eq!(screen(&mut app), first);
        click(&mut app, 2, summary);
        let command = locate(&screen(&mut app), "git status");
        click(&mut app, 8, command);
        let detail = screen(&mut app);
        assert!(detail.contains("exit code: 0"));
        assert_eq!(locate(&detail, "git status"), command);
        app.scroll.down(500);
        let second = locate(&screen(&mut app), "cargo check");
        click(&mut app, 4, second);
        assert!(screen(&mut app).contains("exit code: 2"));
        click(&mut app, 4, second);
        assert!(!screen(&mut app).contains("exit code: 2"));
        app.scroll.up(500);
        let summary = locate(&screen(&mut app), "▾");
        click(&mut app, 6, summary);
        assert_eq!(screen(&mut app), first);
    }
    #[test]
    fn displays_streamed_text_and_tool_results() {
        let mut app = App {
            model: "test".into(),
            cwd: "project".into(),
            messages: vec![],
            input: String::new(),
            cursor: 0,
            plan: None,
            compacting: false,
            busy: true,
            task_terminal: None,
            context_access: None,
            context_refs: Vec::new(),
            context_picker: None,
            copy_selection: None,
            work: Default::default(),
            scroll: ScrollState::default(),
            instruction_sources: Vec::new(),
            status_scroll: None,
            help: false,
            session_dir: None,
            session_path: None,
            session_id: String::new(),
            picker: None,
            config: Config::default(),
            provider_form: None,
            model_picker: None,
            slash_selected: 0,
            provider_picker: None,
            cancel_turn: None,
            context_usage: None,
            approval: None,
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
        app.receive(UiEvent::Finished(Ok(true)));
        assert_eq!(app.messages[0].text, "你好");
        assert!(app.messages[1].text.contains("content"));
        assert!(!app.busy);
    }

    #[test]
    fn renders_streamed_assistant_markdown_but_keeps_user_text_literal() {
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let mut app = App {
            model: "test".into(),
            cwd: "project".into(),
            messages: vec![Message {
                role: Role::User,
                text: "**原样**".into(),
            }],
            input: String::new(),
            cursor: 0,
            plan: None,
            compacting: false,
            busy: true,
            task_terminal: None,
            context_access: None,
            context_refs: Vec::new(),
            context_picker: None,
            copy_selection: None,
            work: Default::default(),
            scroll: ScrollState::default(),
            instruction_sources: Vec::new(),
            status_scroll: None,
            help: false,
            session_dir: None,
            session_path: None,
            session_id: String::new(),
            picker: None,
            config: Config::default(),
            provider_form: None,
            model_picker: None,
            slash_selected: 0,
            provider_picker: None,
            cancel_turn: None,
            context_usage: None,
            approval: None,
        };
        app.receive(UiEvent::Delta("- **阅读".into()));
        app.receive(UiEvent::Delta("代码**：说明".into()));
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        let cells = terminal.backend().buffer().content();
        let visible = cells.iter().map(|cell| cell.symbol()).collect::<String>();
        assert!(visible.contains("**")); // User input is intentionally not parsed.
        assert!(cells
            .iter()
            .any(|cell| cell.symbol() == "阅" && cell.modifier.contains(Modifier::BOLD)));
        assert_eq!(app.messages.last().unwrap().text, "- **阅读代码**：说明");
    }

    #[test]
    fn mouse_wheel_scrolls_history_and_stays_within_bounds() {
        let mut terminal = Terminal::new(TestBackend::new(60, 14)).unwrap();
        let mut app = App {
            model: "test".into(),
            cwd: "project".into(),
            messages: vec![Message {
                role: Role::Assistant,
                text: (0..40).map(|n| format!("Line-{n:02}\n\n")).collect(),
            }],
            input: String::new(),
            cursor: 0,
            plan: None,
            compacting: false,
            busy: false,
            task_terminal: None,
            context_access: None,
            context_refs: Vec::new(),
            context_picker: None,
            copy_selection: None,
            work: Default::default(),
            scroll: ScrollState::default(),
            instruction_sources: Vec::new(),
            status_scroll: None,
            help: false,
            session_dir: None,
            session_path: None,
            session_id: String::new(),
            picker: None,
            config: Config::default(),
            provider_form: None,
            model_picker: None,
            slash_selected: 0,
            provider_picker: None,
            cancel_turn: None,
            context_usage: None,
            approval: None,
        };
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let screen = |terminal: &Terminal<TestBackend>| {
            terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>()
        };
        assert!(screen(&terminal).contains("Line-39"));

        for _ in 0..100 {
            handle_mouse(&mut app, MouseEventKind::ScrollUp);
        }
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        assert!(screen(&terminal).contains("Line-00"));
        assert_eq!(app.scroll.offset, app.scroll.max);

        for _ in 0..100 {
            handle_mouse(&mut app, MouseEventKind::ScrollDown);
        }
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        assert!(screen(&terminal).contains("Line-39"));
        assert_eq!(app.scroll.offset, 0);
    }

    #[test]
    fn streaming_does_not_move_the_reader_away_from_history() {
        let mut terminal = Terminal::new(TestBackend::new(60, 14)).unwrap();
        let mut app = App {
            model: "test".into(),
            cwd: "project".into(),
            messages: vec![Message {
                role: Role::Assistant,
                text: (0..20).map(|n| format!("Line-{n:02}\n\n")).collect(),
            }],
            input: String::new(),
            cursor: 0,
            plan: None,
            compacting: false,
            busy: true,
            task_terminal: None,
            context_access: None,
            context_refs: Vec::new(),
            context_picker: None,
            copy_selection: None,
            work: Default::default(),
            scroll: ScrollState::default(),
            instruction_sources: Vec::new(),
            status_scroll: None,
            help: false,
            session_dir: None,
            session_path: None,
            session_id: String::new(),
            picker: None,
            config: Config::default(),
            provider_form: None,
            model_picker: None,
            slash_selected: 0,
            provider_picker: None,
            cancel_turn: None,
            context_usage: None,
            approval: None,
        };
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        handle_mouse(&mut app, MouseEventKind::ScrollUp);
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let before = terminal.backend().buffer().clone();
        app.receive(UiEvent::Delta("Line-new\n\n".into()));
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        assert_eq!(&before, terminal.backend().buffer());
    }
}
