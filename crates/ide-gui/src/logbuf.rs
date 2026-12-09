//! A bounded in-memory ring of recent `tracing` lines, shown by the log viewer.
//!
//! `install` registers the global buffer and `make_writer` returns a
//! `tracing_subscriber` writer that echoes to stderr *and* appends to the ring,
//! so the "Show logs" panel can display what the app has been logging.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};

/// A fixed-capacity FIFO of log lines.
pub struct LogBuffer {
    lines: Mutex<VecDeque<String>>,
    cap: usize,
}

impl LogBuffer {
    pub fn new(cap: usize) -> Self {
        Self {
            lines: Mutex::new(VecDeque::with_capacity(cap.max(1))),
            cap: cap.max(1),
        }
    }

    /// Append one line, dropping the oldest when at capacity.
    pub fn push(&self, line: String) {
        let mut lines = self.lines.lock().unwrap();
        if lines.len() == self.cap {
            lines.pop_front();
        }
        lines.push_back(line);
    }

    /// The buffered lines, oldest first.
    pub fn snapshot(&self) -> Vec<String> {
        self.lines.lock().unwrap().iter().cloned().collect()
    }

    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.lines.lock().unwrap().len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Write `lines` to a new timestamped file under `dir` (created if missing) so a
/// user can attach logs to a bug report. Returns the written path.
pub fn export(dir: &std::path::Path, lines: &[String]) -> std::io::Result<std::path::PathBuf> {
    std::fs::create_dir_all(dir)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    let path = dir.join(format!("rush-logs-{stamp}.log"));
    let mut file = std::fs::File::create(&path)?;
    writeln!(file, "# Rush IDE logs ({} lines)", lines.len())?;
    for line in lines {
        writeln!(file, "{line}")?;
    }
    file.flush()?;
    Ok(path)
}

static GLOBAL: OnceLock<Arc<LogBuffer>> = OnceLock::new();

/// Install the global log buffer (once). Safe to call repeatedly.
pub fn install(cap: usize) {
    let _ = GLOBAL.set(Arc::new(LogBuffer::new(cap)));
}

/// The global buffer (installed by [`install`] at startup).
pub fn buffer() -> Arc<LogBuffer> {
    GLOBAL.get().expect("log buffer installed").clone()
}

/// A `tracing_subscriber` writer that tees into the ring buffer.
pub struct MakeBufferWriter {
    buffer: Arc<LogBuffer>,
}

/// Build the writer for the global buffer.
pub fn make_writer() -> MakeBufferWriter {
    MakeBufferWriter { buffer: buffer() }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for MakeBufferWriter {
    type Writer = BufferWriter;
    fn make_writer(&'a self) -> Self::Writer {
        BufferWriter {
            buffer: self.buffer.clone(),
            pending: String::new(),
        }
    }
}

/// Writes complete lines to the ring (stderr is handled by the fmt layer's own
/// settings; we keep this writer side-effect free beyond the buffer).
pub struct BufferWriter {
    buffer: Arc<LogBuffer>,
    pending: String,
}

impl Write for BufferWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        // Tee to stdout so headless runs still see logs, and split into lines
        // for the ring.
        let _ = std::io::stdout().write_all(data);
        for ch in String::from_utf8_lossy(data).chars() {
            if ch == '\n' {
                if !self.pending.is_empty() {
                    self.buffer.push(std::mem::take(&mut self.pending));
                }
            } else {
                self.pending.push(ch);
            }
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if !self.pending.is_empty() {
            self.buffer.push(std::mem::take(&mut self.pending));
        }
        std::io::stdout().flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_drops_the_oldest_at_capacity() {
        let buffer = LogBuffer::new(3);
        for i in 0..5 {
            buffer.push(format!("line {i}"));
        }
        assert_eq!(buffer.len(), 3);
        let snapshot = buffer.snapshot();
        assert_eq!(snapshot, vec!["line 2", "line 3", "line 4"]);
    }

    #[test]
    fn writer_splits_on_newlines() {
        let buffer = Arc::new(LogBuffer::new(8));
        let mut writer = BufferWriter {
            buffer: buffer.clone(),
            pending: String::new(),
        };
        writer.write_all(b"hello\nwor").unwrap();
        writer.write_all(b"ld\n").unwrap();
        writer.flush().unwrap();
        assert_eq!(buffer.snapshot(), vec!["hello", "world"]);
    }

    #[test]
    fn empty_buffer_reports_empty() {
        let buffer = LogBuffer::new(4);
        assert!(buffer.is_empty());
        assert_eq!(buffer.snapshot().len(), 0);
    }

    #[test]
    fn export_writes_a_readable_log_file() {
        let dir = std::env::temp_dir().join(format!("rush-log-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lines = vec!["first line".to_string(), "second line".to_string()];
        let path = export(&dir, &lines).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("Rush IDE logs"), "{text}");
        assert!(text.contains("first line"), "{text}");
        assert!(text.contains("second line"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
