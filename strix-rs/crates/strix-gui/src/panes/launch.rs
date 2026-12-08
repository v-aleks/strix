//! The launch wizard: the fields of a scan and the button that starts it.

use iced::widget::{button, checkbox, space};
use iced::Alignment;

use crate::app::Message;
use crate::theme::{self, AppColumn, AppElement, AppRow, Palette};
use crate::view::{field, ghost, primary};

/// The fields of the wizard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WizardField {
    /// The target of the scan.
    Target,
    /// The run name; also the directory under `strix_runs/`.
    RunName,
    /// Custom instructions.
    Instruction,
    /// The token budget.
    Budget,
    /// The scan mode.
    ScanMode,
    /// The scope mode.
    ScopeMode,
    /// Whether the agent runs inside the Docker sandbox.
    Sandbox,
}

/// The scan modes the wizard offers.
pub const SCAN_MODES: [&str; 3] = ["quick", "standard", "deep"];

/// The scope modes the wizard offers.
pub const SCOPE_MODES: [&str; 3] = ["auto", "diff", "full"];

/// The launch wizard state.
#[derive(Debug, Clone)]
pub struct WizardState {
    /// The target of the scan.
    pub target: String,
    /// The run name.
    pub run_name: String,
    /// The scan mode.
    pub scan_mode: String,
    /// The scope mode.
    pub scope_mode: String,
    /// Custom instructions.
    pub instruction: String,
    /// The maximum number of turns.
    pub max_turns: u32,
    /// The token budget; zero means "no budget".
    pub budget_tokens: u64,
    /// Whether the agent runs inside the Docker sandbox.
    pub sandbox: bool,
    /// The validation error of the last attempt.
    pub error: Option<String>,
}

impl Default for WizardState {
    fn default() -> Self {
        Self {
            target: String::new(),
            run_name: String::new(),
            scan_mode: "quick".to_owned(),
            scope_mode: "auto".to_owned(),
            instruction: String::new(),
            max_turns: 40,
            budget_tokens: 0,
            sandbox: false,
            error: None,
        }
    }
}

impl WizardState {
    /// Apply a field change.
    pub fn set(&mut self, field: WizardField, value: String) {
        match field {
            WizardField::Target => self.target = value,
            WizardField::RunName => self.run_name = value,
            WizardField::Instruction => self.instruction = value,
            WizardField::Budget => {
                self.budget_tokens = value.trim().parse().unwrap_or(0);
            }
            WizardField::ScanMode => self.scan_mode = value,
            WizardField::ScopeMode => self.scope_mode = value,
            WizardField::Sandbox => self.sandbox = value == "true",
        }
    }

    /// Validate the wizard and build the run request.
    ///
    /// # Errors
    ///
    /// Returns a message when the target is missing or a mode is unknown.
    pub fn to_request(&self) -> Result<strix_run::RunRequest, String> {
        let target = self.target.trim();
        if target.is_empty() {
            return Err("a target is required".to_owned());
        }
        if !SCAN_MODES.contains(&self.scan_mode.as_str()) {
            return Err(format!("unknown scan mode: {}", self.scan_mode));
        }
        if !SCOPE_MODES.contains(&self.scope_mode.as_str()) {
            return Err(format!("unknown scope mode: {}", self.scope_mode));
        }
        let instruction = self.instruction.trim();
        let mut request = strix_run::RunRequest::scan(target);
        let run_name = self.run_name.trim();
        request.run_name = (!run_name.is_empty()).then(|| run_name.to_owned());
        request.scan_mode.clone_from(&self.scan_mode);
        request.scope_mode.clone_from(&self.scope_mode);
        request.instruction = (!instruction.is_empty()).then(|| instruction.to_owned());
        request.max_turns = Some(self.max_turns);
        request.budget_tokens = (self.budget_tokens > 0).then_some(self.budget_tokens);
        request.sandbox = self.sandbox;
        request.want_activity = true;
        Ok(request)
    }
}

/// A group of choices.
fn choices<'a>(
    palette: &'static Palette,
    name: &str,
    options: &[&str],
    current: &str,
    field: WizardField,
) -> AppElement<'a> {
    let mut buttons: Vec<AppElement<'a>> = vec![theme::text(name.to_owned())
        .size(12)
        .color(theme::muted(palette))
        .into()];
    for option in options {
        let active = *option == current;
        let button = if active {
            button(theme::text((*option).to_owned()))
                .style(theme::primary_style())
                .on_press(Message::WizardChanged(field, (*option).to_owned()))
        } else {
            button(theme::text((*option).to_owned()))
                .style(theme::ghost_style())
                .on_press(Message::WizardChanged(field, (*option).to_owned()))
        };
        buttons.push(button.into());
    }
    let row: AppRow<'a> = theme::app_row(buttons)
        .spacing(8)
        .align_y(Alignment::Center);
    row.into()
}

/// The launch pane.
#[must_use]
pub fn view<'a>(state: &'a WizardState, busy: bool, palette: &'static Palette) -> AppElement<'a> {
    let mut items: Vec<AppElement<'_>> = vec![
        theme::text("Target")
            .size(12)
            .color(theme::muted(palette))
            .into(),
        iced::widget::text_input("https://example.com", &state.target)
            .on_input(|value| Message::WizardChanged(WizardField::Target, value))
            .into(),
        theme::text("Run name")
            .size(12)
            .color(theme::muted(palette))
            .into(),
        iced::widget::text_input("run-name", &state.run_name)
            .on_input(|value| Message::WizardChanged(WizardField::RunName, value))
            .into(),
        choices(
            palette,
            "Scan mode",
            &SCAN_MODES,
            &state.scan_mode,
            WizardField::ScanMode,
        ),
        choices(
            palette,
            "Scope mode",
            &SCOPE_MODES,
            &state.scope_mode,
            WizardField::ScopeMode,
        ),
        theme::text("Instructions")
            .size(12)
            .color(theme::muted(palette))
            .into(),
        iced::widget::text_input("focus on the login flow", &state.instruction)
            .on_input(|value| Message::WizardChanged(WizardField::Instruction, value))
            .into(),
        theme::text("Token budget")
            .size(12)
            .color(theme::muted(palette))
            .into(),
        iced::widget::text_input("0 — unlimited", &state.budget_tokens.to_string())
            .on_input(|value| Message::WizardChanged(WizardField::Budget, value))
            .into(),
        checkbox(state.sandbox)
            .label("run inside the Docker sandbox")
            .on_toggle(|value| Message::WizardChanged(WizardField::Sandbox, value.to_string()))
            .into(),
        space::vertical().height(8.0).into(),
    ];

    if let Some(error) = &state.error {
        items.push(
            theme::text(error.clone())
                .size(12)
                .color(palette.danger)
                .into(),
        );
    }

    let mut buttons: Vec<AppElement<'_>> = Vec::new();
    if busy {
        buttons.push(
            theme::text("preparing the run…")
                .size(12)
                .color(theme::muted(palette))
                .into(),
        );
    } else {
        buttons.push(primary("Start scan").on_press(Message::StartScan).into());
    }
    let bar: AppRow<'_> = theme::app_row(buttons)
        .spacing(8)
        .align_y(Alignment::Center);
    items.push(bar.into());

    items.push(field(palette, "max turns", &state.max_turns.to_string()));

    let body: AppColumn<'_> = theme::app_column(items).spacing(10);
    theme::card(palette, "NEW SCAN", body.into())
}

/// A ghost button that is not bound to a message.
#[must_use]
pub fn hint(label: &str) -> AppElement<'_> {
    ghost(label).into()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn a_missing_target_is_rejected() {
        let wizard = WizardState::default();
        let error = wizard.to_request().expect_err("error");
        assert!(error.contains("target"));
    }

    #[test]
    fn a_valid_wizard_builds_a_request() {
        let wizard = WizardState {
            target: "https://example.test".to_owned(),
            scan_mode: "deep".to_owned(),
            scope_mode: "diff".to_owned(),
            budget_tokens: 4096,
            max_turns: 12,
            ..WizardState::default()
        };
        let request = wizard.to_request().expect("request");
        assert_eq!(request.target.as_deref(), Some("https://example.test"));
        assert_eq!(request.scan_mode, "deep");
        assert_eq!(request.scope_mode, "diff");
        assert_eq!(request.budget_tokens, Some(4096));
        assert_eq!(request.max_turns, Some(12));
        assert!(request.want_activity);
    }

    #[test]
    fn an_unknown_mode_is_rejected() {
        let wizard = WizardState {
            target: "example.test".to_owned(),
            scan_mode: "turbo".to_owned(),
            ..WizardState::default()
        };
        assert!(wizard.to_request().is_err());
    }

    #[test]
    fn the_budget_field_ignores_garbage() {
        let mut wizard = WizardState::default();
        wizard.set(WizardField::Budget, "not a number".to_owned());
        assert_eq!(wizard.budget_tokens, 0);
        wizard.set(WizardField::Budget, " 512 ".to_owned());
        assert_eq!(wizard.budget_tokens, 512);
    }

    #[test]
    fn the_sandbox_toggle_is_parsed() {
        let mut wizard = WizardState::default();
        wizard.set(WizardField::Sandbox, "true".to_owned());
        assert!(wizard.sandbox);
        wizard.set(WizardField::Sandbox, "false".to_owned());
        assert!(!wizard.sandbox);
    }
}
