//! Records which files a turn touched, and what they looked like before.
//!
//! The agent only *writes* files; review (Keep / Undo per hunk) is a frontend
//! concern. To make that possible the mutating tools stash the pre-edit content
//! here — once per path, so the base is always the state at the start of the
//! turn, regardless of how many edits hit the same file.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// A file the agent edited during a turn.
#[derive(Debug, Clone)]
pub struct FileChange {
    /// Absolute path of the edited file.
    pub path: PathBuf,
    /// File contents before the turn; `None` means the file was created.
    pub before: Option<String>,
}

/// A shared, thread-safe log of edits made during a turn.
#[derive(Clone, Default)]
pub struct ChangeLedger {
    changes: Arc<Mutex<Vec<FileChange>>>,
}

impl ChangeLedger {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record the pre-edit content for `path`, ignoring later edits to the same
    /// file so the recorded base is the start-of-turn state.
    pub fn record(&self, path: PathBuf, before: Option<String>) {
        let mut changes = self.changes.lock().unwrap();
        if !changes.iter().any(|change| change.path == path) {
            changes.push(FileChange { path, before });
        }
    }

    /// All changes recorded so far, in the order they were first edited.
    pub fn snapshot(&self) -> Vec<FileChange> {
        self.changes.lock().unwrap().clone()
    }

    pub fn len(&self) -> usize {
        self.changes.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Forget everything (call at the start of a turn).
    pub fn clear(&self) {
        self.changes.lock().unwrap().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_first_before_for_each_path() {
        let ledger = ChangeLedger::new();
        ledger.record(PathBuf::from("/a"), Some("one".into()));
        ledger.record(PathBuf::from("/a"), Some("two".into()));
        ledger.record(PathBuf::from("/b"), None);

        let snapshot = ledger.snapshot();
        assert_eq!(snapshot.len(), 2);
        assert_eq!(snapshot[0].before.as_deref(), Some("one"));
        assert_eq!(snapshot[1].before, None);
    }

    #[test]
    fn clear_empties_the_log() {
        let ledger = ChangeLedger::new();
        ledger.record(PathBuf::from("/a"), None);
        ledger.clear();
        assert!(ledger.snapshot().is_empty());
    }
}
