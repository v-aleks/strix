//! The monitor pane: status header, agent tree, activity feed, findings
//! summary and the control bar.

use iced::widget::{scrollable, space, table};
use iced::{Alignment, Font, Length};
use strix_tui::state::{Activity, FindingRow};
use strix_tui::RunStatus;

use crate::app::{activity_tail, Message, State};
use crate::theme::{self, AppColumn, AppElement, AppRow, Palette};
use crate::view::{field, ghost, primary};

/// The monitor pane.
#[must_use]
pub fn view(state: &State) -> AppElement<'_> {
    let palette = state.palette();
    if state.run.is_none() {
        let body: AppElement<'_> = theme::app_column(vec![
            theme::text("No scan is running").size(18).into(),
            theme::text("Open the Launch tab to start one.")
                .size(13)
                .color(theme::muted(palette))
                .into(),
        ])
        .spacing(8)
        .into();
        return theme::app_container(body)
            .padding(28)
            .style(card_style)
            .into();
    }

    let mut panes: Vec<AppElement<'_>> = vec![
        agents_card(state),
        theme::app_column(vec![space::vertical().height(16.0).into()]).into(),
        activity_card(state),
        theme::app_column(vec![space::vertical().height(16.0).into()]).into(),
        findings_card(state),
        theme::app_column(vec![space::vertical().height(16.0).into()]).into(),
        controls_card(state),
    ];
    panes.push(theme::app_column(vec![space::vertical().height(16.0).into()]).into());
    theme::app_column(panes).into()
}

/// The style of a card in the monitor.
fn card_style(theme: &theme::AppTheme) -> iced::widget::container::Style {
    iced::widget::container::Style {
        text_color: Some(theme.palette.text),
        background: Some(iced::Background::Color(theme.palette.surface)),
        border: iced::Border {
            color: theme.palette.border,
            width: 1.0,
            radius: 10.0.into(),
        },
        shadow: iced::Shadow::default(),
        snap: false,
    }
}

/// The style of a row inside the agent tree.
fn row_style(theme: &theme::AppTheme) -> iced::widget::container::Style {
    iced::widget::container::Style {
        text_color: Some(theme.palette.text),
        background: Some(iced::Background::Color(theme.palette.surface_alt)),
        border: iced::Border {
            color: theme.palette.border,
            width: 1.0,
            radius: 8.0.into(),
        },
        shadow: iced::Shadow::default(),
        snap: false,
    }
}

/// The agent tree.
fn agents_card(state: &State) -> AppElement<'_> {
    let palette = state.palette();
    let mut items: Vec<AppElement<'_>> = Vec::new();
    for agent in &state.projection.agents {
        let head: AppRow<'_> = theme::app_row(vec![
            theme::text(agent.name.clone())
                .font(Font::MONOSPACE)
                .size(13)
                .into(),
            space::horizontal().into(),
            theme::pill(&agent.status, agent_color(palette, &agent.status)),
        ])
        .spacing(8)
        .align_y(Alignment::Center);
        let body: AppColumn<'_> = theme::app_column(vec![
            head.into(),
            theme::text(agent.task.clone())
                .size(11)
                .color(theme::muted(palette))
                .into(),
        ])
        .spacing(2);
        let item: AppElement<'_> = theme::app_container(body)
            .padding(iced::padding::horizontal(12).vertical(10))
            .style(row_style)
            .width(Length::Fill)
            .into();
        items.push(item);
    }
    if items.is_empty() {
        items.push(
            theme::text("no agents yet")
                .size(12)
                .color(theme::muted(palette))
                .into(),
        );
    }
    let list: AppColumn<'_> = theme::app_column(items).spacing(8);
    let body: AppElement<'_> = theme::app_container(scrollable(list).height(Length::Fixed(180.0)))
        .width(Length::Fill)
        .into();
    theme::card(palette, "AGENT GRAPH", body)
}

/// The color of an agent status.
fn agent_color(palette: &'static Palette, status: &str) -> iced::Color {
    match status {
        "running" | "active" => palette.success,
        "waiting" => palette.warning,
        "failed" | "error" => palette.danger,
        "done" | "completed" | "finished" => palette.accent,
        _ => theme::muted(palette),
    }
}

/// The activity feed.
fn activity_card(state: &State) -> AppElement<'_> {
    let palette = state.palette();
    let channel = match state.projection.selected_agent.as_ref() {
        Some(agent) => format!("channel · {agent}"),
        None => "channel · all".to_owned(),
    };
    let header: AppRow<'_> = theme::app_row(vec![
        theme::text(channel)
            .size(11)
            .color(theme::muted(palette))
            .into(),
        space::horizontal().into(),
        ghost("next channel").into(),
    ])
    .spacing(8)
    .align_y(Alignment::Center);

    let mut items: Vec<AppElement<'_>> = Vec::new();
    for activity in activity_tail(&state.projection) {
        items.push(activity_line(activity, palette));
    }
    if items.is_empty() {
        items.push(
            theme::text("waiting for the agent…")
                .size(12)
                .color(theme::muted(palette))
                .into(),
        );
    }
    let list: AppColumn<'_> = theme::app_column(items).spacing(3);
    let feed: AppElement<'_> = theme::app_container(scrollable(list).height(Length::Fixed(320.0)))
        .width(Length::Fill)
        .into();
    let body: AppElement<'_> = theme::app_column(vec![header.into(), feed])
        .spacing(10)
        .into();
    theme::card(palette, "ACTIVITY", body)
}

/// One activity line.
fn activity_line<'a>(activity: &'a Activity, palette: &'static Palette) -> AppElement<'a> {
    let mark = match activity.success {
        Some(true) => "ok",
        Some(false) => "err",
        None => "",
    };
    let row: AppRow<'_> = theme::app_row(vec![
        theme::text(activity.time.clone())
            .font(Font::MONOSPACE)
            .size(11)
            .color(theme::muted(palette))
            .width(Length::Fixed(62.0))
            .into(),
        theme::text(format!("{:<9}", activity.kind))
            .font(Font::MONOSPACE)
            .size(11)
            .color(kind_color(activity, palette))
            .width(Length::Fixed(74.0))
            .into(),
        theme::text(preview(&activity.text, 160))
            .font(Font::MONOSPACE)
            .size(11)
            .into(),
        space::horizontal().into(),
        theme::pill(mark, kind_color(activity, palette)),
    ])
    .spacing(6)
    .align_y(Alignment::Center);
    row.into()
}

fn kind_color(activity: &Activity, palette: &'static Palette) -> iced::Color {
    match activity.kind.as_str() {
        "tool" => palette.warning,
        "result" => match activity.success {
            Some(true) => palette.success,
            Some(false) => palette.danger,
            None => theme::muted(palette),
        },
        "compaction" => palette.accent,
        "steer" => palette.violet,
        _ => theme::muted(palette),
    }
}

/// The findings summary.
fn findings_card(state: &State) -> AppElement<'_> {
    let palette = state.palette();
    let findings = state.projection.findings.clone();
    let content: AppElement<'_> = if findings.is_empty() {
        theme::text("no findings yet")
            .size(12)
            .color(theme::muted(palette))
            .into()
    } else {
        table(
            [
                table::column(iced::widget::text("Severity"), |finding: FindingRow| {
                    theme::pill(
                        &finding.severity,
                        theme::severity_color(palette, &finding.severity),
                    )
                }),
                table::column(iced::widget::text("Title"), |finding: FindingRow| {
                    iced::widget::text(finding.title.clone()).size(12)
                }),
                table::column(iced::widget::text("Target"), |finding: FindingRow| {
                    iced::widget::text(finding.target.clone())
                        .size(12)
                        .color(theme::muted(palette))
                }),
            ],
            findings,
        )
        .width(Length::Fill)
        .into()
    };
    theme::card(palette, "FINDINGS", content)
}

/// The control bar.
fn controls_card(state: &State) -> AppElement<'_> {
    let palette = state.palette();
    let mut buttons: Vec<AppElement<'_>> = Vec::new();
    if state.steer_input.is_some() {
        let buffer = state.steer_input.as_deref().unwrap_or_default().to_owned();
        buttons.push(
            iced::widget::text_input("Steer the agent…", &buffer)
                .on_input(Message::SteerChanged)
                .into(),
        );
        buttons.push(primary("Send").on_press(Message::SubmitSteer).into());
        buttons.push(ghost("Cancel").on_press(Message::CloseSteer).into());
    } else {
        let pause_label = if state.projection.status == RunStatus::Paused {
            "Resume"
        } else {
            "Pause"
        };
        buttons.push(ghost(pause_label).on_press(Message::TogglePause).into());
        buttons.push(ghost("Stop").on_press(Message::StopRun).into());
        buttons.push(primary("Steer").on_press(Message::OpenSteer).into());
    }
    let bar: AppRow<'_> = theme::app_row(buttons)
        .spacing(8)
        .align_y(Alignment::Center);

    let status = if let Some(outcome) = &state.outcome {
        format!(
            "stopped · {} · {} turn(s) · {} tokens",
            outcome.stop.as_str(),
            outcome.turns,
            outcome.usage.total_tokens
        )
    } else if let Some(error) = &state.worker_error {
        format!("error · {error}")
    } else {
        format!(
            "turn {}/{} · {} tokens",
            state.projection.turns, state.projection.max_turns, state.projection.usage.total_tokens
        )
    };

    let body: AppElement<'_> =
        theme::app_column(vec![bar.into(), field(palette, "state", &status)])
            .spacing(10)
            .into();
    theme::card(palette, "CONTROL", body)
}

/// A short preview of a text.
fn preview(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        let head: String = text.chars().take(max).collect();
        format!("{head}…")
    }
}
