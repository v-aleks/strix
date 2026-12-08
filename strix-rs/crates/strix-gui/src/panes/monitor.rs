//! The monitor pane: status header, agent tree, activity feed, findings
//! summary and the control bar.

use iced::widget::{
    button, column, container, row, scrollable, space, table, text, text_input, Row,
};
use iced::{Alignment, Element, Font, Length};
use strix_tui::state::{Activity, FindingRow};
use strix_tui::{RunStatus, TuiState};

use crate::app::{activity_tail, Message, State};
use crate::theme;

/// The monitor pane.
#[must_use]
pub fn view(state: &State) -> Element<'_, Message> {
    if state.run.is_none() {
        return container(
            column![
                text("No scan is running.").size(16),
                text("Use the Launch tab to start one.")
                    .size(13)
                    .color(theme::muted()),
            ]
            .spacing(6),
        )
        .height(Length::Fill)
        .into();
    }
    column![
        header(state),
        body(state),
        findings_summary(state),
        controls(state),
    ]
    .spacing(6)
    .height(Length::Fill)
    .into()
}

/// Status line: target, mode, status, elapsed, turns and tokens.
fn header(state: &State) -> Row<'_, Message> {
    let projection = &state.projection;
    row![
        text("STRIX").font(Font::MONOSPACE).size(16),
        text(projection.target.clone()).size(14),
        text(format!("[{}]", projection.scan_mode))
            .size(13)
            .color(theme::muted()),
        text(format!(" {}", projection.status.as_str()))
            .size(14)
            .color(theme::status_color(projection.status.as_str())),
        text(format!(" {}", format_elapsed(projection.elapsed_seconds())))
            .size(13)
            .color(theme::muted()),
        text(format!(
            "turns {}/{}",
            projection.turns, projection.max_turns
        ))
        .size(13),
        text(format!("tok {}", format_tokens(projection))).size(13),
    ]
    .spacing(10)
    .align_y(Alignment::Center)
}

/// Agent tree on the left, activity feed on the right.
fn body(state: &State) -> Row<'_, Message> {
    row![
        agents_pane(state, Length::FillPortion(35)),
        activity_pane(state, Length::FillPortion(65)),
    ]
    .spacing(10)
    .height(Length::Fill)
}

/// The agent tree pane.
fn agents_pane(state: &State, width: Length) -> Element<'_, Message> {
    let rows: Vec<Element<'_, Message>> = state
        .projection
        .agents
        .iter()
        .map(|agent| {
            let indent = "  ".repeat(agent.depth);
            column![
                text(format!("{indent}{} [{}]", agent.name, agent.status))
                    .font(Font::MONOSPACE)
                    .size(13),
                text(agent.task.clone()).size(11).color(theme::muted()),
            ]
            .spacing(0)
            .into()
        })
        .collect();
    container(scrollable(column(rows).spacing(4)).height(Length::Fill))
        .height(Length::Fill)
        .width(width)
        .into()
}

/// The activity feed pane with its channel picker.
fn activity_pane(state: &State, width: Length) -> Element<'_, Message> {
    let channel = match state.projection.selected_agent.as_ref() {
        Some(agent) => format!("channel: {agent}"),
        None => "channel: all".to_owned(),
    };
    let picker = row![
        text(channel).size(12).color(theme::muted()),
        button("next channel").on_press(Message::CycleChannel),
    ]
    .spacing(6)
    .align_y(Alignment::Center);
    let rows: Vec<Element<'_, Message>> = activity_tail(&state.projection)
        .iter()
        .map(|activity| activity_line(activity))
        .collect();
    container(
        column![
            picker,
            scrollable(column(rows).spacing(2)).height(Length::Fill),
        ]
        .spacing(4),
    )
    .height(Length::Fill)
    .width(width)
    .into()
}

/// One activity line.
fn activity_line(activity: &Activity) -> Element<'_, Message> {
    let mark = match activity.success {
        Some(true) => " [ok]",
        Some(false) => " [err]",
        None => "",
    };
    row![
        text(&activity.time)
            .font(Font::MONOSPACE)
            .size(12)
            .color(theme::muted()),
        text(format!("{}{}", activity.kind, mark))
            .font(Font::MONOSPACE)
            .size(12)
            .color(kind_color(activity)),
        text(preview(&activity.text, 200))
            .font(Font::MONOSPACE)
            .size(12),
    ]
    .spacing(6)
    .into()
}

fn kind_color(activity: &Activity) -> iced::Color {
    match activity.kind.as_str() {
        "tool" => iced::Color::from_rgb(0.90, 0.80, 0.40),
        "result" => match activity.success {
            Some(true) => iced::Color::from_rgb(0.45, 0.85, 0.50),
            Some(false) => iced::Color::from_rgb(0.95, 0.45, 0.40),
            None => theme::muted(),
        },
        "compaction" => iced::Color::from_rgb(0.50, 0.80, 0.90),
        "steer" => iced::Color::from_rgb(0.80, 0.60, 0.95),
        _ => theme::muted(),
    }
}

/// A compact findings summary; the table itself lives in the findings tab.
fn findings_summary(state: &State) -> Element<'_, Message> {
    let findings = &state.projection.findings;
    let content: Element<'_, Message> = if findings.is_empty() {
        text("no findings yet")
            .size(12)
            .color(theme::muted())
            .into()
    } else {
        table(
            [
                table::column(text("Severity"), |finding: FindingRow| {
                    text(finding.severity.clone()).color(theme::severity_color(&finding.severity))
                }),
                table::column(text("Title"), |finding: FindingRow| {
                    text(finding.title.clone())
                }),
                table::column(text("Target"), |finding: FindingRow| {
                    text(finding.target.clone())
                }),
            ],
            findings.clone(),
        )
        .width(Length::Fill)
        .into()
    };
    container(column![text("FINDINGS").size(12).color(theme::muted()), content,].spacing(4))
        .height(Length::Fixed(150.0))
        .into()
}

/// Control bar: pause/stop/steer buttons or the steering input, plus status.
fn controls(state: &State) -> Element<'_, Message> {
    let mut bar: Row<'_, Message> = row![].spacing(8);
    if state.steer_input.is_some() {
        let buffer = state.steer_input.as_deref().unwrap_or_default();
        bar = bar.push(text_input("Steer the agent…", buffer).on_input(Message::SteerChanged));
        bar = bar
            .push(button("Send").on_press(Message::SubmitSteer))
            .push(button("Cancel").on_press(Message::CloseSteer));
    } else {
        let pause_label = if state.projection.status == RunStatus::Paused {
            "Resume"
        } else {
            "Pause"
        };
        bar = bar
            .push(button(pause_label).on_press(Message::TogglePause))
            .push(button("Stop").on_press(Message::StopRun))
            .push(button("Steer").on_press(Message::OpenSteer));
    }
    let status = if let Some(outcome) = &state.outcome {
        format!(
            "stopped: {} after {} turn(s), {} tokens",
            outcome.stop.as_str(),
            outcome.turns,
            outcome.usage.total_tokens
        )
    } else if let Some(error) = &state.worker_error {
        format!("error: {error}")
    } else {
        state.message.clone()
    };
    container(
        row![
            bar,
            space::horizontal(),
            text(status).size(12).color(theme::muted())
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .into()
}

fn format_elapsed(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let secs = seconds % 60;
    if hours > 0 {
        format!("{hours}h {minutes:02}m {secs:02}s")
    } else {
        format!("{minutes:02}m {secs:02}s")
    }
}

fn format_tokens(projection: &TuiState) -> String {
    match projection.budget {
        Some(budget) => format!("{}/{}", projection.usage.total_tokens, budget),
        None => projection.usage.total_tokens.to_string(),
    }
}

fn preview(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        let head: String = text.chars().take(max).collect();
        format!("{head}…")
    }
}
