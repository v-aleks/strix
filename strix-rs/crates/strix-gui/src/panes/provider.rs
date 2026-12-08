//! The provider panel: what the engine is configured to talk to, whether the
//! server answers, and the editor that changes the configuration.
//!
//! The configuration is kept in a dotenv file, the same file the CLI reads.
//! Saving therefore configures the command line as well, and the editor is
//! the only place where a provider is set up.

use std::path::PathBuf;

use iced::widget::{button, checkbox, space};
use iced::Alignment;

use crate::app::Message;
use crate::theme::{self, AppColumn, AppElement, AppRow, Palette};
use crate::view::{field, ghost, primary};

/// The fields the provider editor holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderField {
    /// Which local server the engine talks to.
    Kind,
    /// The base URL of the OpenAI-compatible server.
    ApiBase,
    /// The model name as the server knows it.
    Model,
    /// The optional API key.
    ApiKey,
    /// Whether streamed responses are used.
    Streaming,
    /// Whether every turn must contain a tool call.
    ToolChoice,
    /// The per-request timeout, seconds.
    Timeout,
    /// Where the configuration is written.
    EnvPath,
}

/// The provider panel state.
#[derive(Debug, Default)]
pub struct ProviderState {
    /// The last check, when it succeeded.
    pub status: Option<strix_run::ProviderStatus>,
    /// The error of the last check.
    pub error: Option<String>,
    /// Whether a check is running.
    pub checking: bool,
    /// The editable configuration.
    pub form: ProviderForm,
    /// The message of the last save.
    pub saved: Option<String>,
}

/// The editable provider configuration.
#[derive(Debug, Clone)]
pub struct ProviderForm {
    /// Which local server the engine talks to.
    pub kind: String,
    /// The base URL of the OpenAI-compatible server.
    pub api_base: String,
    /// The model name as the server knows it.
    pub model: String,
    /// The optional API key.
    pub api_key: String,
    /// Whether streamed responses are used.
    pub streaming: bool,
    /// Whether every turn must contain a tool call.
    pub tool_choice: String,
    /// The per-request timeout, seconds.
    pub timeout_secs: String,
    /// The file the configuration is written to.
    pub env_path: PathBuf,
}

impl Default for ProviderForm {
    fn default() -> Self {
        Self {
            kind: "auto".to_owned(),
            api_base: strix_config::LLAMA_CPP_DEFAULT_API_BASE.to_owned(),
            model: String::new(),
            api_key: String::new(),
            streaming: true,
            tool_choice: "auto".to_owned(),
            timeout_secs: "300".to_owned(),
            env_path: PathBuf::from(".env"),
        }
    }
}

impl ProviderForm {
    /// Fill the form from the settings the engine resolved.
    #[must_use]
    pub fn from_settings(settings: &strix_config::Settings) -> Self {
        let mut form = Self {
            kind: settings.provider.kind.as_str().to_owned(),
            api_base: settings.provider.api_base.clone(),
            model: settings.provider.model.clone(),
            streaming: settings.provider.streaming,
            tool_choice: settings.provider.tool_choice.as_str().to_owned(),
            timeout_secs: settings.provider.timeout_secs.to_string(),
            ..Self::default()
        };
        if let Some(key) = settings.provider.api_key.as_ref() {
            form.api_key.clone_from(key);
        }
        form
    }

    /// Apply a field change.
    pub fn set(&mut self, field: ProviderField, value: String) {
        match field {
            ProviderField::Kind => self.kind = value,
            ProviderField::ApiBase => self.api_base = value,
            ProviderField::Model => self.model = value,
            ProviderField::ApiKey => self.api_key = value,
            ProviderField::Streaming => self.streaming = value == "true",
            ProviderField::ToolChoice => self.tool_choice = value,
            ProviderField::Timeout => self.timeout_secs = value,
            ProviderField::EnvPath => self.env_path = PathBuf::from(value),
        }
    }

    /// The provider settings the form describes.
    ///
    /// # Errors
    ///
    /// Returns a message when a field cannot be read.
    pub fn to_settings(
        &self,
        base: &strix_config::Settings,
    ) -> Result<strix_config::ProviderSettings, String> {
        let kind = strix_config::ProviderKind::parse(&self.kind)
            .ok_or_else(|| format!("unknown provider: {}", self.kind))?;
        let tool_choice = strix_config::ToolChoiceMode::parse(&self.tool_choice)
            .ok_or_else(|| format!("unknown tool choice: {}", self.tool_choice))?;
        let timeout_secs = self
            .timeout_secs
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("not a number: {}", self.timeout_secs))?;
        let model = self.model.trim();
        if model.is_empty() {
            return Err("a model is required".to_owned());
        }
        let mut provider = base.provider.clone();
        provider.kind = kind;
        provider.api_base = strix_config::normalize_api_base(&self.api_base);
        provider.api_base_explicit = true;
        model.clone_into(&mut provider.model);
        provider.api_key =
            (!self.api_key.trim().is_empty()).then(|| self.api_key.trim().to_owned());
        provider.streaming = self.streaming;
        provider.tool_choice = tool_choice;
        provider.timeout_secs = timeout_secs;
        Ok(provider)
    }

    /// The dotenv entries the form describes.
    ///
    /// # Errors
    ///
    /// Returns a message when a field cannot be read.
    pub fn to_env_entries(&self) -> Result<Vec<(String, String)>, String> {
        let kind = strix_config::ProviderKind::parse(&self.kind)
            .ok_or_else(|| format!("unknown provider: {}", self.kind))?;
        let tool_choice = strix_config::ToolChoiceMode::parse(&self.tool_choice)
            .ok_or_else(|| format!("unknown tool choice: {}", self.tool_choice))?;
        let timeout_secs = self
            .timeout_secs
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("not a number: {}", self.timeout_secs))?;
        let model = self.model.trim();
        if model.is_empty() {
            return Err("a model is required".to_owned());
        }
        let mut entries = vec![
            ("STRIX_LLM".to_owned(), model.to_owned()),
            ("STRIX_LLM_PROVIDER".to_owned(), kind.as_str().to_owned()),
            (
                "LLM_API_BASE".to_owned(),
                strix_config::normalize_api_base(&self.api_base),
            ),
            (
                "LLM_TOOL_CHOICE".to_owned(),
                tool_choice.as_str().to_owned(),
            ),
            ("LLM_TIMEOUT_SECS".to_owned(), timeout_secs.to_string()),
        ];
        if !self.api_key.trim().is_empty() {
            entries.push(("LLM_API_KEY".to_owned(), self.api_key.trim().to_owned()));
        }
        if !self.streaming {
            entries.push(("LLM_STREAMING".to_owned(), "false".to_owned()));
        }
        Ok(entries)
    }
}

impl ProviderState {
    /// Apply the result of a check.
    pub fn apply(&mut self, result: Result<strix_run::ProviderStatus, String>) {
        self.checking = false;
        match result {
            Ok(status) => {
                self.status = Some(status);
                self.error = None;
            }
            Err(error) => {
                self.error = Some(error);
            }
        }
    }
}

/// The provider pane.
#[must_use]
pub fn view<'a>(state: &'a ProviderState, palette: &'static Palette) -> AppElement<'a> {
    let editor = editor(state, palette);
    let status = status(state, palette);
    theme::app_column(vec![editor, space::vertical().height(16.0).into(), status]).into()
}

/// The editor of the provider configuration.
fn editor<'a>(state: &'a ProviderState, palette: &'static Palette) -> AppElement<'a> {
    let form = &state.form;
    let mut items: Vec<AppElement<'_>> = vec![
        kind_row(form, palette),
        theme::text("API base")
            .size(12)
            .color(theme::muted(palette))
            .into(),
        iced::widget::text_input("http://127.0.0.1:8080/v1", &form.api_base)
            .on_input(|value| Message::ProviderChanged(ProviderField::ApiBase, value))
            .into(),
        theme::text("Model")
            .size(12)
            .color(theme::muted(palette))
            .into(),
        iced::widget::text_input("qwen3-coder-30b", &form.model)
            .on_input(|value| Message::ProviderChanged(ProviderField::Model, value))
            .into(),
        theme::text("API key")
            .size(12)
            .color(theme::muted(palette))
            .into(),
        iced::widget::text_input("unset", &form.api_key)
            .on_input(|value| Message::ProviderChanged(ProviderField::ApiKey, value))
            .into(),
        tool_row(form, palette),
        checkbox(form.streaming)
            .label("stream responses")
            .on_toggle(|value| {
                Message::ProviderChanged(ProviderField::Streaming, value.to_string())
            })
            .into(),
        theme::text("Request timeout, seconds")
            .size(12)
            .color(theme::muted(palette))
            .into(),
        iced::widget::text_input("300", &form.timeout_secs)
            .on_input(|value| Message::ProviderChanged(ProviderField::Timeout, value))
            .into(),
        theme::text("Configuration file")
            .size(12)
            .color(theme::muted(palette))
            .into(),
        iced::widget::text_input(".env", &form.env_path.to_string_lossy())
            .on_input(|value| Message::ProviderChanged(ProviderField::EnvPath, value))
            .into(),
        space::vertical().height(8.0).into(),
    ];

    let mut buttons: Vec<AppElement<'_>> = vec![
        primary("Save").on_press(Message::SaveProvider).into(),
        ghost("Check").on_press(Message::CheckProvider).into(),
    ];
    if state.checking {
        buttons.push(
            theme::text("checking…")
                .size(12)
                .color(theme::muted(palette))
                .into(),
        );
    }
    let bar: AppRow<'_> = theme::app_row(buttons)
        .spacing(8)
        .align_y(Alignment::Center);
    items.push(bar.into());

    if let Some(saved) = &state.saved {
        items.push(
            theme::text(saved.clone())
                .size(12)
                .color(palette.accent)
                .into(),
        );
    }

    let body: AppColumn<'_> = theme::app_column(items).spacing(10);
    theme::card(palette, "PROVIDER", body.into())
}

/// The provider kind buttons.
fn kind_row<'a>(form: &'a ProviderForm, palette: &'static Palette) -> AppElement<'a> {
    let mut buttons: Vec<AppElement<'_>> = vec![theme::text("Provider")
        .size(12)
        .color(theme::muted(palette))
        .into()];
    for option in ["auto", "llama_cpp", "vllm"] {
        let active = form.kind == option;
        let button = if active {
            button(theme::text(option.to_owned()))
                .style(theme::primary_style())
                .on_press(Message::ProviderChanged(
                    ProviderField::Kind,
                    option.to_owned(),
                ))
        } else {
            button(theme::text(option.to_owned()))
                .style(theme::ghost_style())
                .on_press(Message::ProviderChanged(
                    ProviderField::Kind,
                    option.to_owned(),
                ))
        };
        buttons.push(button.into());
    }
    let row: AppRow<'_> = theme::app_row(buttons)
        .spacing(8)
        .align_y(Alignment::Center);
    row.into()
}

/// The tool choice buttons.
fn tool_row<'a>(form: &'a ProviderForm, palette: &'static Palette) -> AppElement<'a> {
    let mut buttons: Vec<AppElement<'_>> = vec![theme::text("Tool choice")
        .size(12)
        .color(theme::muted(palette))
        .into()];
    for option in ["auto", "required"] {
        let active = form.tool_choice == option;
        let button = if active {
            button(theme::text(option.to_owned()))
                .style(theme::primary_style())
                .on_press(Message::ProviderChanged(
                    ProviderField::ToolChoice,
                    option.to_owned(),
                ))
        } else {
            button(theme::text(option.to_owned()))
                .style(theme::ghost_style())
                .on_press(Message::ProviderChanged(
                    ProviderField::ToolChoice,
                    option.to_owned(),
                ))
        };
        buttons.push(button.into());
    }
    let row: AppRow<'_> = theme::app_row(buttons)
        .spacing(8)
        .align_y(Alignment::Center);
    row.into()
}

/// What the provider answered.
fn status<'a>(state: &'a ProviderState, palette: &'static Palette) -> AppElement<'a> {
    let mut items: Vec<AppElement<'_>> = Vec::new();

    if let Some(error) = &state.error {
        items.push(
            theme::text(format!("provider error: {error}"))
                .size(13)
                .color(palette.danger)
                .into(),
        );
    }

    if let Some(status) = &state.status {
        let ready = status.report.is_ready();
        items.push(
            theme::text(format!(
                "{} · {}",
                if ready { "ready" } else { "not ready" },
                status.model
            ))
            .size(16)
            .color(if ready {
                palette.success
            } else {
                palette.danger
            })
            .into(),
        );
        items.push(field(palette, "kind", &status.kind));
        items.push(field(palette, "api base", &status.api_base));
        items.push(field(
            palette,
            "context window",
            &format!(
                "{} ({})",
                status
                    .report
                    .context_window
                    .map_or_else(|| "unknown".to_owned(), |value| value.to_string()),
                status
                    .report
                    .context_window_source
                    .clone()
                    .unwrap_or_else(|| "default".to_owned())
            ),
        ));
        items.push(field(
            palette,
            "models served",
            &if status.report.available_models.is_empty() {
                "unknown".to_owned()
            } else {
                status.report.available_models.join(", ")
            },
        ));
        items.push(field(
            palette,
            "memory",
            if status.memory_enabled {
                "enabled"
            } else {
                "disabled"
            },
        ));
        for warning in &status.report.warnings {
            items.push(
                theme::text(format!("warning: {warning}"))
                    .size(11)
                    .color(theme::muted(palette))
                    .into(),
            );
        }
    } else if state.error.is_none() && !state.checking {
        items.push(
            theme::text("No provider check yet.")
                .size(13)
                .color(theme::muted(palette))
                .into(),
        );
    }

    let body: AppColumn<'_> = theme::app_column(items).spacing(8);
    theme::card(palette, "STATUS", body.into())
}
