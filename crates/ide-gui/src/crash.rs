//! Local crash dumps.
//!
//! A panic anywhere in the process writes a small dump under
//! `<config>/crashes/` so a user can share what happened. Nothing is uploaded:
//! the file stays on disk.

use std::path::{Path, PathBuf};

/// Write a crash dump under `dir`, returning the file path.
pub fn write_dump_in(dir: &Path, payload: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    let path = dir.join(format!("crash-{stamp}.log"));
    std::fs::write(&path, payload)?;
    Ok(path)
}

/// Write a crash dump under the config dir's `crashes/`.
#[allow(dead_code)]
pub fn write_dump(payload: &str) -> std::io::Result<PathBuf> {
    write_dump_in(&ide_core::config::Config::dir().join("crashes"), payload)
}

/// Install a panic hook that writes dumps under `dir` (then runs the previous
/// hook).
pub fn install_hook_in(dir: PathBuf) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let payload = format!(
            "rush crashed\nthread: {}\npanic: {info}\n",
            thread.name().unwrap_or("<unnamed>")
        );
        match write_dump_in(&dir, &payload) {
            Ok(path) => eprintln!("crash dump written to {}", path.display()),
            Err(err) => eprintln!("failed to write crash dump: {err}"),
        }
        previous(info);
    }));
}

/// Install a panic hook that writes dumps under the config dir's `crashes/`.
pub fn install_hook() {
    install_hook_in(ide_core::config::Config::dir().join("crashes"));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "rush-crash-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn writes_a_dump_file() {
        let dir = temp_dir("write");
        let path = write_dump_in(&dir, "boom").unwrap();
        assert!(path.exists());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "boom");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hook_writes_a_dump_on_panic() {
        let dir = temp_dir("hook");
        install_hook_in(dir.clone());
        let _ = std::panic::catch_unwind(|| panic!("boom-hook-test"));
        let files = std::fs::read_dir(&dir)
            .map(|entries| entries.count())
            .unwrap_or(0);
        assert!(files >= 1, "expected a crash dump in {}", dir.display());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
