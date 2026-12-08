//! Rendering of the dashboard: the sidebar, the page header and the pane.
//!
//! The layout is the one of a modern desktop tool: a fixed sidebar with the
//! navigation, a header that names the page and shows the state of the run,
//! and a content area that is built from cards.

use iced::widget::{button, column, container, row, scrollable, space, text};
use iced::{Alignment, Length};

use crate::app::{Message, State, Tab};
use crate::panes::{artifacts, findings, history, launch, memory, monitor, provider};
use crate::theme::{self, AppColumn, AppElement, AppRow, Palette};

/// The width of the sidebar.
const SIDEBAR: f32 = 208.0;

/// The whole window content.
#[must_use]
pub fn view(state: &State) -> AppElement<'_> {
    row![
        container(sidebar(state)).width(Length::Fixed(SIDEBAR)),
        column![header(state), content(state)].spacing(0),
    ]
    .spacing(0)
    .height(Length::Fill)
    .into()
}

/// The navigation sidebar.
fn sidebar(state: &State) -> AppElement<'_> {
    let mut nav: AppColumn<'_> = column![].spacing(2);
    for tab in Tab::ALL {
        let active = state.tab == tab;
        nav = nav.push(
            button(text(tab.title().to_owned()))
                .width(Length::Fill)
                .padding(iced::padding::horizontal(12).vertical(9))
                .style(theme::nav_style(active))
                .on_press(Message::SelectTab(tab)),
        );
    }

    let palette = state.palette();
    let footer = column![
        text(format!("run: {}", state.projection.run_name))
            .size(11)
            .color(theme::muted(palette)),
        text(format!("target: {}", state.projection.target))
            .size(11)
            .color(theme::muted(palette)),
        space::vertical().height(10.0),
        button(
            text(if state.theme_mode == theme::ThemeMode::Dark {
                "light theme"
            } else {
                "dark theme"
            })
            .size(11),
        )
        .width(Length::Fill)
        .padding(iced::padding::horizontal(12).vertical(7))
        .style(theme::ghost_style())
        .on_press(Message::ToggleTheme),
    ]
    .spacing(2);

    container(
        column![
            column![
                text("STRIX").size(19).color(palette.text),
                text("security dashboard")
                    .size(11)
                    .color(theme::muted(palette)),
            ]
            .spacing(0),
            space::vertical().height(18.0),
            nav,
            space::vertical().height(16.0),
            footer,
        ]
        .spacing(0)
        .height(Length::Fill),
    )
    .padding(iced::padding::horizontal(14).vertical(20))
    .style(|theme| iced::widget::container::Style {
        text_color: Some(theme.palette.text),
        background: Some(iced::Background::Color(theme.palette.surface)),
        border: iced::Border {
            color: theme.palette.border,
            width: 1.0,
            radius: 0.0.into(),
        },
        shadow: iced::Shadow::default(),
        snap: false,
    })
    .height(Length::Fill)
    .into()
}

/// The header of the content area.
fn header(state: &State) -> AppElement<'_> {
    let projection = &state.projection;
    let palette = state.palette();
    let status = projection.status.as_str();
    row![
        column![
            text(state.tab.title().to_owned()).size(22),
            text(subtitle(state)).size(12).color(theme::muted(palette)),
        ]
        .spacing(2),
        space::horizontal(),
        theme::stat(
            palette,
            "status",
            status,
            theme::status_color(palette, status)
        ),
        theme::stat(
            palette,
            "turns",
            &projection.turns.to_string(),
            palette.text
        ),
        theme::stat(
            palette,
            "tokens",
            &projection.usage.total_tokens.to_string(),
            palette.violet,
        ),
        theme::stat(
            palette,
            "elapsed",
            &format_elapsed(projection.elapsed_seconds()),
            palette.text,
        ),
    ]
    .spacing(12)
    .align_y(Alignment::Center)
    .padding(iced::padding::horizontal(24).vertical(18))
    .into()
}

/// The subtitle of the page.
fn subtitle(state: &State) -> String {
    match state.tab {
        Tab::Monitor => format!(
            "{} · {}",
            state.projection.target, state.projection.scan_mode
        ),
        Tab::Findings => format!("{} finding(s) in this run", state.projection.findings.len()),
        Tab::Launch => "start a new scan".to_owned(),
        Tab::Provider => "configure the local provider".to_owned(),
        Tab::History => "runs recorded under strix_runs".to_owned(),
        Tab::Artifacts => "files written by the selected run".to_owned(),
        Tab::Memory => "artifacts stored in SurrealDB".to_owned(),
    }
}

/// The visible pane.
fn content(state: &State) -> AppElement<'_> {
    let palette = state.palette();
    let pane: AppElement<'_> = match state.tab {
        Tab::Monitor => monitor::view(state),
        Tab::Findings => findings::view(&state.projection.findings, &state.findings, palette),
        Tab::Launch => launch::view(&state.wizard, state.run.is_some(), palette),
        Tab::Provider => provider::view(&state.provider, palette),
        Tab::History => history::view(&state.history, palette),
        Tab::Artifacts => artifacts::view(&state.artifacts, palette),
        Tab::Memory => memory::view(&state.memory, palette),
    };
    container(scrollable(pane).height(Length::Fill))
        .height(Length::Fill)
        .padding(iced::padding::horizontal(24).vertical(8))
        .into()
}

/// A key-value row inside a card.
#[must_use]
pub fn field<'a>(palette: &'static Palette, name: &str, value: &str) -> AppElement<'a> {
    row![
        text(name.to_owned())
            .size(12)
            .color(theme::muted(palette))
            .width(Length::Fixed(120.0)),
        text(value.to_owned()).size(13),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

/// A row of buttons.
#[must_use]
pub fn actions(buttons: Vec<AppElement<'_>>) -> AppRow<'_> {
    row(buttons).spacing(8).align_y(Alignment::Center)
}

/// A button with the quiet style.
#[must_use]
pub fn ghost(label: &str) -> iced::widget::Button<'_, Message, theme::AppTheme, iced::Renderer> {
    theme::app_button(theme::text(label.to_owned()))
        .padding(iced::padding::horizontal(12).vertical(7))
        .style(theme::ghost_style())
}

/// A primary button.
#[must_use]
pub fn primary(label: &str) -> iced::widget::Button<'_, Message, theme::AppTheme, iced::Renderer> {
    theme::app_button(theme::text(label.to_owned()))
        .padding(iced::padding::horizontal(14).vertical(7))
}

/// A formatted duration.
#[must_use]
pub fn format_elapsed(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let secs = seconds % 60;
    if hours > 0 {
        format!("{hours}h {minutes:02}m")
    } else {
        format!("{minutes}m {secs:02}s")
    }
}
