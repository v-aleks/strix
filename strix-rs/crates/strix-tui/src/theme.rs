//! Colors and glyphs for the compact terminal UI.

use ratatui::style::Color;

/// Whether the renderer should use ASCII glyphs and colors.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    /// ASCII-only glyphs.
    pub ascii: bool,
    /// ANSI colors enabled.
    pub color: bool,
}

impl Theme {
    /// Build a theme from CLI flags and `NO_COLOR`.
    #[must_use]
    pub fn new(ascii: bool, color: bool) -> Self {
        let color = color && std::env::var_os("NO_COLOR").is_none();
        Self { ascii, color }
    }

    /// Horizontal rule.
    #[must_use]
    pub fn rule(&self) -> &'static str {
        if self.ascii {
            "-"
        } else {
            "─"
        }
    }

    /// Status bullet.
    #[must_use]
    pub fn bullet(&self, status: &str) -> &'static str {
        if self.ascii {
            "*"
        } else {
            match status {
                "running" => "●",
                "waiting" => "◐",
                "completed" => "✔",
                "crashed" | "stopped" => "✖",
                _ => "·",
            }
        }
    }

    /// Color for a run/agent status.
    #[must_use]
    pub fn status_color(&self, status: &str) -> Color {
        if !self.color {
            return Color::Reset;
        }
        match status {
            "running" => Color::Cyan,
            "waiting" => Color::Yellow,
            "completed" => Color::Green,
            "crashed" | "stopped" | "failed" => Color::Red,
            _ => Color::Gray,
        }
    }

    /// Color for a finding severity.
    #[must_use]
    pub fn severity_color(&self, severity: &str) -> Color {
        if !self.color {
            return Color::Reset;
        }
        match severity {
            "critical" => Color::Red,
            "high" => Color::Magenta,
            "medium" => Color::Yellow,
            "low" => Color::Blue,
            _ => Color::Gray,
        }
    }
}
