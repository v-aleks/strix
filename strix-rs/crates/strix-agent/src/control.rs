//! Cooperative control of a running agent: pause, steer and stop.

use std::sync::mpsc::{self, Receiver, Sender};

/// A command sent from the UI to the agent worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlCommand {
    /// Pause before the next model turn.
    Pause,
    /// Resume a paused run.
    Resume,
    /// Append a user message to the running conversation.
    Steer(String),
    /// Stop at the next safe boundary.
    Stop,
}

/// UI-side handle for controlling an agent.
#[derive(Debug, Clone)]
pub struct ControlHandle {
    sender: Sender<ControlCommand>,
}

impl ControlHandle {
    /// Pause the run.
    pub fn pause(&self) {
        let _ = self.sender.send(ControlCommand::Pause);
    }

    /// Resume a paused run.
    pub fn resume(&self) {
        let _ = self.sender.send(ControlCommand::Resume);
    }

    /// Send a steering message.
    pub fn steer(&self, text: impl Into<String>) {
        let _ = self.sender.send(ControlCommand::Steer(text.into()));
    }

    /// Request a stop.
    pub fn stop(&self) {
        let _ = self.sender.send(ControlCommand::Stop);
    }
}

/// Agent-side control receiver.
#[derive(Debug)]
pub struct AgentControl {
    receiver: Receiver<ControlCommand>,
    paused: bool,
}

impl AgentControl {
    /// Create a connected control pair.
    #[must_use]
    pub fn pair() -> (Self, ControlHandle) {
        let (sender, receiver) = mpsc::channel();
        (
            Self {
                receiver,
                paused: false,
            },
            ControlHandle { sender },
        )
    }

    pub(crate) fn drain(&mut self) -> Vec<ControlCommand> {
        let mut commands = Vec::new();
        while let Ok(command) = self.receiver.try_recv() {
            match command {
                ControlCommand::Pause => self.paused = true,
                ControlCommand::Resume => self.paused = false,
                ControlCommand::Stop => {
                    commands.push(ControlCommand::Stop);
                    break;
                }
                ControlCommand::Steer(text) => {
                    commands.push(ControlCommand::Steer(text));
                }
            }
        }
        commands
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.paused
    }
}
