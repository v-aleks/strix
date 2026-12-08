//! Errors that prevent the GUI from running.

use thiserror::Error;

/// Result alias for GUI operations.
pub type GuiResult<T> = Result<T, GuiError>;

/// Errors that prevent the GUI from running.
#[derive(Debug, Error)]
pub enum GuiError {
    /// No display or window server is available.
    #[error("no display available; use `strix scan --non-interactive` or `strix tui`")]
    NoDisplay,
    /// The graphics backend could not be created.
    #[error("graphics: {0}")]
    Graphics(String),
    /// The agent worker thread failed.
    #[error("agent worker: {0}")]
    Worker(String),
}

impl From<iced::Error> for GuiError {
    fn from(error: iced::Error) -> Self {
        match error {
            iced::Error::WindowCreationFailed(_) => Self::NoDisplay,
            iced::Error::GraphicsCreationFailed(graphics) => Self::Graphics(graphics.to_string()),
            iced::Error::ExecutorCreationFailed(_) => {
                Self::Worker("cannot start the GUI executor".to_owned())
            }
        }
    }
}
