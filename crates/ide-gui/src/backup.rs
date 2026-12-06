//! Crash-safe backups of dirty buffers.
//!
//! Every open file with unsaved edits is periodically mirrored to a small JSON
//! file under `<config>/backups/`. If the process dies before the usual
//! save/discard prompt runs, the next launch finds them and offers to restore.
//! A backup is removed as soon as its file is saved or closed.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// One recoverable buffer: its original path and the unsaved text.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Backup {
    pub path: PathBuf,
    pub text: String,
}

/// `<config dir>/backups`.
pub fn dir() -> PathBuf {
    ide_core::config::Config::dir().join("backups")
}

fn file_in(dir: &Path, original: &Path) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    original.to_string_lossy().hash(&mut hasher);
    dir.join(format!("{:016x}.json", hasher.finish()))
}

fn write_in(dir: &Path, original: &Path, text: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let payload = Backup {
        path: original.to_path_buf(),
        text: text.to_string(),
    };
    let json = serde_json::to_vec(&payload)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    std::fs::write(file_in(dir, original), json)
}

fn remove_in(dir: &Path, original: &Path) {
    let _ = std::fs::remove_file(file_in(dir, original));
}

fn scan_in(dir: &Path) -> Vec<Backup> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        match serde_json::from_slice::<Backup>(&bytes) {
            Ok(backup) if backup.path.exists() => out.push(backup),
            _ => {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    out
}

/// Mirror `text` for `original` to the shadow directory.
pub fn write(original: &Path, text: &str) -> std::io::Result<()> {
    write_in(&dir(), original, text)
}

/// Forget the backup for `original` (after a save or a close).
pub fn remove(original: &Path) {
    remove_in(&dir(), original)
}

/// All recoverable backups, dropping entries whose original no longer exists.
pub fn scan() -> Vec<Backup> {
    scan_in(&dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_scan_remove_round_trip() {
        let dir = std::env::temp_dir().join(format!(
            "rush-backup-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let original = dir.join("main.rs");
        std::fs::write(&original, "on disk").unwrap();

        write_in(&dir, &original, "unsaved").unwrap();
        let found = scan_in(&dir);
        assert!(found
            .iter()
            .any(|backup| backup.path == original && backup.text == "unsaved"));

        remove_in(&dir, &original);
        assert!(!scan_in(&dir).iter().any(|backup| backup.path == original));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_drops_missing_files() {
        let dir = std::env::temp_dir().join(format!(
            "rush-backup-missing-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let original = dir.join("gone.rs");
        std::fs::write(&original, "x").unwrap();
        write_in(&dir, &original, "unsaved").unwrap();
        std::fs::remove_file(&original).unwrap();
        assert!(scan_in(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
