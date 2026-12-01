//! Keyboard mapping for the TUI.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::state::{Pane, TuiState};

/// What the controller should do after a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Nothing to do.
    None,
    /// Stop and leave the UI.
    Quit,
    /// Pause or resume the worker.
    TogglePause,
    /// Send a completed steering message.
    Steer(String),
    /// Change focus.
    Focus(Pane),
    /// Switch the activity channel to the next agent.
    CycleActivity,
    /// Scroll the focused pane.
    Scroll(i16),
    /// Top of the focused pane.
    Top,
    /// Bottom of the focused pane.
    Bottom,
}

/// Apply one key to UI state and return the controller action.
pub fn handle_key(state: &mut TuiState, key: KeyEvent) -> Action {
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        return Action::Quit;
    }
    if let Some(buffer) = state.steer_input.as_mut() {
        match key.code {
            KeyCode::Esc => {
                state.steer_input = None;
                return Action::None;
            }
            KeyCode::Enter => {
                let text = buffer.trim().to_owned();
                state.steer_input = None;
                return if text.is_empty() {
                    Action::None
                } else {
                    Action::Steer(text)
                };
            }
            KeyCode::Backspace => {
                buffer.pop();
                return Action::None;
            }
            KeyCode::Char(character) => {
                if !character.is_control() {
                    buffer.push(character);
                }
                return Action::None;
            }
            _ => return Action::None,
        }
    }
    if state.help_open {
        return match key.code {
            KeyCode::Esc | KeyCode::Char('?') => {
                state.help_open = false;
                Action::None
            }
            KeyCode::Char('q') => Action::Quit,
            _ => Action::None,
        };
    }
    match key.code {
        KeyCode::Char('q') => Action::Quit,
        KeyCode::Char('p') => Action::TogglePause,
        KeyCode::Char('s') => {
            state.steer_input = Some(String::new());
            Action::None
        }
        KeyCode::Char('a') => Action::CycleActivity,
        KeyCode::Char('?') => {
            state.help_open = true;
            Action::None
        }
        KeyCode::Esc => {
            state.steer_input = None;
            Action::None
        }
        KeyCode::Tab => Action::Focus(state.focus.next()),
        KeyCode::BackTab => Action::Focus(state.focus.previous()),
        KeyCode::Down | KeyCode::Char('j') => Action::Scroll(1),
        KeyCode::Up | KeyCode::Char('k') => Action::Scroll(-1),
        KeyCode::PageDown => Action::Scroll(10),
        KeyCode::PageUp => Action::Scroll(-10),
        KeyCode::Char('g') | KeyCode::Home => Action::Top,
        KeyCode::Char('G') | KeyCode::End => Action::Bottom,
        _ => Action::None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use crossterm::event::KeyEventKind;

    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new_with_kind(code, KeyModifiers::NONE, KeyEventKind::Press)
    }

    #[test]
    fn keys_map_to_ui_actions() {
        let mut state = TuiState::new("run", "t", "quick", 10, None);
        assert_eq!(
            handle_key(&mut state, key(KeyCode::Char('q'))),
            Action::Quit
        );
        assert_eq!(
            handle_key(&mut state, key(KeyCode::Char('p'))),
            Action::TogglePause
        );
        assert_eq!(
            handle_key(&mut state, key(KeyCode::Tab)),
            Action::Focus(Pane::Activity)
        );
        assert_eq!(
            handle_key(&mut state, key(KeyCode::Char('a'))),
            Action::CycleActivity
        );
    }

    #[test]
    fn steering_collects_text_until_enter() {
        let mut state = TuiState::new("run", "t", "quick", 10, None);
        assert_eq!(
            handle_key(&mut state, key(KeyCode::Char('s'))),
            Action::None
        );
        assert_eq!(
            handle_key(&mut state, key(KeyCode::Char('h'))),
            Action::None
        );
        assert_eq!(
            handle_key(&mut state, key(KeyCode::Char('i'))),
            Action::None
        );
        assert_eq!(
            handle_key(&mut state, key(KeyCode::Enter)),
            Action::Steer("hi".to_owned())
        );
    }
}
