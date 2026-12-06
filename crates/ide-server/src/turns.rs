//! Buffers the events of one running agent turn for polling clients.
//!
//! The transport is request/response, so a turn is started with one request
//! (`agent_start`) and its `AgentEvent`s are drained by repeated `agent_poll`
//! requests until `done`. The turn runs on the tokio runtime and pushes into an
//! unbounded channel the manager owns the receiving end of; when it finishes it
//! stores the grown history in a shared slot the manager reads back once.
//!
//! Ask-mode approvals are carried the same way: the agent's gate posts an
//! `ApprovalRequest` into a second channel the manager owns, `poll` surfaces the
//! pending prompt, and `approve` answers it so the blocked tool can proceed.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use ide_agent::{AgentEvent, ApprovalRequest};
use ide_core::Message;
use tokio::sync::mpsc::{error::TryRecvError, UnboundedReceiver};

/// The finished turn's grown history, or the error that ended it.
pub type TurnResult = Result<Vec<Message>, String>;

/// A pending approval, safe to send over the wire (no responder).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ApprovalView {
    pub tool: String,
    pub path: Option<String>,
    pub preview: String,
}

/// One poll's worth of turn progress.
#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct TurnPoll {
    pub events: Vec<AgentEvent>,
    /// `true` once the run loop has finished (the events channel closed).
    pub done: bool,
    /// The final history, present exactly once on the poll that reports `done`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub messages: Option<TurnResult>,
    /// A tool waiting for approval, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<ApprovalView>,
}

/// Owns the receiving end of a running turn and flags cancellation.
pub struct TurnManager {
    rx: Option<UnboundedReceiver<AgentEvent>>,
    buffer: Vec<AgentEvent>,
    done: bool,
    cancel: Arc<AtomicBool>,
    finished: Arc<Mutex<Option<TurnResult>>>,
    approvals: Option<mpsc::Receiver<ApprovalRequest>>,
    pending: Option<ApprovalView>,
    responder: Option<mpsc::SyncSender<bool>>,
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
            approvals: None,
            pending: None,
            responder: None,
        }
    }

    /// Begin a turn fed by `rx`. The sender side stores the result in `finished`
    /// and only then drops its sender, so `done` and `messages` always agree.
    /// `approvals` is the receiving end of the agent's approval gate (only set
    /// in Ask mode).
    pub fn begin(
        rx: UnboundedReceiver<AgentEvent>,
        cancel: Arc<AtomicBool>,
        finished: Arc<Mutex<Option<TurnResult>>>,
        approvals: Option<mpsc::Receiver<ApprovalRequest>>,
    ) -> Self {
        Self {
            rx: Some(rx),
            buffer: Vec::new(),
            done: false,
            cancel,
            finished,
            approvals,
            pending: None,
            responder: None,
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
        // The agent blocks on at most one approval at a time, so at most one
        // request is ever outstanding.
        if self.responder.is_none() {
            if let Some(rx) = &self.approvals {
                if let Ok(request) = rx.try_recv() {
                    self.pending = Some(ApprovalView {
                        tool: request.tool,
                        path: request.path,
                        preview: request.preview,
                    });
                    self.responder = Some(request.responder);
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
            approval: self.pending.clone(),
        }
    }

    /// Answer the pending approval (no-op when there is none).
    pub fn approve(&mut self, decision: bool) {
        if let Some(responder) = self.responder.take() {
            let _ = responder.send(decision);
            self.pending = None;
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
    use ide_agent::{approval_channel, TokenUsage};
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
        assert!(poll.approval.is_none());
        assert!(!turns.active());
    }

    #[test]
    fn drains_events_then_reports_done_with_history() {
        let (tx, rx) = unbounded_channel();
        let finished = slot();
        let mut turns =
            TurnManager::begin(rx, Arc::new(AtomicBool::new(false)), finished.clone(), None);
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
        let mut turns =
            TurnManager::begin(rx, Arc::new(AtomicBool::new(false)), finished.clone(), None);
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
        let turns = TurnManager::begin(rx, flag.clone(), slot(), None);
        turns.stop();
        assert!(flag.load(Ordering::SeqCst));
    }

    #[test]
    fn surfaces_and_answers_a_pending_approval() {
        let (tx, rx) = unbounded_channel();
        let (gate, approvals) = approval_channel();
        let mut turns = TurnManager::begin(
            rx,
            Arc::new(AtomicBool::new(false)),
            slot(),
            Some(approvals),
        );
        // The turn thread is blocked inside `approve`; run it off the test
        // thread and read the decision back.
        let gate = gate.clone();
        std::thread::spawn(move || {
            gate.approve(ide_agent::ApprovalPrompt {
                tool: "write_file".into(),
                path: Some("src/main.rs".into()),
                preview: "+hello".into(),
            })
        });
        // Wait for the request to arrive.
        let mut poll = turns.poll();
        for _ in 0..50 {
            if poll.approval.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            poll = turns.poll();
        }
        let approval = poll.approval.expect("approval surfaced");
        assert_eq!(approval.tool, "write_file");
        assert_eq!(approval.path.as_deref(), Some("src/main.rs"));
        turns.approve(true);
        // It is consumed once answered.
        assert!(turns.poll().approval.is_none());
        let _ = tx;
    }
}
