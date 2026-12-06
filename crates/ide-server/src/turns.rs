//! Buffers the events of one running agent turn for polling clients.
//!
//! The transport is request/response, so a turn is started with one request
//! (`agent_start`) and its `AgentEvent`s are drained by repeated `agent_poll`
//! requests until `done`. The turn itself runs on the tokio runtime and pushes
//! into an unbounded channel the manager owns the receiving end of.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use ide_agent::AgentEvent;
use tokio::sync::mpsc::{error::TryRecvError, UnboundedReceiver};

/// One poll's worth of turn progress.
#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct TurnPoll {
    pub events: Vec<AgentEvent>,
    pub done: bool,
}

/// Owns the receiving end of a running turn and flags cancellation.
pub struct TurnManager {
    rx: Option<UnboundedReceiver<AgentEvent>>,
    buffer: Vec<AgentEvent>,
    done: bool,
    cancel: Arc<AtomicBool>,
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
        }
    }

    /// Begin a turn fed by `rx`. The turn is over once the sender is dropped
    /// (the run loop finished) or a terminal event arrives.
    pub fn begin(rx: UnboundedReceiver<AgentEvent>, cancel: Arc<AtomicBool>) -> Self {
        Self {
            rx: Some(rx),
            buffer: Vec::new(),
            done: false,
            cancel,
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
                    Ok(event) => {
                        if matches!(event, AgentEvent::TurnDone | AgentEvent::Error(_)) {
                            self.done = true;
                        }
                        self.buffer.push(event);
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.done = true;
                        break;
                    }
                }
            }
        }
        TurnPoll {
            events: std::mem::take(&mut self.buffer),
            done: self.done,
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

    #[test]
    fn idle_turn_polls_done_and_empty() {
        let mut turns = TurnManager::idle();
        let poll = turns.poll();
        assert!(poll.done);
        assert!(poll.events.is_empty());
        assert!(!turns.active());
    }

    #[test]
    fn drains_events_then_reports_done() {
        let (tx, rx) = unbounded_channel();
        let mut turns = TurnManager::begin(rx, Arc::new(AtomicBool::new(false)));
        assert!(turns.active());

        tx.send(AgentEvent::TextDelta("hel".into())).unwrap();
        tx.send(AgentEvent::TextDelta("lo".into())).unwrap();
        tx.send(AgentEvent::Usage(TokenUsage::default())).unwrap();

        let poll = turns.poll();
        assert_eq!(poll.events.len(), 3);
        assert!(!poll.done);

        // A second poll with nothing new is empty.
        let poll = turns.poll();
        assert!(poll.events.is_empty());
        assert!(!poll.done);

        tx.send(AgentEvent::TurnDone).unwrap();
        let poll = turns.poll();
        assert!(poll.done);
        assert_eq!(poll.events.len(), 1);
    }

    #[test]
    fn dropping_the_sender_finishes_the_turn() {
        let (tx, rx) = unbounded_channel();
        let mut turns = TurnManager::begin(rx, Arc::new(AtomicBool::new(false)));
        tx.send(AgentEvent::TextDelta("x".into())).unwrap();
        drop(tx);

        let poll = turns.poll();
        assert!(poll.done);
        assert_eq!(poll.events.len(), 1);
    }

    #[test]
    fn stop_sets_the_cancel_flag() {
        let (_tx, rx) = unbounded_channel();
        let flag = Arc::new(AtomicBool::new(false));
        let turns = TurnManager::begin(rx, flag.clone());
        turns.stop();
        assert!(flag.load(Ordering::SeqCst));
    }
}
