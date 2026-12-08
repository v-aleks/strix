//! The memory pane: the artifacts a scan wrote into its `SurrealDB` file.
//!
//! The store is embedded: the run keeps it in `strix_runs/<run>/memory` and
//! the dashboard opens that file directly, so no server has to run. The
//! embedded engine locks its directory while it is open, so the pane reports
//! a locked store instead of pretending it is empty.

use std::path::PathBuf;

use iced::widget::{button, scrollable, table};
use iced::{Alignment, Length};

use crate::app::Message;
use crate::theme::{self, AppColumn, AppElement, AppRow, Palette};

/// The tables the browser offers, in the order they are shown.
pub const TABLES: [&str; 14] = [
    "run",
    "agent",
    "message",
    "compaction",
    "tool_call",
    "tool_output",
    "finding",
    "coverage",
    "note",
    "todo",
    "threat_model",
    "http_exchange",
    "llm_request",
    "artifact",
];

/// The memory pane state.
#[derive(Debug, Default)]
pub struct MemoryState {
    /// Whether a store is open.
    pub open: bool,
    /// The run the store belongs to.
    pub run: Option<String>,
    /// The error of the last open.
    pub error: Option<String>,
    /// Whether a store is being opened.
    pub opening: bool,
    /// The table the rows belong to.
    pub table: String,
    /// The rows of the current table.
    pub rows: Vec<MemoryRow>,
    /// The number of records every table holds.
    pub counts: Vec<(String, usize)>,
}

/// One record of a table.
#[derive(Debug, Clone)]
pub struct MemoryRow {
    /// The record id.
    pub id: String,
    /// The headline of the record.
    pub title: String,
    /// A short preview of the record.
    pub detail: String,
    /// The whole record as JSON.
    pub json: String,
}

impl MemoryState {
    /// The tables that hold records.
    #[must_use]
    pub fn tables_with_records(&self) -> Vec<&str> {
        TABLES
            .iter()
            .copied()
            .filter(|table| {
                self.counts
                    .iter()
                    .any(|(name, count)| name == table && *count > 0)
            })
            .collect()
    }

    /// The number of records a table holds.
    #[must_use]
    pub fn count_of(&self, table: &str) -> usize {
        self.counts
            .iter()
            .find(|(name, _)| name == table)
            .map_or(0, |(_, count)| *count)
    }

    /// Fill the pane from a store that was opened.
    pub fn apply_store(&mut self, run: String) {
        self.open = true;
        self.run = Some(run);
        self.error = None;
        self.opening = false;
        self.table.clone_from(&"finding".to_owned());
        self.rows.clear();
        self.counts.clear();
    }

    /// Fill the pane from an error.
    pub fn apply_error(&mut self, error: String) {
        self.opening = false;
        self.error = Some(error);
        self.open = false;
        self.rows.clear();
        self.counts.clear();
    }
}

/// The headline of a record, whichever field carries it.
#[must_use]
pub fn title_of(record: &serde_json::Value) -> String {
    for field in [
        "title", "surface", "target", "name", "method", "path", "provider", "message", "model",
    ] {
        if let Some(text) = record.get(field).and_then(serde_json::Value::as_str) {
            if !text.is_empty() {
                return text.to_owned();
            }
        }
    }
    String::new()
}

/// A short preview of a record.
#[must_use]
pub fn detail_of(record: &serde_json::Value) -> String {
    for field in [
        "content",
        "description",
        "evidence",
        "outcome",
        "status",
        "url",
        "result_preview",
        "arguments",
        "summary",
    ] {
        if let Some(text) = record.get(field).and_then(serde_json::Value::as_str) {
            if !text.is_empty() {
                let trimmed: String = text.chars().take(160).collect();
                return trimmed;
            }
        }
    }
    String::new()
}

/// The memory pane.
#[must_use]
pub fn view<'a>(state: &'a MemoryState, palette: &'static Palette) -> AppElement<'a> {
    let mut header: Vec<AppElement<'_>> = Vec::new();
    if let Some(run) = &state.run {
        header.push(theme::pill(run, palette.violet));
    }
    if state.opening {
        header.push(
            theme::text("opening the store…")
                .size(11)
                .color(theme::muted(palette))
                .into(),
        );
    }
    header.push(
        button(theme::text("Reload".to_owned()))
            .style(theme::ghost_style())
            .on_press(Message::ReloadMemory)
            .into(),
    );
    let bar: AppRow<'_> = theme::app_row(header).spacing(8).align_y(Alignment::Center);

    let body: AppElement<'_> = if let Some(error) = &state.error {
        theme::app_column(vec![
            theme::text(format!("the store could not be opened: {error}"))
                .size(13)
                .color(palette.danger)
                .into(),
            theme::text(
                "An embedded store locks its directory while a scan is running, so the \
                 artifacts of a running scan cannot be read.",
            )
            .size(11)
            .color(theme::muted(palette))
            .into(),
        ])
        .spacing(6)
        .into()
    } else if !state.open {
        theme::app_column(vec![
            theme::text("No store is open.")
                .size(13)
                .color(theme::muted(palette))
                .into(),
            theme::text("Select a run in the History tab and open its memory.")
                .size(11)
                .color(theme::muted(palette))
                .into(),
        ])
        .spacing(6)
        .into()
    } else {
        let mut items: Vec<AppElement<'_>> = Vec::new();
        for table_name in TABLES {
            let count = state.count_of(table_name);
            let selected = state.table == table_name;
            let label = format!("{table_name}  ·  {count}");
            let button = if selected {
                button(theme::text(label))
                    .style(theme::primary_style())
                    .on_press(Message::SelectMemoryTable(table_name.to_owned()))
            } else {
                button(theme::text(label))
                    .style(theme::ghost_style())
                    .on_press(Message::SelectMemoryTable(table_name.to_owned()))
            };
            items.push(button.into());
        }
        let list: AppColumn<'_> = theme::app_column(items).spacing(4);

        let rows: Vec<MemoryRow> = state.rows.clone();
        let table_view: AppElement<'_> = if rows.is_empty() {
            theme::text("no records")
                .size(12)
                .color(theme::muted(palette))
                .into()
        } else {
            table(
                [
                    table::column(iced::widget::text("Id"), |row: MemoryRow| {
                        iced::widget::text(row.id.clone())
                            .size(11)
                            .color(theme::muted(palette))
                    }),
                    table::column(iced::widget::text("Title"), |row: MemoryRow| {
                        iced::widget::text(row.title.clone()).size(12)
                    }),
                    table::column(iced::widget::text("Detail"), |row: MemoryRow| {
                        iced::widget::text(row.detail.clone()).size(11)
                    }),
                ],
                rows.clone(),
            )
            .width(Length::Fill)
            .into()
        };

        let preview: AppElement<'_> = match rows.first() {
            Some(row) => theme::text(row.json.clone())
                .font(iced::Font::MONOSPACE)
                .size(11)
                .into(),
            None => theme::text("select a record to see its JSON")
                .size(12)
                .color(theme::muted(palette))
                .into(),
        };

        let tables: AppElement<'_> = theme::app_container(scrollable(list).height(Length::Fill))
            .width(Length::FillPortion(26))
            .into();
        let records: AppElement<'_> =
            theme::app_container(scrollable(table_view).height(Length::FillPortion(50)))
                .width(Length::FillPortion(74))
                .into();
        let json: AppElement<'_> =
            theme::app_container(scrollable(preview).height(Length::FillPortion(50)))
                .width(Length::FillPortion(74))
                .into();

        theme::app_column(vec![
            theme::text(format!("table · {}", state.table))
                .size(11)
                .color(theme::muted(palette))
                .into(),
            theme::app_row(vec![tables, records])
                .spacing(10)
                .height(Length::FillPortion(50))
                .into(),
            json,
        ])
        .spacing(8)
        .height(Length::Fill)
        .into()
    };

    let pane: AppColumn<'_> = theme::app_column(vec![bar.into(), body]).spacing(10);
    theme::card(palette, "MEMORY", pane.into())
}

/// The directory a run keeps its store in.
#[must_use]
pub fn store_dir(run: &std::path::Path) -> PathBuf {
    run.join("memory")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn a_record_gets_a_title_and_a_detail() {
        let record = serde_json::json!({
            "id": "finding:vuln-0001",
            "title": "Reflected XSS",
            "description": "The query is echoed back.",
            "severity": "high",
        });
        assert_eq!(title_of(&record), "Reflected XSS");
        assert_eq!(detail_of(&record), "The query is echoed back.");
    }

    #[test]
    fn a_record_without_a_title_falls_back_to_another_field() {
        let record = serde_json::json!({"id": "http_exchange:x", "method": "GET"});
        assert_eq!(title_of(&record), "GET");
        assert_eq!(detail_of(&record), "");
    }

    #[test]
    fn the_store_directory_sits_inside_the_run() {
        let run = std::path::Path::new("strix_runs/demo");
        assert_eq!(
            store_dir(run),
            std::path::PathBuf::from("strix_runs/demo/memory")
        );
    }

    #[test]
    fn the_table_list_covers_every_table_of_the_schema() {
        assert_eq!(TABLES.len(), 14);
        assert!(TABLES.contains(&"finding"));
        assert!(TABLES.contains(&"llm_request"));
        assert!(TABLES.contains(&"http_exchange"));
    }
}
