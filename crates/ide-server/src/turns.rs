//! Buffers the events of one running agent turn for polling clients.
//!
//! The transport is request/response, so a turn is started with one request
//! (`agent_start`) and its `AgentEvent`s are drained by repeated `agent_poll`
//! requests until `done`. The turn runs on the tokio runtime and pushes into an
//! unbounded channel the manager owns the receiving end of; when it finishes it
//! stores the grown history in a shared slot the manager reads back once.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ide_agent::AgentEvent;
use ide_core::Message;
use tokio::sync::mpsc::{error::TryRecvError, UnboundedReceiver};

/// The finished turn's grown history, or the error that ended it.
pub type TurnResult = Result<Vec<Message>, String>;

/// One poll's worth of turn progress.
#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct TurnPoll {
    pub events: Vec<AgentEvent>,
    /// `true` once the run loop has finished (the events channel closed).
    pub done: bool,
    /// The final history, present exactly once on the poll that reports `done`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub messages: Option<TurnResult>,
}

/// Owns the receiving end of a running turn and flags cancellation.
pub struct TurnManager {
    rx: Option<UnboundedReceiver<AgentEvent>>,
    buffer: Vec<AgentEvent>,
    done: bool,
    cancel: Arc<AtomicBool>,
    finished: Arc<Mutex<Option<TurnResult>>>,
}

impl Default for TurnManager {
    fn default() -> Self {
        Self::idle()
    }
}

impl TurnManager {
    /// No turn running.
    pub fn idle() -> Self {
        Self {
            rx: None,
            buffer: Vec::new(),
            done: true,
            cancel: Arc::new(AtomicBool::new(false)),
            finished: Arc::new(Mutex::new(None)),
        }
    }

    /// Begin a turn fed by `rx`. The sender side stores the result in `finished`
    /// and only then drops its sender, so `done` and `messages` always agree.
    pub fn begin(
        rx: UnboundedReceiver<AgentEvent>,
        cancel: Arc<AtomicBool>,
        finished: Arc<Mutex<Option<TurnResult>>>,
    ) -> Self {
        Self {
            rx: Some(rx),
            buffer: Vec::new(),
            done: false,
            cancel,
            finished,
        }
    }

    /// Whether a turn is currently running.
    pub fn active(&self) -> bool {
        !self.done
    }

    /// The cancel flag to hand to the agent (`Agent::with_cancel`).
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }

    /// Drain whatever has arrived and report whether the turn has finished.
    pub fn poll(&mut self) -> TurnPoll {
        if let Some(rx) = &mut self.rx {
            loop {
                match rx.try_recv() {
                    Ok(event) => self.buffer.push(event),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.done = true;
                        break;
                    }
                }
            }
        }
        let messages = if self.done {
            self.finished.lock().ok().and_then(|mut slot| slot.take())
        } else {
            None
        };
        TurnPoll {
            events: std::mem::take(&mut self.buffer),
            done: self.done,
            messages,
        }
    }

    /// Ask the running turn to stop at its next checkpoint.
    pub fn stop(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ide_agent::TokenUsage;
    use tokio::sync::mpsc::unbounded_channel;

    fn slot() -> Arc<Mutex<Option<TurnResult>>> {
        Arc::new(Mutex::new(None))
    }

    #[test]
    fn idle_turn_polls_done_and_empty() {
        let mut turns = TurnManager::idle();
        let poll = turns.poll();
        assert!(poll.done);
        assert!(poll.events.is_empty());
        assert!(poll.messages.is_none());
        assert!(!turns.active());
    }

    #[test]
    fn drains_events_then_reports_done_with_history() {
        let (tx, rx) = unbounded_channel();
        let finished = slot();
        let mut turns = TurnManager::begin(rx, Arc::new(AtomicBool::new(false)), finished.clone());
        assert!(turns.active());

        tx.send(AgentEvent::TextDelta("hel".into())).unwrap();
        tx.send(AgentEvent::TextDelta("lo".into())).unwrap();
        tx.send(AgentEvent::Usage(TokenUsage::default())).unwrap();

        let poll = turns.poll();
        assert_eq!(poll.events.len(), 3);
        assert!(!poll.done);

        // A second poll with nothing new is empty and still running.
        let poll = turns.poll();
        assert!(poll.events.is_empty());
        assert!(!poll.done);

        // The run loop stores its result, then drops the sender.
        *finished.lock().unwrap() = Some(Ok(vec![Message::user("hi")]));
        drop(tx);

        let poll = turns.poll();
        assert!(poll.done);
        assert_eq!(poll.messages.as_ref().unwrap().as_ref().unwrap().len(), 1);
        // History is handed over exactly once.
        assert!(turns.poll().messages.is_none());
    }

    #[test]
    fn dropping_the_sender_finishes_the_turn() {
        let (tx, rx) = unbounded_channel();
        let finished = slot();
        let mut turns = TurnManager::begin(rx, Arc::new(AtomicBool::new(false)), finished.clone());
        tx.send(AgentEvent::TextDelta("x".into())).unwrap();
        *finished.lock().unwrap() = Some(Err("boom".into()));
        drop(tx);

        let poll = turns.poll();
        assert!(poll.done);
        assert_eq!(poll.events.len(), 1);
        assert!(poll.messages.as_ref().unwrap().is_err());
    }

    #[test]
    fn stop_sets_the_cancel_flag() {
        let (_tx, rx) = unbounded_channel();
        let flag = Arc::new(AtomicBool::new(false));
        let turns = TurnManager::begin(rx, flag.clone(), slot());
        turns.stop();
        assert!(flag.load(Ordering::SeqCst));
    }
}
