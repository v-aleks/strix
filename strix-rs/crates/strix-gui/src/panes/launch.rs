//! The launch wizard: the fields of a scan and the button that starts it.

use iced::widget::{button, checkbox, column, container, row, text, text_input};
use iced::{Element, Length};

use crate::app::Message;
use crate::theme;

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
        let _ = &self.max_turns;
        request.instruction = (!instruction.is_empty()).then(|| instruction.to_owned());
        request.max_turns = Some(self.max_turns);
        request.budget_tokens = (self.budget_tokens > 0).then_some(self.budget_tokens);
        request.sandbox = self.sandbox;
        request.want_activity = true;
        Ok(request)
    }
}

/// The launch pane.
#[must_use]
pub fn view(state: &WizardState, busy: bool) -> Element<'_, Message> {
    let scan_row = row![
        text("Scan mode").size(13),
        button("quick").on_press(Message::WizardChanged(
            WizardField::ScanMode,
            "quick".to_owned()
        )),
        button("standard").on_press(Message::WizardChanged(
            WizardField::ScanMode,
            "standard".to_owned()
        )),
        button("deep").on_press(Message::WizardChanged(
            WizardField::ScanMode,
            "deep".to_owned()
        )),
        text(format!("(now: {})", state.scan_mode))
            .size(12)
            .color(theme::muted()),
    ]
    .spacing(6);

    let scope_row = row![
        text("Scope mode").size(13),
        button("auto").on_press(Message::WizardChanged(
            WizardField::ScopeMode,
            "auto".to_owned()
        )),
        button("diff").on_press(Message::WizardChanged(
            WizardField::ScopeMode,
            "diff".to_owned()
        )),
        button("full").on_press(Message::WizardChanged(
            WizardField::ScopeMode,
            "full".to_owned()
        )),
        text(format!("(now: {})", state.scope_mode))
            .size(12)
            .color(theme::muted()),
    ]
    .spacing(6);

    let mut form = column![
        text("Target").size(13),
        text_input("https://example.com", &state.target)
            .on_input(|value| Message::WizardChanged(WizardField::Target, value)),
        text("Run name (optional)").size(13),
        text_input("run-name", &state.run_name)
            .on_input(|value| Message::WizardChanged(WizardField::RunName, value)),
        scan_row,
        scope_row,
        text("Instructions (optional)").size(13),
        text_input("focus on the login flow", &state.instruction)
            .on_input(|value| Message::WizardChanged(WizardField::Instruction, value)),
        text("Token budget (0 = unlimited)").size(13),
        text_input("0", &state.budget_tokens.to_string())
            .on_input(|value| Message::WizardChanged(WizardField::Budget, value)),
        checkbox(state.sandbox)
            .label("run in the Docker sandbox")
            .on_toggle(|value| { Message::WizardChanged(WizardField::Sandbox, value.to_string()) }),
    ]
    .spacing(6);

    if let Some(error) = &state.error {
        form = form.push(
            text(error.clone())
                .size(12)
                .color(theme::severity_color("high")),
        );
    }

    let mut actions = row![].spacing(8);
    if busy {
        actions = actions.push(text("preparing the run…").size(12).color(theme::muted()));
    } else {
        actions = actions.push(button("Start scan").on_press(Message::StartScan));
    }
    form = form.push(actions);

    container(form).height(Length::Fill).into()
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
