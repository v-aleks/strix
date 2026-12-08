//! The findings inspector: a sortable table and the detail of one finding.

use iced::widget::{button, column, container, markdown, row, scrollable, table, text, Row};
use iced::{Element, Length};
use strix_tui::state::FindingRow;

use crate::app::Message;
use crate::theme;

/// How the findings table is ordered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortKey {
    /// By severity, most severe first.
    #[default]
    Severity,
    /// By title.
    Title,
    /// By target.
    Target,
}

/// The findings inspector state.
#[derive(Debug, Default)]
pub struct FindingsState {
    /// The selected row.
    pub selected: Option<usize>,
    /// The current ordering.
    pub sort: SortKey,
    /// The rendered detail of the selected finding.
    pub detail: Option<markdown::Content>,
}

impl FindingsState {
    /// Select a row and render its detail.
    pub fn select(&mut self, index: usize) {
        self.selected = Some(index);
        self.detail = None;
    }

    /// Render the detail of the selected finding.
    pub fn render_detail(&mut self, findings: &[FindingRow]) {
        let Some(finding) = self.selected.and_then(|index| findings.get(index)) else {
            self.detail = None;
            return;
        };
        self.detail = Some(markdown::Content::parse(&detail_markdown(finding)));
    }
}

/// The markdown of one finding.
fn detail_markdown(finding: &FindingRow) -> String {
    format!(
        "### {}\n\n**Severity:** {}\n\n**Target:** {}\n\n**Id:** {}\n",
        finding.title, finding.severity, finding.target, finding.id,
    )
}

/// The severity order, most severe first.
const SEVERITY_ORDER: [&str; 5] = ["critical", "high", "medium", "low", "info"];

/// The rank of a severity label.
fn severity_rank(severity: &str) -> usize {
    SEVERITY_ORDER
        .iter()
        .position(|known| *known == severity)
        .unwrap_or(SEVERITY_ORDER.len())
}

/// Sort the findings for display.
#[must_use]
pub fn ordered(findings: &[FindingRow], sort: SortKey) -> Vec<FindingRow> {
    let mut sorted = findings.to_vec();
    match sort {
        SortKey::Severity => {
            sorted.sort_by(|left, right| {
                severity_rank(&left.severity)
                    .cmp(&severity_rank(&right.severity))
                    .then_with(|| left.title.cmp(&right.title))
            });
        }
        SortKey::Title => sorted.sort_by(|left, right| left.title.cmp(&right.title)),
        SortKey::Target => {
            sorted.sort_by(|left, right| left.target.cmp(&right.target));
        }
    }
    sorted
}

/// The findings pane.
#[must_use]
pub fn view<'a>(findings: &'a [FindingRow], state: &'a FindingsState) -> Element<'a, Message> {
    let rows = ordered(findings, state.sort);
    let table_view: Element<'_, Message> = if rows.is_empty() {
        container(text("no findings yet").size(12).color(theme::muted()))
            .width(Length::Fill)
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
            rows.clone(),
        )
        .width(Length::Fill)
        .into()
    };

    let detail: Element<'a, Message> = match &state.detail {
        Some(content) => markdown::view(
            content.items(),
            markdown::Settings::with_style(markdown::Style::from_palette(
                iced::Theme::Dark.palette(),
            )),
        )
        .map(Message::LinkClicked),
        None => container(
            column![text("Select a finding to see its report.")
                .size(12)
                .color(theme::muted())]
            .spacing(4),
        )
        .width(Length::Fill)
        .into(),
    };

    let sort_bar: Row<'_, Message> = row![
        text("sort:").size(12).color(theme::muted()),
        button("severity").on_press(Message::SortFindings(SortKey::Severity)),
        button("title").on_press(Message::SortFindings(SortKey::Title)),
        button("target").on_press(Message::SortFindings(SortKey::Target)),
        text(format!("{} finding(s)", rows.len()))
            .size(12)
            .color(theme::muted()),
    ]
    .spacing(6)
    .align_y(iced::Alignment::Center);

    column![
        sort_bar,
        container(scrollable(table_view).height(Length::FillPortion(45)))
            .height(Length::FillPortion(45)),
        container(scrollable(detail).height(Length::FillPortion(55)))
            .height(Length::FillPortion(55)),
    ]
    .spacing(6)
    .height(Length::Fill)
    .into()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    fn finding(id: &str, severity: &str, title: &str) -> FindingRow {
        FindingRow {
            id: id.to_owned(),
            severity: severity.to_owned(),
            title: title.to_owned(),
            target: "https://example.test".to_owned(),
        }
    }

    #[test]
    fn findings_are_sorted_by_severity() {
        let findings = vec![
            finding("1", "low", "Low issue"),
            finding("2", "critical", "Critical issue"),
            finding("3", "medium", "Medium issue"),
        ];
        let sorted = ordered(&findings, SortKey::Severity);
        assert_eq!(sorted[0].severity, "critical");
        assert_eq!(sorted[1].severity, "medium");
        assert_eq!(sorted[2].severity, "low");
    }

    #[test]
    fn findings_are_sorted_by_title() {
        let findings = vec![
            finding("1", "low", "Beta"),
            finding("2", "critical", "Alpha"),
        ];
        let sorted = ordered(&findings, SortKey::Title);
        assert_eq!(sorted[0].title, "Alpha");
    }

    #[test]
    fn an_unknown_severity_sorts_last() {
        let findings = vec![
            finding("1", "weird", "Unknown"),
            finding("2", "high", "High"),
        ];
        let sorted = ordered(&findings, SortKey::Severity);
        assert_eq!(sorted[0].severity, "high");
        assert_eq!(sorted[1].severity, "weird");
    }
}
