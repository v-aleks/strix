//! The artifact viewer: the files a run wrote, read-only.

use std::path::{Path, PathBuf};

use iced::widget::{button, column, container, row, scrollable, text};
use iced::Length;

use crate::app::Message;
use crate::theme::{self, AppElement, Palette};

/// One artifact of a run.
#[derive(Debug, Clone)]
pub struct Artifact {
    /// The file name.
    pub name: String,
    /// The full path.
    pub path: PathBuf,
    /// The size in bytes.
    pub size: u64,
    /// Whether the file is rendered as markdown.
    pub markdown: bool,
}

/// The artifact viewer state.
#[derive(Debug, Default)]
pub struct ArtifactsState {
    /// The artifacts of the selected run.
    pub artifacts: Vec<Artifact>,
    /// The selected artifact.
    pub selected: Option<usize>,
    /// The content of the selected artifact.
    pub content: String,
    /// The run the artifacts belong to.
    pub run: Option<PathBuf>,
}

impl ArtifactsState {
    /// Load the artifacts of a run directory.
    pub fn load_for(&mut self, run: Option<&Path>) {
        self.run = run.map(Path::to_path_buf);
        self.artifacts = self.run.as_deref().map(load_artifacts).unwrap_or_default();
        self.selected = None;
        self.content.clear();
    }

    /// Select an artifact and read it.
    pub fn select(&mut self, index: usize) {
        self.selected = Some(index);
        self.content = self
            .artifacts
            .get(index)
            .map(|artifact| {
                std::fs::read_to_string(&artifact.path).unwrap_or_else(|error| {
                    format!("cannot read {}: {error}", artifact.path.display())
                })
            })
            .unwrap_or_default();
    }
}

/// List the artifacts of a run directory.
#[must_use]
pub fn load_artifacts(run: &Path) -> Vec<Artifact> {
    let mut artifacts: Vec<Artifact> = Vec::new();
    let Ok(entries) = std::fs::read_dir(run) else {
        return artifacts;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() {
            if name == "vulnerabilities" {
                let Ok(files) = std::fs::read_dir(&path) else {
                    continue;
                };
                for file in files.filter_map(Result::ok) {
                    let file_path = file.path();
                    if !file_path.is_file() {
                        continue;
                    }
                    artifacts.push(artifact(
                        &file_path,
                        &format!("{name}/{}", file.file_name().to_string_lossy()),
                    ));
                }
            }
            continue;
        }
        artifacts.push(artifact(&path, &name));
    }
    artifacts.sort_by(|left, right| left.name.cmp(&right.name));
    artifacts
}

fn artifact(path: &Path, name: &str) -> Artifact {
    let size = std::fs::metadata(path).map_or(0, |meta| meta.len());
    Artifact {
        name: name.to_owned(),
        path: path.to_path_buf(),
        size,
        markdown: name
            .rsplit_once('.')
            .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("md")),
    }
}

/// The artifact pane.
#[must_use]
pub fn view<'a>(state: &'a ArtifactsState, palette: &'static Palette) -> AppElement<'a> {
    if state.artifacts.is_empty() {
        return column![
            text("Select a run in the History tab to see its artifacts.")
                .size(13)
                .color(theme::muted(palette)),
        ]
        .spacing(8)
        .into();
    }

    let mut list = column![].spacing(2);
    for (index, artifact) in state.artifacts.iter().enumerate() {
        let selected = state.selected == Some(index);
        list = list.push(
            button(text(format!(
                "{}{} — {} bytes",
                if selected { "▸ " } else { "" },
                artifact.name,
                artifact.size
            )))
            .on_press(Message::SelectArtifact(index)),
        );
    }

    let preview: AppElement<'_> = if state.content.is_empty() {
        text("Select an artifact to preview it.")
            .size(12)
            .color(theme::muted(palette))
            .into()
    } else {
        text(state.content.clone())
            .font(iced::Font::MONOSPACE)
            .size(12)
            .into()
    };

    column![
        row![text(format!("{} artifact(s)", state.artifacts.len()))
            .size(12)
            .color(theme::muted(palette))]
        .spacing(8),
        row![
            container(scrollable(list).height(Length::Fill)).width(Length::FillPortion(35)),
            container(scrollable(preview).height(Length::Fill)).width(Length::FillPortion(65)),
        ]
        .spacing(10)
        .height(Length::Fill),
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
    fn artifacts_are_listed_with_the_vulnerability_files() {
        let dir = std::env::temp_dir().join(format!(
            "strix-gui-artifacts-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap_or("test")
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("vulnerabilities")).expect("dir");
        std::fs::write(dir.join("run.json"), "{}").expect("run");
        std::fs::write(dir.join("vulnerabilities/vuln-1.md"), "# one").expect("md");

        let artifacts = load_artifacts(&dir);
        assert_eq!(artifacts.len(), 2);
        let markdown = artifacts
            .iter()
            .find(|artifact| artifact.markdown)
            .expect("markdown");
        assert!(markdown.markdown);
        assert_eq!(markdown.name, "vulnerabilities/vuln-1.md");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_missing_run_directory_yields_no_artifacts() {
        assert!(load_artifacts(Path::new("does-not-exist")).is_empty());
    }
}
