//! Agent worker thread and the event channel it reports through.
//!
//! Mirrors the worker pattern of `strix-tui`: the agent loop runs on a
//! dedicated thread with its own current-thread tokio runtime and reports
//! every step through an unbounded channel, so the GUI thread never blocks
//! on the provider.

use strix_agent::{Agent, AgentEvent, RunOutcome};
use strix_llm::ChatMessage;
use tokio::sync::mpsc::UnboundedSender;

use crate::error::{GuiError, GuiResult};

/// One event emitted by the agent worker.
#[derive(Debug, Clone)]
pub enum UiEvent {
    /// A model or agent event.
    Agent(AgentEvent),
    /// The run finished with its outcome.
    Finished(RunOutcome),
    /// The worker died without an outcome.
    Failed(String),
}

/// Spawn the agent worker thread.
///
/// The worker runs `agent.run` to completion and sends the [`RunOutcome`]
/// before its runtime is dropped, so the GUI always observes the finish.
///
/// # Errors
///
/// Returns [`GuiError::Worker`] when the thread cannot be spawned.
pub fn spawn_worker(
    mut agent: Agent,
    input: ChatMessage,
    event_tx: UnboundedSender<UiEvent>,
) -> GuiResult<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("strix-agent-gui".to_owned())
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|error| format!("cannot start the worker runtime: {error}"))?;
                let sink_tx = event_tx.clone();
                let sink = move |event: &AgentEvent| {
                    let _ = sink_tx.send(UiEvent::Agent(event.clone()));
                };
                let outcome = runtime.block_on(agent.run(input, &sink));
                // Send the outcome before dropping the runtime: shutdown can
                // race a still-draining IO task, and the GUI must see the
                // finish even if that drop panics.
                let _ = event_tx.send(UiEvent::Finished(outcome));
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    drop(runtime);
                }));
                Ok::<(), String>(())
            }));
            if let Err(payload) = result {
                let _ = event_tx.send(UiEvent::Failed(panic_text(&payload)));
            }
        })
        .map_err(|error| GuiError::Worker(format!("cannot spawn the agent worker thread: {error}")))
}

fn panic_text(payload: &Box<dyn std::any::Any + Send>) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_owned())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;
    use strix_agent::AgentConfig;
    use strix_config::{ProviderKind, Settings};
    use strix_llm::Client;
    use tokio::sync::mpsc;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_finish_scan_outcome_is_delivered_to_the_gui() {
        let (base, _server) = strix_mock_llm::serve_ephemeral("mock-model")
            .await
            .expect("mock");
        let mut settings = Settings::default();
        settings.provider.kind = ProviderKind::LlamaCpp;
        settings.provider.api_base = format!("{base}/v1");
        settings.provider.api_base_explicit = true;
        settings.provider.model = "mock-model".to_owned();
        settings.provider.extra_body = serde_json::json!({"mock_scenario": "finish_scan"});
        settings.provider.stream_first_event_timeout_secs = 1;
        settings.provider.stream_idle_timeout_secs = 1;
        settings.provider.stream_total_timeout_secs = 3;
        let client = Client::new(settings.provider.clone()).expect("client");
        let config = AgentConfig::from_settings(&settings);
        let agent = Agent::new(client, settings, config);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let worker = spawn_worker(agent, ChatMessage::user("finish"), tx).expect("worker");
        let deadline = std::time::Duration::from_secs(10);
        loop {
            let event = tokio::time::timeout(deadline, rx.recv())
                .await
                .expect("worker timed out")
                .expect("event");
            match event {
                UiEvent::Finished(outcome) => {
                    assert_eq!(outcome.stop, strix_agent::StopReason::ScanFinished);
                    assert!(outcome
                        .final_text
                        .as_deref()
                        .unwrap_or_default()
                        .contains("scan_completed"));
                    break;
                }
                UiEvent::Failed(error) => panic!("worker failed: {error}"),
                UiEvent::Agent(_) => {}
            }
        }
        worker.join().expect("worker join");
    }
}
