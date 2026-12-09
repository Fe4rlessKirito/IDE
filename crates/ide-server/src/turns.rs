//! Buffers the events of one running agent turn for polling clients.
//!
//! The transport is request/response, so a turn is started with one request
//! (`agent_start`) and its `AgentEvent`s are drained by repeated `agent_poll`
//! requests until `done`. The turn runs on the tokio runtime and pushes into an
//! unbounded channel the manager owns the receiving end of.
//!
//! Every event is kept in an append-only journal for the life of the turn, and
//! `agent_poll` returns the slice from a client-supplied cursor. That is what
//! makes **reattach** work: a client that connected late (or after the previous
//! GUI died) polls from `0` and rebuilds the whole turn from the journal. When
//! it finishes, the grown history is stored in a shared slot the manager reads
//! back once.
//!
//! Ask-mode approvals are carried the same way: the agent's gate posts an
//! `ApprovalRequest` into a second channel the manager owns, `poll` surfaces the
//! pending prompt, and `approve` answers it so the blocked tool can proceed.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use ide_agent::{AgentEvent, ApprovalRequest};
use ide_core::ids::{ProjectId, SessionId};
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

/// What a (re)connecting client needs to know about the current turn.
#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct TurnStatus {
    /// Whether a turn is running.
    pub active: bool,
    /// The project the turn belongs to (for reattach UI context).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<ProjectId>,
    /// The session the turn belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// The history the turn started from (so a reattached client shows the
    /// user's message immediately, before the final history arrives).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input: Vec<Message>,
}

/// One poll's worth of turn progress.
#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct TurnPoll {
    /// Events from the requested cursor to the current end of the journal.
    pub events: Vec<AgentEvent>,
    /// The journal length after this batch; pass it back as the next `since`.
    pub seq: usize,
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
    journal: Vec<AgentEvent>,
    done: bool,
    cancel: Arc<AtomicBool>,
    finished: Arc<Mutex<Option<TurnResult>>>,
    approvals: Option<mpsc::Receiver<ApprovalRequest>>,
    pending: Option<ApprovalView>,
    responder: Option<mpsc::SyncSender<bool>>,
    project: Option<ProjectId>,
    session: Option<SessionId>,
    /// The history the turn started from, kept for reattach.
    input: Vec<Message>,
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
            journal: Vec::new(),
            done: true,
            cancel: Arc::new(AtomicBool::new(false)),
            finished: Arc::new(Mutex::new(None)),
            approvals: None,
            pending: None,
            responder: None,
            project: None,
            session: None,
            input: Vec::new(),
        }
    }

    /// Begin a turn fed by `rx`. The sender side stores the result in `finished`
    /// and only then drops its sender, so `done` and `messages` always agree.
    /// `approvals` is the receiving end of the agent's approval gate (only set
    /// in Ask mode). `project`/`session` tag the turn so a reattaching client
    /// can restore the right chat.
    pub fn begin(
        rx: UnboundedReceiver<AgentEvent>,
        cancel: Arc<AtomicBool>,
        finished: Arc<Mutex<Option<TurnResult>>>,
        approvals: Option<mpsc::Receiver<ApprovalRequest>>,
        project: Option<ProjectId>,
        session: Option<SessionId>,
        input: Vec<Message>,
    ) -> Self {
        Self {
            rx: Some(rx),
            journal: Vec::new(),
            done: false,
            cancel,
            finished,
            approvals,
            pending: None,
            responder: None,
            project,
            session,
            input,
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

    /// The current turn, for a client that just connected.
    pub fn status(&self) -> TurnStatus {
        TurnStatus {
            active: self.active(),
            project_id: self.project,
            session_id: self.session,
            input: self.input.clone(),
        }
    }

    /// Drain whatever has arrived into the journal and return the events from
    /// `since` to the end, plus whether the turn has finished.
    pub fn poll(&mut self, since: usize) -> TurnPoll {
        if let Some(rx) = &mut self.rx {
            loop {
                match rx.try_recv() {
                    Ok(event) => self.journal.push(event),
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
        let events = self
            .journal
            .get(since.min(self.journal.len())..)
            .unwrap_or(&[])
            .to_vec();
        let messages = if self.done {
            self.finished.lock().ok().and_then(|mut slot| slot.take())
        } else {
            None
        };
        TurnPoll {
            events,
            seq: self.journal.len(),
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

    /// Ask the running turn to stop. The agent checks the flag between steps
    /// *and* while a tool runs, so a long tool or a pending approval is aborted
    /// too.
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

    fn begin(rx: UnboundedReceiver<AgentEvent>) -> TurnManager {
        TurnManager::begin(
            rx,
            Arc::new(AtomicBool::new(false)),
            slot(),
            None,
            None,
            None,
            Vec::new(),
        )
    }

    #[test]
    fn idle_turn_polls_done_and_empty() {
        let mut turns = TurnManager::idle();
        let poll = turns.poll(0);
        assert!(poll.done);
        assert!(poll.events.is_empty());
        assert!(poll.messages.is_none());
        assert!(poll.approval.is_none());
        assert!(!turns.active());
        assert!(!turns.status().active);
    }

    #[test]
    fn a_late_client_replays_the_whole_journal() {
        let (tx, rx) = unbounded_channel();
        let mut turns = begin(rx);
        tx.send(AgentEvent::TextDelta("hel".into())).unwrap();
        tx.send(AgentEvent::TextDelta("lo".into())).unwrap();
        tx.send(AgentEvent::Usage(TokenUsage::default())).unwrap();

        // Polling from 0 returns everything and advances the cursor.
        let poll = turns.poll(0);
        assert_eq!(poll.events.len(), 3);
        assert_eq!(poll.seq, 3);
        assert!(!poll.done);

        // Polling from the cursor returns nothing new.
        let poll = turns.poll(3);
        assert!(poll.events.is_empty());
        assert_eq!(poll.seq, 3);

        // A reattaching client replays the same events from 0.
        let replay = turns.poll(0);
        assert_eq!(replay.events.len(), 3);

        // New events land after the cursor.
        tx.send(AgentEvent::TextDelta("!".into())).unwrap();
        let poll = turns.poll(3);
        assert_eq!(poll.events.len(), 1);
        assert_eq!(poll.seq, 4);
    }

    #[test]
    fn reports_history_then_done() {
        let (tx, rx) = unbounded_channel();
        let mut turns = begin(rx);
        tx.send(AgentEvent::TextDelta("x".into())).unwrap();
        let finished = turns.finished.clone();
        *finished.lock().unwrap() = Some(Ok(vec![Message::user("hi")]));
        drop(tx);

        let poll = turns.poll(0);
        assert!(poll.done);
        assert_eq!(poll.messages.as_ref().unwrap().as_ref().unwrap().len(), 1);
        // History is handed over exactly once.
        assert!(turns.poll(0).messages.is_none());
    }

    #[test]
    fn stop_sets_the_cancel_flag() {
        let (_tx, rx) = unbounded_channel();
        let flag = Arc::new(AtomicBool::new(false));
        let turns = TurnManager::begin(rx, flag.clone(), slot(), None, None, None, Vec::new());
        turns.stop();
        assert!(flag.load(Ordering::SeqCst));
    }

    #[test]
    fn status_carries_project_and_session() {
        let (_tx, rx) = unbounded_channel();
        let project = ProjectId::new();
        let session = SessionId::new();
        let turns = TurnManager::begin(
            rx,
            Arc::new(AtomicBool::new(false)),
            slot(),
            None,
            Some(project),
            Some(session),
            vec![Message::user("hello")],
        );
        let status = turns.status();
        assert!(status.active);
        assert_eq!(status.project_id, Some(project));
        assert_eq!(status.session_id, Some(session));
        assert_eq!(status.input.len(), 1);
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
            None,
            None,
            Vec::new(),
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
        let mut poll = turns.poll(0);
        for _ in 0..50 {
            if poll.approval.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            poll = turns.poll(0);
        }
        let approval = poll.approval.expect("approval surfaced");
        assert_eq!(approval.tool, "write_file");
        assert_eq!(approval.path.as_deref(), Some("src/main.rs"));
        turns.approve(true);
        assert!(turns.poll(0).approval.is_none());
        let _ = tx;
    }
}
