//! htop-style rendering: one header, agents/activity split, findings, keys.

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
use ratatui::Frame;
use unicode_width::UnicodeWidthChar;

use crate::state::{Pane, TuiState};
use crate::theme::Theme;

const ACTIVITY_HEADER: &str = "ACTIVITY";
const FINDINGS_HEIGHT: u16 = 8;
const MIN_HEIGHT: u16 = 16;
const MIN_WIDTH: u16 = 60;

/// Draw one frame.
pub fn render(frame: &mut Frame<'_>, state: &TuiState, theme: Theme) {
    let area = frame.area();
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        let message = format!(
            "terminal too small: {}x{} (minimum {MIN_WIDTH}x{MIN_HEIGHT})",
            area.width, area.height
        );
        frame.render_widget(Paragraph::new(message), area);
        return;
    }

    let findings_height = if area.height >= 24 {
        FINDINGS_HEIGHT
    } else {
        0
    };
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(5),
        Constraint::Length(findings_height),
        Constraint::Length(1),
    ])
    .split(area);

    render_header(frame, rows[0], state, theme);
    let body =
        Layout::horizontal([Constraint::Percentage(35), Constraint::Percentage(65)]).split(rows[1]);
    render_agents(frame, body[0], state, theme);
    render_activity(frame, body[1], state, theme);
    if findings_height > 0 {
        render_findings(frame, rows[2], state, theme);
    }
    render_footer(frame, rows[3], state, theme);

    if state.help_open {
        render_help(frame, area, theme);
    }
}

fn render_header(frame: &mut Frame<'_>, area: Rect, state: &TuiState, theme: Theme) {
    let status = state.status.as_str();
    let tokens = if let Some(budget) = state.budget {
        format!("{}/{}", state.usage.total_tokens, budget)
    } else {
        state.usage.total_tokens.to_string()
    };
    let elapsed = format_elapsed(state.elapsed_seconds());
    let target_width = area.width.saturating_sub(52);
    let spans = vec![
        Span::styled(" STRIX ", bold()),
        Span::raw(format!(" {} ", clip(&state.target, target_width))),
        Span::styled(format!("[{}]", state.scan_mode), dim()),
        Span::styled(
            format!(" {status} "),
            Style::default().fg(theme.status_color(status)),
        ),
        Span::raw(format!(" {elapsed} ")),
        Span::raw(format!("turns {}/{} ", state.turns, state.max_turns)),
        Span::raw(format!("tok {tokens}")),
    ];
    let mut style = Style::default();
    if theme.color {
        style = style.bg(Color::DarkGray).fg(Color::White);
    }
    frame.render_widget(Paragraph::new(Line::from(spans)).style(style), area);
}

fn render_agents(frame: &mut Frame<'_>, area: Rect, state: &TuiState, theme: Theme) {
    let mut lines = vec![pane_title("AGENTS", state.agents.len(), area.width, theme)];
    let height = usize::from(area.height.saturating_sub(1));
    let start = usize::from(state.scroll[Pane::Agents as usize]).min(state.agents.len());
    for agent in state.agents.iter().skip(start).take(height) {
        let indent = "  ".repeat(agent.depth);
        let status_color = theme.status_color(&agent.status);
        let selected = state.focus == Pane::Agents && start == 0 && agent.depth == 0;
        lines.push(Line::from(vec![
            Span::raw(if selected { ">" } else { " " }),
            Span::raw(indent),
            Span::styled(
                format!("{} ", theme.bullet(&agent.status)),
                Style::default().fg(status_color),
            ),
            Span::styled(clip(&agent.name, area.width.saturating_sub(22)), bold()),
            Span::styled(format!(" ({})", agent.id), dim()),
            Span::styled(
                format!(" [{}]", agent.status),
                Style::default().fg(status_color),
            ),
        ]));
        if agent.depth == 0 && !agent.task.is_empty() {
            lines.push(Line::from(vec![
                Span::raw("   "),
                Span::styled(clip(&agent.task, area.width.saturating_sub(4)), dim()),
            ]));
        }
    }
    if state.agents.is_empty() {
        lines.push(Line::from(Span::styled("  (no agents yet)", dim())));
    }
    frame.render_widget(Paragraph::new(lines), area);
}

fn render_activity(frame: &mut Frame<'_>, area: Rect, state: &TuiState, theme: Theme) {
    let mut lines = vec![pane_title(
        ACTIVITY_HEADER,
        state.activities.len(),
        area.width,
        theme,
    )];
    let height = usize::from(area.height.saturating_sub(1));
    for activity in state.activity_slice(height) {
        let mark = match activity.success {
            Some(true) => "ok",
            Some(false) => "err",
            None => "..",
        };
        let mark_color = match activity.success {
            Some(true) => Color::Green,
            Some(false) => Color::Red,
            None => Color::Yellow,
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{} ", activity.time), dim()),
            Span::styled(
                format!("{} ", activity.kind),
                Style::default().fg(Color::Cyan),
            ),
            Span::styled(format!("{mark} "), Style::default().fg(mark_color)),
            Span::raw(clip(&activity.text, area.width.saturating_sub(22))),
        ]));
    }
    if state.activities.is_empty() {
        lines.push(Line::from(Span::styled("  waiting for events…", dim())));
    }
    frame.render_widget(Paragraph::new(lines), area);
}

fn render_findings(frame: &mut Frame<'_>, area: Rect, state: &TuiState, theme: Theme) {
    let critical = state
        .findings
        .iter()
        .filter(|f| f.severity == "critical")
        .count();
    let high = state
        .findings
        .iter()
        .filter(|f| f.severity == "high")
        .count();
    let title = format!(
        "FINDINGS ({})  critical {critical}  high {high}",
        state.findings.len()
    );
    let mut lines = vec![pane_title(&title, 0, area.width, theme)];
    let height = usize::from(area.height.saturating_sub(1));
    let start = usize::from(state.scroll[Pane::Findings as usize]).min(state.findings.len());
    for finding in state.findings.iter().skip(start).take(height) {
        lines.push(Line::from(vec![
            Span::styled(
                format!("{:8} ", finding.severity.to_uppercase()),
                Style::default().fg(theme.severity_color(&finding.severity)),
            ),
            Span::styled(format!("{} ", finding.id), dim()),
            Span::raw(clip(&finding.title, area.width.saturating_sub(24))),
            Span::styled(
                format!("  {}", clip(&finding.target, area.width / 3)),
                dim(),
            ),
        ]));
    }
    if state.findings.is_empty() {
        lines.push(Line::from(Span::styled("  none filed yet", dim())));
    }
    frame.render_widget(Paragraph::new(lines), area);
}

fn render_footer(frame: &mut Frame<'_>, area: Rect, state: &TuiState, theme: Theme) {
    let text = if let Some(buffer) = state.steer_input.as_ref() {
        Line::from(vec![
            Span::styled(" steer> ", Style::default().fg(Color::Cyan)),
            Span::raw(clip(buffer, area.width.saturating_sub(32))),
            Span::styled("_", Style::default().fg(Color::Cyan)),
            Span::styled("  Enter send  Esc cancel", dim()),
        ])
    } else {
        let keys = "q quit  p pause  s steer  Tab focus  j/k scroll  ? help";
        let mut spans = vec![Span::styled(keys, dim())];
        if !state.message.is_empty() {
            spans.push(Span::raw("  |  "));
            spans.push(Span::styled(state.message.clone(), dim()));
        }
        if let Some(error) = state.error.as_ref() {
            spans.push(Span::styled(
                format!("  {error}"),
                Style::default().fg(Color::Red),
            ));
        }
        Line::from(spans)
    };
    let style = if theme.color {
        Style::default().bg(Color::DarkGray).fg(Color::Gray)
    } else {
        Style::default()
    };
    frame.render_widget(Paragraph::new(text).style(style), area);
}

fn pane_title(title: &str, count: usize, width: u16, theme: Theme) -> Line<'static> {
    let text = if count > 0 {
        format!(" {title} ({count}) ")
    } else {
        format!(" {title} ")
    };
    let used = text.chars().count();
    let rule = theme.rule().repeat(usize::from(width).saturating_sub(used));
    Line::from(vec![Span::styled(
        format!("{text}{rule}"),
        Style::default().fg(Color::DarkGray),
    )])
}

fn render_help(frame: &mut Frame<'_>, area: Rect, theme: Theme) {
    let vertical = Layout::vertical([
        Constraint::Percentage(20),
        Constraint::Percentage(60),
        Constraint::Percentage(20),
    ])
    .split(area);
    let horizontal = Layout::horizontal([
        Constraint::Percentage(20),
        Constraint::Percentage(60),
        Constraint::Percentage(20),
    ])
    .split(vertical[1]);
    let popup = horizontal[1];
    frame.render_widget(Clear, popup);
    let keys = [
        "q, Ctrl-C   stop and leave",
        "p           pause / resume",
        "s           steer the running agent",
        "Tab         next pane (agents, activity, findings)",
        "Shift-Tab   previous pane",
        "j/k, arrows scroll the focused pane",
        "g/G, Home/End top / bottom",
        "?           this help",
        "Esc         close help or cancel steering",
    ];
    let lines: Vec<Line<'_>> = keys
        .iter()
        .map(|line| Line::from(Span::raw((*line).to_owned())))
        .collect();
    let block = Block::bordered()
        .title(" KEYS ")
        .border_style(Style::default().fg(Color::Cyan));
    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false })
            .style(if theme.color {
                Style::default().bg(Color::Black).fg(Color::White)
            } else {
                Style::default()
            }),
        popup,
    );
}

fn clip(text: &str, max: u16) -> String {
    let max = usize::from(max);
    if max == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut width = 0;
    for character in text.chars() {
        let char_width = UnicodeWidthChar::width(character).unwrap_or(0);
        if width + char_width > max.saturating_sub(1) {
            out.push('…');
            return out;
        }
        out.push(character);
        width += char_width;
    }
    out
}

fn format_elapsed(seconds: u64) -> String {
    let hours = seconds / 3_600;
    let minutes = (seconds % 3_600) / 60;
    let seconds = seconds % 60;
    if hours > 0 {
        format!("{hours:02}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

fn bold() -> Style {
    Style::default().add_modifier(Modifier::BOLD)
}

fn dim() -> Style {
    Style::default().fg(Color::Gray)
}

#[cfg(test)]
mod tests {
    use super::clip;

    #[test]
    fn long_text_is_clipped_with_an_ellipsis() {
        assert_eq!(clip("abcdefgh", 5), "abcd…");
        assert_eq!(clip("abc", 5), "abc");
        assert_eq!(clip("abcdef", 0), "");
    }
}
