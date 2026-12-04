//! Integrated terminal: a real PTY plus a VT screen the UI can render.

pub mod pty;
pub mod vt;

pub use pty::{default_shell, Terminal, TerminalError};
pub use vt::{Cell, Color, Screen, Style};
