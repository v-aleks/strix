//! The provider panel: what the engine is configured to talk to and whether
//! the server answers.

use iced::widget::{button, column, container, row, text};
use iced::{Element, Length};

use crate::app::Message;
use crate::theme;

/// The provider panel state.
#[derive(Debug, Default)]
pub struct ProviderState {
    /// The last check, when it succeeded.
    pub status: Option<strix_run::ProviderStatus>,
    /// The error of the last check.
    pub error: Option<String>,
    /// Whether a check is running.
    pub checking: bool,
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
pub fn view(state: &ProviderState) -> Element<'_, Message> {
    let mut rows = column![row![
        button("Check provider").on_press(Message::CheckProvider),
        text(if state.checking { "checking…" } else { "" })
            .size(12)
            .color(theme::muted()),
    ]
    .spacing(8)]
    .spacing(8);

    if let Some(error) = &state.error {
        rows = rows.push(
            text(format!("provider error: {error}"))
                .size(13)
                .color(theme::severity_color("high")),
        );
    }

    if let Some(status) = &state.status {
        let ready = status.report.is_ready();
        rows = rows
            .push(
                text(format!(
                    "{} — {}",
                    if ready { "ready" } else { "not ready" },
                    status.model
                ))
                .size(15)
                .color(if ready {
                    theme::status_color("running")
                } else {
                    theme::severity_color("high")
                }),
            )
            .push(text(format!("kind: {}", status.kind)).size(12))
            .push(text(format!("api base: {}", status.api_base)).size(12))
            .push(
                text(format!(
                    "context window: {} ({})",
                    status
                        .report
                        .context_window
                        .map_or_else(|| "unknown".to_owned(), |value| value.to_string()),
                    status
                        .report
                        .context_window_source
                        .clone()
                        .unwrap_or_else(|| "default".to_owned())
                ))
                .size(12),
            )
            .push(
                text(format!(
                    "models served: {}",
                    if status.report.available_models.is_empty() {
                        "unknown".to_owned()
                    } else {
                        status.report.available_models.join(", ")
                    }
                ))
                .size(12),
            )
            .push(
                text(format!(
                    "memory: {}",
                    if status.memory_enabled {
                        "enabled"
                    } else {
                        "disabled"
                    }
                ))
                .size(12),
            );
        for warning in &status.report.warnings {
            rows = rows.push(
                text(format!("warning: {warning}"))
                    .size(12)
                    .color(theme::muted()),
            );
        }
    } else if state.error.is_none() && !state.checking {
        rows = rows.push(
            text("No provider check yet.")
                .size(13)
                .color(theme::muted()),
        );
    }

    container(rows).height(Length::Fill).into()
}
