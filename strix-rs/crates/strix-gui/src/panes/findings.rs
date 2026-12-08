//! The findings inspector: a sortable table and the detail of one finding.

use iced::widget::{button, markdown, scrollable, space, table};
use iced::{Alignment, Length};
use strix_tui::state::FindingRow;

use crate::app::Message;
use crate::theme::{self, AppColumn, AppElement, AppRow, Palette};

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
pub fn view<'a>(
    findings: &'a [FindingRow],
    state: &'a FindingsState,
    palette: &'static Palette,
) -> AppElement<'a> {
    let rows = ordered(findings, state.sort);

    let sort_bar: AppRow<'a> = theme::app_row(vec![
        theme::text("sort")
            .size(11)
            .color(theme::muted(palette))
            .into(),
        button(theme::text("severity".to_owned()))
            .style(theme::ghost_style())
            .on_press(Message::SortFindings(SortKey::Severity))
            .into(),
        button(theme::text("title".to_owned()))
            .style(theme::ghost_style())
            .on_press(Message::SortFindings(SortKey::Title))
            .into(),
        button(theme::text("target".to_owned()))
            .style(theme::ghost_style())
            .on_press(Message::SortFindings(SortKey::Target))
            .into(),
        space::horizontal().into(),
        theme::text(format!("{} finding(s)", rows.len()))
            .size(11)
            .color(theme::muted(palette))
            .into(),
    ])
    .spacing(8)
    .align_y(Alignment::Center);

    let table_view: AppElement<'a> = if rows.is_empty() {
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
                    iced::widget::text(finding.title.clone()).size(13)
                }),
                table::column(iced::widget::text("Target"), |finding: FindingRow| {
                    iced::widget::text(finding.target.clone())
                        .size(12)
                        .color(theme::muted(palette))
                }),
            ],
            rows.clone(),
        )
        .width(Length::Fill)
        .into()
    };

    let detail: AppElement<'a> = match &state.detail {
        Some(content) => markdown::view(
            content.items(),
            markdown::Settings::with_style(markdown::Style::from_palette(if palette.is_light() {
                iced::Theme::Light.palette()
            } else {
                iced::Theme::Dark.palette()
            })),
        )
        .map(Message::LinkClicked),
        None => theme::app_column(vec![theme::text("Select a finding to see its report.")
            .size(12)
            .color(theme::muted(palette))
            .into()])
        .into(),
    };

    let list: AppElement<'a> =
        theme::app_container(scrollable(table_view).height(Length::FillPortion(45)))
            .width(Length::Fill)
            .into();
    let report: AppElement<'a> =
        theme::app_container(scrollable(detail).height(Length::FillPortion(55)))
            .width(Length::Fill)
            .into();

    let body: AppColumn<'a> = theme::app_column(vec![sort_bar.into(), list, report]).spacing(12);

    theme::card(palette, "FINDINGS", body.into())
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
