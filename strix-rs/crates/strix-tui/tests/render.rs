#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ratatui::backend::TestBackend;
use ratatui::Terminal;
use strix_tui::state::{Activity, AgentRow, FindingRow, RunStatus, TuiState};
use strix_tui::theme::Theme;

fn state() -> TuiState {
    let mut state = TuiState::new(
        "lab-check",
        "https://lab.lemara.tech",
        "quick",
        40,
        Some(100_000),
    );
    state.status = RunStatus::Running;
    state.turns = 3;
    state.agents.push(AgentRow {
        id: "root-000".to_owned(),
        name: "Root Agent".to_owned(),
        parent: None,
        status: "running".to_owned(),
        task: "assess the target".to_owned(),
        depth: 0,
    });
    state.agents.push(AgentRow {
        id: "00000001".to_owned(),
        name: "Recon".to_owned(),
        parent: Some("root-000".to_owned()),
        status: "completed".to_owned(),
        task: "map routes".to_owned(),
        depth: 1,
    });
    state.activities.push_back(Activity {
        time: "12:00:01".to_owned(),
        agent: "root-000".to_owned(),
        kind: "tool".to_owned(),
        text: "exec_command curl https://lab.lemara.tech".to_owned(),
        success: None,
        duration_ms: None,
        pending_tool: None,
    });
    state.findings.push(FindingRow {
        id: "vuln-0001".to_owned(),
        severity: "critical".to_owned(),
        title: "SQL injection in login".to_owned(),
        target: "/api/login".to_owned(),
    });
    state
}

fn rendered(state: &TuiState, width: u16, height: u16, ascii: bool) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| strix_tui::ui::render(frame, state, Theme::new(ascii, false)))
        .expect("draw");
    let buffer = terminal.backend().buffer();
    let mut text = String::new();
    for y in 0..height {
        for x in 0..width {
            text.push_str(buffer[(x, y)].symbol());
        }
        text.push('\n');
    }
    text
}

#[test]
fn the_main_screen_shows_every_pane() {
    let text = rendered(&state(), 120, 40, false);
    for needle in [
        "STRIX",
        "https://lab.lemara.tech",
        "AGENTS",
        "ACTIVITY",
        "FINDINGS",
        "Root Agent",
        "Recon",
        "SQL injection in login",
        "q quit",
    ] {
        assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
    }
}

#[test]
fn a_narrow_terminal_still_shows_the_core_panes() {
    let text = rendered(&state(), 80, 24, false);
    assert!(text.contains("AGENTS"));
    assert!(text.contains("ACTIVITY"));
    assert!(text.contains("FINDINGS"));
    assert!(text.contains("q quit"));
}

#[test]
fn a_tiny_terminal_prints_a_resize_hint() {
    let text = rendered(&state(), 50, 10, false);
    assert!(text.contains("terminal too small"));
}

#[test]
fn ascii_mode_avoids_unicode_rules() {
    let text = rendered(&state(), 120, 40, true);
    assert!(text.contains("AGENTS"));
    assert!(!text.contains('─'));
}

#[test]
fn long_activity_text_wraps_instead_of_being_cut_off() {
    let mut state = state();
    state.activities.clear();
    state.activities.push_back(Activity {
        time: "12:00:02".to_owned(),
        agent: "root-000".to_owned(),
        kind: "text".to_owned(),
        text: format!("start {} end", "very-long-token ".repeat(12)),
        success: None,
        duration_ms: None,
        pending_tool: None,
    });
    let text = rendered(&state, 80, 30, false);
    assert!(text.contains("start"), "{text}");
    assert!(text.contains("end"), "wrapped tail is missing:\n{text}");
    assert!(!text.contains('…'));
}
