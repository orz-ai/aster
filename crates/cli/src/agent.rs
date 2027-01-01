use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{mpsc::Sender, Arc};

use anyhow::Result;
use backends::OpenAiProvider;
use domain::AgentEvent;
use runtime::{AgentEventHandler, CodingAgent};
use serde_json::json;
use storage::session::Session;

use crate::providers::{self, Config, Selection};
use crate::tui::UiEvent;

/// Connects the application layer to terminal-specific output.
pub struct Agent {
    inner: CodingAgent,
    model: String,
    config: Config,
    selection: Option<Selection>,
    selection_error: Option<String>,
    context_window_override: Option<usize>,
}

impl Agent {
    pub fn new(
        model: Option<String>,
        session: Session,
        session_dir: Option<PathBuf>,
        session_path: Option<PathBuf>,
        json_mode: bool,
        selected_tools: Vec<String>,
    ) -> Result<Self> {
        let config = Config::load()?;
        let saved_selection = session
            .model_selection
            .clone()
            .map(serde_json::from_value::<Selection>)
            .transpose()?;
        let mut selection = saved_selection.or_else(|| config.default.clone());
        if let (Some(selection), Some(override_model)) = (&mut selection, &model) {
            selection.model = override_model.clone();
        }
        let selected_provider = selection
            .as_ref()
            .map(|selection| provider_for(&config, selection));
        let selection_error = selected_provider
            .as_ref()
            .and_then(|result| result.as_ref().err())
            .map(|error| format!("{error:#}"));
        let fallback_model = model
            .clone()
            .or_else(|| std::env::var("OPENAI_MODEL").ok())
            .unwrap_or_else(|| "未配置模型".into());
        let provider: Arc<dyn domain::ModelProvider> = match selected_provider {
            Some(Ok(provider)) => provider,
            _ => Arc::new(OpenAiProvider::from_env(model)?),
        };
        let model = if let Some(error) = &selection_error {
            format!("配置失效: {error}")
        } else {
            selection
                .as_ref()
                .map(|s| s.model.clone())
                .unwrap_or(fallback_model)
        };
        let mut inner =
            CodingAgent::new(provider, session, session_dir, session_path, selected_tools);
        inner.set_event_handler(terminal_events(json_mode, None));
        if let Some(selection) = &selection {
            inner.session.model_selection = Some(serde_json::to_value(selection)?);
        }
        Ok(Self {
            inner,
            model,
            config,
            selection,
            selection_error,
            context_window_override: None,
        })
    }

    pub async fn turn(&mut self, prompt: &str) -> Result<()> {
        if let Some(error) = &self.selection_error {
            anyhow::bail!("{error}");
        }
        self.inner.turn(prompt).await
    }
    pub async fn turn_cancellable(
        &mut self,
        prompt: &str,
        cancel: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<bool> {
        if let Some(error) = &self.selection_error {
            anyhow::bail!("{error}");
        }
        self.inner.turn_cancellable(prompt, cancel).await
    }
    pub async fn turn_with_images(
        &mut self,
        prompt: &str,
        images: Vec<domain::ImageAttachment>,
        cancel: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<bool> {
        if let Some(error) = &self.selection_error {
            anyhow::bail!("{error}");
        }
        self.inner.turn_with_images(prompt, images, cancel).await
    }
    pub fn start_user_terminal(&mut self, command: &str) -> Result<String> {
        self.inner.start_user_terminal(command)
    }
    pub fn tasks(&mut self) -> &mut runtime::tasks::Tasks {
        self.inner.tasks()
    }
    pub fn undo(&mut self) -> Result<String> {
        self.inner.undo()
    }
    pub fn clear(&mut self) {
        self.inner.clear();
        self.inner.session.model_selection = self
            .selection
            .as_ref()
            .and_then(|s| serde_json::to_value(s).ok());
    }
    pub fn instruction_sources(&self) -> Vec<String> {
        self.inner.instruction_sources()
    }
    pub fn refresh_context(&mut self) {
        self.inner.refresh_context();
    }
    pub fn set_ui(&mut self, sender: Sender<UiEvent>) {
        let preview = sender.clone();
        self.inner.set_tool_preview(Arc::new(move |text| {
            let _ = preview.send(UiEvent::ToolPreview(text));
        }));
        self.inner
            .set_event_handler(terminal_events(false, Some(sender)));
    }
    pub fn set_approval_policy(&mut self, policy: runtime::ApprovalPolicy) {
        self.inner.set_approval_policy(policy);
    }
    pub fn set_context_window(&mut self, tokens: Option<usize>) {
        self.context_window_override = tokens;
        let metadata = self
            .selection
            .as_ref()
            .and_then(|s| self.config.context_window(s));
        self.inner.set_context_window(tokens.or(metadata));
    }
    pub fn file_access(&self) -> Option<runtime::FileAccess> {
        self.inner.file_access()
    }
    pub fn set_file_access(&mut self, access: runtime::FileAccess) {
        self.inner.set_file_access(access);
    }
    pub fn set_approval_handler(&mut self, handler: runtime::ApprovalHandler) {
        self.inner.set_approval_handler(handler);
    }
    pub fn catalog_provider_id(&self, requested: Option<&str>) -> Result<String> {
        self.config
            .catalog_provider_id(self.selection.as_ref(), requested)
    }
    pub fn reload_model_catalog(&mut self) -> Result<()> {
        self.config = Config::load()?;
        let metadata = self
            .selection
            .as_ref()
            .and_then(|s| self.config.context_window(s));
        self.inner
            .update_model_context_window(self.context_window_override.or(metadata));
        Ok(())
    }
    pub fn model(&self) -> &str {
        &self.model
    }
    pub fn cwd(&self) -> &Path {
        self.inner.cwd()
    }
    pub fn session(&self) -> &Session {
        &self.inner.session
    }

    pub fn session_dir(&self) -> Option<&Path> {
        self.inner.session_dir()
    }
    pub fn session_path(&self) -> Option<&Path> {
        self.inner.session_path()
    }
    pub fn switch_session(&mut self, path: &Path) -> Result<()> {
        self.inner.switch_session(path)?;
        if let Some(value) = self.inner.session.model_selection.clone() {
            let selection: Selection = serde_json::from_value(value)?;
            if let Err(error) = self.select_model(selection.clone()) {
                self.model = "配置失效".into();
                self.selection_error = Some(format!("{error:#}"));
                self.selection = Some(selection);
            }
        } else if self.config.default.is_some() {
            let selection = self.config.default.clone().unwrap();
            if let Err(error) = self.select_model(selection.clone()) {
                self.model = "配置失效".into();
                self.selection_error = Some(format!("{error:#}"));
                self.selection = Some(selection);
            }
        } else {
            let provider = OpenAiProvider::from_env(None)?;
            self.model = provider.model().to_owned();
            self.inner.set_untracked_provider(Arc::new(provider));
            self.inner.set_context_window(self.context_window_override);
            self.selection = None;
            self.selection_error = None;
        }
        Ok(())
    }

    pub fn config(&self) -> &Config {
        &self.config
    }
    pub fn reload_config(&mut self) -> Result<()> {
        self.config = Config::load()?;
        if let Some(selection) = self.selection.clone() {
            if let Err(error) = self.select_model(selection) {
                self.selection_error = Some(format!("{error:#}"));
                self.model = "配置失效".into();
            }
        }
        Ok(())
    }
    pub fn select_model(&mut self, selection: Selection) -> Result<()> {
        let provider = provider_for(&self.config, &selection)?;
        self.inner
            .set_provider(provider, serde_json::to_value(&selection)?)?;
        self.inner.set_context_window(
            self.context_window_override
                .or_else(|| self.config.context_window(&selection)),
        );
        self.model = format!(
            "{} / {}",
            self.config.resolve(&selection)?.name,
            selection.model
        );
        self.selection = Some(selection);
        self.selection_error = None;
        Ok(())
    }
    pub fn selection_error(&self) -> Option<&str> {
        self.selection_error.as_deref()
    }
}

pub(crate) fn provider_for(
    config: &Config,
    selection: &Selection,
) -> Result<Arc<dyn domain::ModelProvider>> {
    let info = config.resolve(selection)?;
    if info.kind == providers::ProviderKind::Chatgpt {
        crate::chatgpt::check_credentials(&info.id)?;
        return Ok(Arc::new(crate::chatgpt::ChatgptProvider {
            id: info.id.clone(),
            model: selection.model.clone(),
        }));
    }
    let key = if info.has_key {
        Some(providers::get_key(&info.id)?)
    } else {
        None
    };
    Ok(Arc::new(OpenAiProvider::new(
        selection.model.clone(),
        info.base_url.clone(),
        key,
    )?))
}

fn terminal_events(json_mode: bool, ui: Option<Sender<UiEvent>>) -> AgentEventHandler {
    Arc::new(move |event| match event {
        AgentEvent::PlanUpdated(plan) => {
            if let Some(ui) = &ui {
                let _ = ui.send(UiEvent::PlanUpdated(plan));
            } else if json_mode {
                println!("{}", json!({"type":"plan_updated","plan":plan}));
            } else {
                eprintln!("计划已更新：{} 项", plan.steps.len());
            }
        }
        AgentEvent::ContextCompacting(active) => {
            if let Some(ui) = &ui {
                let _ = ui.send(UiEvent::ContextCompacting(active));
            } else if json_mode {
                println!("{}", json!({"type":"context_compacting","active":active}));
            } else if active {
                eprintln!("正在压缩上下文…");
            }
        }
        AgentEvent::ContextUsage {
            billing,
            estimated_tokens,
            window,
            window_is_fallback,
            compacted,
            ..
        } => {
            if let Some(ui) = &ui {
                let _ = ui.send(UiEvent::ContextUsage(
                    billing,
                    estimated_tokens,
                    window,
                    window_is_fallback,
                    compacted,
                ));
            }
        }
        AgentEvent::TextDelta(text) => {
            if let Some(ui) = &ui {
                let _ = ui.send(UiEvent::Delta(text));
            } else if json_mode {
                println!("{}", json!({"type":"message_update","delta":text}));
            } else {
                print!("{text}");
                let _ = io::stdout().flush();
            }
        }
        AgentEvent::AssistantMessage {
            text,
            streamed,
            final_message,
        } => {
            if let Some(ui) = &ui {
                if !streamed && !text.is_empty() {
                    let _ = ui.send(UiEvent::Delta(text));
                }
            } else if json_mode {
                if final_message {
                    println!(
                        "{}",
                        json!({"type":"message_end","message":{"role":"assistant","content":text}})
                    );
                }
            } else if streamed {
                if !text.is_empty() {
                    println!();
                }
            } else if final_message {
                println!("{text}");
            } else if !text.is_empty() {
                eprintln!("{text}");
            }
        }
        AgentEvent::ToolStart {
            id,
            name,
            arguments,
        } => {
            if let Some(ui) = &ui {
                let _ = ui.send(UiEvent::ToolStart { name, arguments });
            } else if json_mode {
                println!(
                    "{}",
                    json!({"type":"tool_execution_start","tool_call_id":id,"tool_name":name,"arguments":arguments})
                );
            } else {
                eprintln!("\n▶ {name}: {arguments}");
            }
        }
        AgentEvent::ToolEnd {
            id,
            name,
            error,
            output,
        } => {
            if let Some(ui) = &ui {
                let _ = ui.send(UiEvent::ToolEnd { error, output });
            } else if json_mode {
                println!(
                    "{}",
                    json!({"type":"tool_execution_end","tool_call_id":id,"tool_name":name,"is_error":error,"output":output})
                );
            } else if error {
                eprintln!("{output}");
            }
        }
    })
}
