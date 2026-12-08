//! The run history: every run recorded under `strix_runs/`.

use std::path::{Path, PathBuf};

use iced::widget::{button, column, container, row, scrollable, table, text};
use iced::{Element, Length};

use crate::app::Message;
use crate::theme;

/// The directory the runs are recorded in.
pub const RUNS_DIR: &str = "strix_runs";

/// One recorded run.
#[derive(Debug, Clone)]
pub struct RunSummary {
    /// The run name; also the directory name.
    pub name: String,
    /// The run directory.
    pub path: PathBuf,
    /// The status the run ended with.
    pub status: String,
    /// The targets of the run.
    pub targets: Vec<String>,
    /// The scan mode.
    pub scan_mode: String,
    /// How many findings the run filed.
    pub findings: usize,
    /// The total tokens the run used.
    pub tokens: u64,
}

impl RunSummary {
    /// The first target, for the table.
    #[must_use]
    pub fn primary_target(&self) -> String {
        self.targets
            .first()
            .cloned()
            .unwrap_or_else(|| "—".to_owned())
    }
}

/// The history state.
#[derive(Debug, Default)]
pub struct HistoryState {
    /// The recorded runs, newest first.
    pub runs: Vec<RunSummary>,
    /// The selected run.
    pub selected: Option<usize>,
}

impl HistoryState {
    /// Read every run directory under `strix_runs/`.
    pub fn reload(&mut self) {
        self.runs = load_runs(Path::new(RUNS_DIR));
        if self.selected.is_some_and(|index| index >= self.runs.len()) {
            self.selected = None;
        }
    }

    /// Select a run.
    pub fn select(&mut self, index: usize) {
        if index < self.runs.len() {
            self.selected = Some(index);
        }
    }

    /// The selected run.
    #[must_use]
    pub fn selected(&self) -> Option<&RunSummary> {
        self.selected.and_then(|index| self.runs.get(index))
    }
}

/// Read the `run.json` of every run directory.
#[must_use]
pub fn load_runs(root: &Path) -> Vec<RunSummary> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut runs: Vec<RunSummary> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| load_run(&entry.path()))
        .collect();
    runs.sort_by(|left, right| right.name.cmp(&left.name));
    runs
}

/// Read one run directory.
#[must_use]
pub fn load_run(path: &Path) -> Option<RunSummary> {
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path.join("run.json")).ok()?).ok()?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    let targets = record
        .get("targets_info")
        .and_then(serde_json::Value::as_array)
        .map(|targets| {
            targets
                .iter()
                .filter_map(|target| {
                    target
                        .get("target")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                })
                .collect()
        })
        .unwrap_or_default();
    let status = record
        .get("status")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown")
        .to_owned();
    let scan_mode = record
        .get("scan_mode")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown")
        .to_owned();
    let findings = record
        .get("findings")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    let tokens = record
        .get("llm_usage")
        .and_then(|usage| usage.get("total_tokens"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    Some(RunSummary {
        name,
        path: path.to_path_buf(),
        status,
        targets,
        scan_mode,
        findings,
        tokens,
    })
}

/// The history pane.
#[must_use]
pub fn view(state: &HistoryState) -> Element<'_, Message> {
    let header = row![
        button("Reload").on_press(Message::ReloadHistory),
        text(format!("{} run(s) in {RUNS_DIR}", state.runs.len()))
            .size(12)
            .color(theme::muted()),
    ]
    .spacing(8);

    if state.runs.is_empty() {
        return column![
            header,
            text("No runs recorded yet.").size(13).color(theme::muted()),
        ]
        .spacing(8)
        .into();
    }

    let rows: Vec<RunSummary> = state.runs.clone();
    let table_view = table(
        [
            table::column(text("Run"), |run: RunSummary| text(run.name)),
            table::column(text("Status"), |run: RunSummary| {
                text(run.status.clone()).color(theme::status_color(&run.status))
            }),
            table::column(text("Mode"), |run: RunSummary| text(run.scan_mode.clone())),
            table::column(text("Target"), |run: RunSummary| text(run.primary_target())),
            table::column(text("Findings"), |run: RunSummary| {
                text(run.findings.to_string())
            }),
            table::column(text("Tokens"), |run: RunSummary| {
                text(run.tokens.to_string())
            }),
        ],
        rows.clone(),
    )
    .width(Length::Fill);

    let details: Element<'_, Message> = match state.selected() {
        Some(run) => column![
            text(format!("run: {}", run.name)).size(14),
            text(format!("directory: {}", run.path.display()))
                .size(12)
                .color(theme::muted()),
            text(format!(
                "targets: {}",
                if run.targets.is_empty() {
                    "—".to_owned()
                } else {
                    run.targets.join(", ")
                }
            ))
            .size(12),
        ]
        .spacing(4)
        .into(),
        None => text("Select a run to see its details.")
            .size(12)
            .color(theme::muted())
            .into(),
    };

    column![
        header,
        container(scrollable(table_view).height(Length::FillPortion(70)))
            .height(Length::FillPortion(70)),
        container(details).height(Length::FillPortion(30)),
    ]
    .spacing(8)
    .height(Length::Fill)
    .into()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn a_run_directory_is_read_into_a_summary() {
        let dir = std::env::temp_dir().join(format!(
            "strix-gui-history-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap_or("test")
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(
            dir.join("run.json"),
            r#"{
                "status": "completed",
                "scan_mode": "quick",
                "targets_info": [{"target": "https://example.test", "type": "url"}],
                "findings": [{"id": "vuln-1"}, {"id": "vuln-2"}],
                "llm_usage": {"total_tokens": 1234}
            }"#,
        )
        .expect("run.json");

        let summary = load_run(&dir).expect("summary");
        assert_eq!(
            summary.name,
            dir.file_name().expect("name").to_string_lossy()
        );
        assert_eq!(summary.status, "completed");
        assert_eq!(summary.scan_mode, "quick");
        assert_eq!(summary.targets, vec!["https://example.test".to_owned()]);
        assert_eq!(summary.findings, 2);
        assert_eq!(summary.tokens, 1234);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_directory_without_run_json_is_skipped() {
        let dir = std::env::temp_dir().join(format!(
            "strix-gui-history-empty-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap_or("test")
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        assert!(load_run(&dir).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_missing_runs_directory_yields_no_runs() {
        assert!(load_runs(Path::new("does-not-exist")).is_empty());
    }
}
