//! Colors for run status and finding severity, mirroring the TUI theme.

use iced::Color;

/// Color of a run status label.
#[must_use]
pub fn status_color(status: &str) -> Color {
    match status {
        "running" => Color::from_rgb(0.35, 0.85, 0.45),
        "paused" => Color::from_rgb(0.95, 0.78, 0.30),
        "stopping" => Color::from_rgb(0.95, 0.55, 0.25),
        "starting" | "completed" => Color::from_rgb(0.45, 0.75, 0.95),
        "failed" => Color::from_rgb(0.95, 0.35, 0.35),
        "cancelled" => Color::from_rgb(0.65, 0.65, 0.68),
        _ => Color::from_rgb(0.75, 0.75, 0.78),
    }
}

/// Color of a finding severity badge.
#[must_use]
pub fn severity_color(severity: &str) -> Color {
    match severity {
        "critical" | "high" => Color::from_rgb(0.95, 0.35, 0.35),
        "medium" => Color::from_rgb(0.95, 0.60, 0.25),
        "low" => Color::from_rgb(0.95, 0.80, 0.30),
        "info" => Color::from_rgb(0.50, 0.75, 0.95),
        _ => Color::from_rgb(0.65, 0.65, 0.68),
    }
}

/// Muted color for secondary text.
#[must_use]
pub fn muted() -> Color {
    Color::from_rgb(0.62, 0.64, 0.68)
}
