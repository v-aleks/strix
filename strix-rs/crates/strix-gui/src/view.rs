//! Rendering of the dashboard: the tab bar and the visible pane.

use iced::widget::{button, column, container, row, rule, text};
use iced::{Element, Length};

use crate::app::{Message, State, Tab};
use crate::panes::{artifacts, findings, history, launch, monitor, provider};
use crate::theme;

/// The whole window content.
#[must_use]
pub fn view(state: &State) -> Element<'_, Message> {
    container(
        column![tab_bar(state), rule::horizontal(1), pane(state),]
            .spacing(8)
            .height(Length::Fill),
    )
    .padding(12)
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

/// The tab bar.
fn tab_bar(state: &State) -> Element<'_, Message> {
    let mut bar = row![].spacing(6);
    for tab in Tab::ALL {
        let selected = state.tab == tab;
        let label = if selected {
            format!("▸ {}", tab.title())
        } else {
            tab.title().to_owned()
        };
        bar = bar.push(button(text(label)).on_press(Message::SelectTab(tab)));
    }
    bar = bar.push(
        text("Ctrl+P pause · Ctrl+S steer · Ctrl+Q stop · Tab next")
            .size(11)
            .color(theme::muted()),
    );
    bar.height(Length::Shrink).into()
}

/// The visible pane.
fn pane(state: &State) -> Element<'_, Message> {
    match state.tab {
        Tab::Monitor => monitor::view(state),
        Tab::Findings => findings::view(&state.projection.findings, &state.findings),
        Tab::Launch => launch::view(&state.wizard, state.run.is_some()),
        Tab::Provider => provider::view(&state.provider),
        Tab::History => history::view(&state.history),
        Tab::Artifacts => artifacts::view(&state.artifacts),
    }
}
