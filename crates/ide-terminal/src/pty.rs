//! Spawns a shell on a real PTY and keeps a [`Screen`] in sync with its output.
//!
//! All blocking I/O happens on a reader thread; the UI drains the channel with
//! [`Terminal::drain`], which never blocks. Input is written straight to the
//! master side.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};

use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};

use crate::vt::Screen;

#[derive(Debug, thiserror::Error)]
pub enum TerminalError {
    #[error("pty: {0}")]
    Pty(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// The shell Rush launches when nothing else is configured.
pub fn default_shell() -> (String, Vec<String>) {
    if let Ok(shell) = std::env::var("RUSH_SHELL") {
        return (shell, Vec::new());
    }
    #[cfg(windows)]
    {
        // PowerShell ships with every supported Windows. Probing it by running
        // a child process here used to block the UI for ~1 s on the first
        // terminal open; just launch it and let the PTY report a spawn error.
        ("powershell.exe".into(), vec!["-NoLogo".into()])
    }
    #[cfg(not(windows))]
    {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        (shell, Vec::new())
    }
}

/// A live shell session attached to a VT screen.
pub struct Terminal {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    rx: Receiver<Vec<u8>>,
    screen: Screen,
    cols: u16,
    rows: u16,
    cwd: PathBuf,
    closed: bool,
}

impl Terminal {
    /// Spawn a shell in `cwd` sized to `cols` × `rows`.
    pub fn spawn(cwd: &Path, cols: u16, rows: u16) -> Result<Self, TerminalError> {
        let cols = cols.max(2);
        let rows = rows.max(2);
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| TerminalError::Pty(err.to_string()))?;

        let (program, args) = default_shell();
        let command_for = |program: &str, args: &[String]| {
            let mut command = CommandBuilder::new(program);
            for arg in args {
                command.arg(arg);
            }
            command.cwd(cwd);
            command
        };
        let mut spawned = pair.slave.spawn_command(command_for(&program, &args));
        // If PowerShell is somehow unavailable, fall back to cmd.exe without
        // blocking the UI on a probe first.
        if spawned.is_err() && program.eq_ignore_ascii_case("powershell.exe") {
            let comspec = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into());
            spawned = pair.slave.spawn_command(command_for(&comspec, &[]));
        }
        let child = spawned.map_err(|err| TerminalError::Pty(err.to_string()))?;
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|err| TerminalError::Pty(err.to_string()))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|err| TerminalError::Pty(err.to_string()))?;

        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || read_loop(&mut reader, tx));

        Ok(Self {
            master: pair.master,
            writer,
            child,
            rx,
            screen: Screen::new(cols as usize, rows as usize),
            cols,
            rows,
            cwd: cwd.to_path_buf(),
            closed: false,
        })
    }

    /// Feed any buffered pty output into the screen. Returns whether the screen
    /// changed (so the UI can repaint without a timer).
    pub fn drain(&mut self) -> bool {
        let mut changed = false;
        loop {
            match self.rx.try_recv() {
                Ok(chunk) => {
                    self.screen.feed(&chunk);
                    // Answer terminal queries (e.g. ConPTY's cursor-position
                    // request) so the shell starts painting.
                    let responses = self.screen.take_responses();
                    if !responses.is_empty() {
                        for response in responses {
                            let _ = self.writer.write_all(&response);
                        }
                        let _ = self.writer.flush();
                    }
                    changed = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.closed = true;
                    break;
                }
            }
        }
        changed
    }

    /// Send raw bytes (keystrokes, pasted text) to the shell.
    pub fn input(&mut self, bytes: &[u8]) {
        let _ = self.writer.write_all(bytes);
        let _ = self.writer.flush();
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        let cols = cols.max(2);
        let rows = rows.max(2);
        if cols == self.cols && rows == self.rows {
            return;
        }
        self.cols = cols;
        self.rows = rows;
        self.screen.resize(cols as usize, rows as usize);
        let _ = self.master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        });
    }

    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    pub fn cols(&self) -> u16 {
        self.cols
    }

    pub fn rows(&self) -> u16 {
        self.rows
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub fn is_alive(&mut self) -> bool {
        !self.closed && matches!(self.child.try_wait(), Ok(None))
    }

    pub fn kill(&mut self) {
        let _ = self.child.kill();
        self.closed = true;
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.kill();
    }
}

fn read_loop(reader: &mut Box<dyn Read + Send>, tx: Sender<Vec<u8>>) {
    let mut buffer = [0u8; 8192];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                if tx.send(buffer[..n].to_vec()).is_err() {
                    break;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen_text(terminal: &Terminal) -> String {
        let screen = terminal.screen();
        (0..screen.total_rows())
            .map(|row| {
                screen
                    .row_cells(row)
                    .iter()
                    .map(|cell| cell.ch)
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn spawns_a_shell_and_shows_output() {
        #[cfg(windows)]
        std::env::set_var("RUSH_SHELL", "cmd.exe");
        #[cfg(not(windows))]
        std::env::set_var("RUSH_SHELL", "/bin/sh");

        let dir = std::env::temp_dir();
        let mut terminal = Terminal::spawn(&dir, 80, 24).expect("spawn shell");
        std::thread::sleep(std::time::Duration::from_millis(400));
        terminal.input(b"echo rush-term-ok\r");

        let mut found = false;
        for _ in 0..100 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            terminal.drain();
            if screen_text(&terminal).contains("rush-term-ok") {
                found = true;
                break;
            }
        }
        assert!(
            found,
            "shell output never appeared:\n{}",
            screen_text(&terminal)
        );
        terminal.kill();
    }
}
