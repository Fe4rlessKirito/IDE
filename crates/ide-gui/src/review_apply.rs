//! Atomic multi-file writes for the review surface.
//!
//! The review lets the user keep or revert individual hunks. Writing those
//! decisions back should not clobber a file that changed on disk since it was
//! captured, and a multi-file apply should not leave half the files written if
//! one write fails. [`apply_many`] does both: it preflights every file for a
//! conflict (disk content differs from what the review captured), and rolls back
//! the files it already wrote if a later write errors.

use std::path::{Path, PathBuf};

/// One file to write: what the review captured (`expected`) and what to write
/// now (`desired`).
#[derive(Debug, Clone)]
pub struct PendingWrite {
    pub path: PathBuf,
    /// The file's content when the review captured it.
    pub expected: String,
    /// The content to write now.
    pub desired: String,
    /// Whether the file existed at capture time. A file that did not exist must
    /// still be absent to count as conflict-free.
    pub existed: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ApplyOutcome {
    pub written: usize,
}

#[derive(Debug, Default)]
pub struct ApplyError {
    /// Files whose on-disk content no longer matches `expected`. Nothing is
    /// written when this is non-empty.
    pub conflicts: Vec<PathBuf>,
    /// A write failed after preflight succeeded; earlier writes were rolled
    /// back. Holds the failing path and the error.
    pub write_error: Option<(PathBuf, std::io::Error)>,
}

/// Whether `path` no longer matches what the review captured.
fn is_conflict(path: &Path, expected: &str, existed: bool) -> bool {
    match std::fs::read_to_string(path) {
        Ok(current) => current != expected,
        // Could not read: a conflict if we expected the file to exist, otherwise
        // fine (it is still absent).
        Err(_) => existed,
    }
}

/// Write all `writes` as one operation. Returns an [`ApplyError`] with the
/// conflicting files (and writes nothing) or the failed write (after rolling
/// back the files already written).
pub fn apply_many(writes: &[PendingWrite]) -> Result<ApplyOutcome, ApplyError> {
    // Preflight: never modify anything if any file conflicts.
    let conflicts: Vec<PathBuf> = writes
        .iter()
        .filter(|write| is_conflict(&write.path, &write.expected, write.existed))
        .map(|write| write.path.clone())
        .collect();
    if !conflicts.is_empty() {
        return Err(ApplyError {
            conflicts,
            write_error: None,
        });
    }

    // Snapshot each file so a later failure can restore it, then write.
    let mut done: Vec<(PathBuf, Option<String>)> = Vec::with_capacity(writes.len());
    for write in writes {
        let previous = if write.existed {
            std::fs::read_to_string(&write.path).ok()
        } else {
            None
        };
        if let Err(err) = std::fs::write(&write.path, write.desired.as_bytes()) {
            for (path, prev) in done.iter().rev() {
                match prev {
                    Some(text) => {
                        let _ = std::fs::write(path, text.as_bytes());
                    }
                    None => {
                        let _ = std::fs::remove_file(path);
                    }
                }
            }
            return Err(ApplyError {
                conflicts: Vec::new(),
                write_error: Some((write.path.clone(), err)),
            });
        }
        done.push((write.path.clone(), previous));
    }

    Ok(ApplyOutcome {
        written: writes.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rush-apply-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn writes_multiple_files_when_clean() {
        let dir = temp_dir("clean");
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        std::fs::write(&a, "old a").unwrap();
        std::fs::write(&b, "old b").unwrap();

        let writes = vec![
            PendingWrite {
                path: a.clone(),
                expected: "old a".into(),
                desired: "new a".into(),
                existed: true,
            },
            PendingWrite {
                path: b.clone(),
                expected: "old b".into(),
                desired: "new b".into(),
                existed: true,
            },
        ];
        let outcome = apply_many(&writes).unwrap();
        assert_eq!(outcome.written, 2);
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "new a");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "new b");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn conflict_aborts_before_any_write() {
        let dir = temp_dir("conflict");
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        std::fs::write(&a, "old a").unwrap();
        // `b` was changed on disk after the review captured "old b".
        std::fs::write(&b, "externally edited").unwrap();

        let writes = vec![
            PendingWrite {
                path: a.clone(),
                expected: "old a".into(),
                desired: "new a".into(),
                existed: true,
            },
            PendingWrite {
                path: b.clone(),
                expected: "old b".into(),
                desired: "new b".into(),
                existed: true,
            },
        ];
        let err = apply_many(&writes).unwrap_err();
        assert_eq!(err.conflicts, vec![b.clone()]);
        assert!(err.write_error.is_none());
        // Nothing was written: `a` is untouched.
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "old a");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "externally edited");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_expected_file_is_a_conflict() {
        let dir = temp_dir("missing");
        let gone = dir.join("gone.txt");
        let writes = vec![PendingWrite {
            path: gone,
            expected: "was here".into(),
            desired: "new".into(),
            existed: true,
        }];
        let err = apply_many(&writes).unwrap_err();
        assert_eq!(err.conflicts.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_file_is_created_and_absent_is_not_a_conflict() {
        let dir = temp_dir("new");
        let path = dir.join("created.txt");
        let writes = vec![PendingWrite {
            path: path.clone(),
            expected: String::new(),
            desired: "fresh".into(),
            existed: false,
        }];
        apply_many(&writes).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "fresh");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_write_rolls_back_the_earlier_files() {
        let dir = temp_dir("rollback");
        let a = dir.join("a.txt");
        std::fs::write(&a, "old a").unwrap();
        // Writing to a directory path fails, forcing a rollback of `a`.
        let blocked = dir.join("blocked");
        std::fs::create_dir_all(&blocked).unwrap();

        let writes = vec![
            PendingWrite {
                path: a.clone(),
                expected: "old a".into(),
                desired: "new a".into(),
                existed: true,
            },
            PendingWrite {
                path: blocked,
                expected: String::new(),
                desired: "nope".into(),
                existed: false,
            },
        ];
        let err = apply_many(&writes).unwrap_err();
        assert!(err.write_error.is_some(), "expected a write error");
        // The first file was restored to its pre-apply content.
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "old a");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
