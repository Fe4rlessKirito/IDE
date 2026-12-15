//! Desktop control for Rush's agent (Windows).
//!
//! The agent gets three tools on top of this crate:
//! - `desktop_windows` — list visible top-level windows (process, title, rect).
//! - `desktop_read` — read a program's UI Automation controls (name, role,
//!   bounds, patterns) **and** a screenshot of the window (or the whole desktop).
//! - `desktop_click` — click a control by ref/name or by screen coordinates.
//!
//! Design decisions (kept in `AGENTS.md`):
//! - **Background-first.** Reading uses UI Automation; clicking prefers UIA
//!   patterns (`Invoke`/`Toggle`/`Select`/`Expand`), then posted window messages,
//!   so the user's own mouse/keyboard stay free. A foreground `SendInput` path is
//!   opt-in (`foreground: true`).
//! - **Agent cursor + highlight.** A top-most, click-through layered overlay
//!   draws a border around the target window (or the whole desktop), the agent's
//!   own cursor, and a click ring. A small top-of-screen pill shows the global
//!   kill-switch hotkey (`Ctrl+Alt+Shift+D`, click the pill to disarm too).
//! - **Kill switch is the gate.** Desktop control starts armed; the hotkey (or
//!   pill click) disarms it, and every desktop call refuses until re-armed.
//!   There are no per-call approval prompts.
//! - **Screenshots reach the model** as a transient image appended to the next
//!   provider request (the agent loop pulls them with [`take_pending_image`]).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

#[cfg(windows)]
mod imp;

/// A rectangle in physical screen coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl ScreenRect {
    pub fn center(&self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// A visible top-level window.
#[derive(Debug, Clone)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub pid: u32,
    pub process: String,
    pub title: String,
    pub class: String,
    pub rect: ScreenRect,
    pub minimized: bool,
}

/// A screenshot queued for the next model request.
#[derive(Debug, Clone)]
pub struct PendingImage {
    pub media_type: String,
    pub data: String,
    pub caption: String,
}

/// Arguments for [`click`]. Exactly one target form is used: `reference`, `name`
/// (+ optional `role`), or `x`+`y`.
#[derive(Debug, Clone, Default)]
pub struct ClickRequest {
    pub program: Option<String>,
    pub reference: Option<String>,
    pub name: Option<String>,
    pub role: Option<String>,
    pub x: Option<i32>,
    pub y: Option<i32>,
    /// Opt-in foreground click: moves the real cursor and focuses the window.
    /// Background clicks are preferred and do not disturb the user.
    pub foreground: bool,
}

/// Result of a [`read`] call.
#[derive(Debug, Clone)]
pub struct ReadOutput {
    pub text: String,
    pub windows: Vec<WindowInfo>,
    pub screenshot: Option<PendingImage>,
}

/// Hotkey name shown in the prompt and overlay pill.
pub const HOTKEY_HINT: &str = "Ctrl+Alt+Shift+D";

/// Error text when desktop mode is disarmed.
pub const DISABLED_MSG: &str =
    "desktop control is disabled — press Ctrl+Alt+Shift+D (or click the top-of-screen pill) to re-enable it";

/// Desktop mode starts armed; the hotkey (or pill) is the kill switch.
static ARMED: AtomicBool = AtomicBool::new(true);
static PENDING_IMAGE: Mutex<Option<PendingImage>> = Mutex::new(None);

/// Initialize the overlay/hotkey (idempotent). Called once per process that can
/// run agent tools: `rushd` in daemon mode, or the GUI for in-process turns.
pub fn init() {
    #[cfg(windows)]
    imp::init();
}

/// Whether desktop mode is currently armed.
pub fn is_armed() -> bool {
    ARMED.load(Ordering::SeqCst)
}

/// Arm/disarm desktop mode. Disarming clears any highlight immediately.
pub fn set_armed(armed: bool) {
    let prev = ARMED.swap(armed, Ordering::SeqCst);
    if prev != armed {
        #[cfg(windows)]
        imp::on_armed_changed(armed);
    }
}

/// Flip desktop mode and return the new state.
pub fn toggle_armed() -> bool {
    let next = !is_armed();
    set_armed(next);
    next
}

/// Queue a screenshot for the next model request.
pub fn set_pending_image(image: PendingImage) {
    if let Ok(mut slot) = PENDING_IMAGE.lock() {
        *slot = Some(image);
    }
}

/// Take the queued screenshot, clearing it. The agent loop calls this after a
/// tool batch and injects the image into the next request view.
pub fn take_pending_image() -> Option<PendingImage> {
    PENDING_IMAGE.lock().ok().and_then(|mut slot| slot.take())
}

/// Discard any queued screenshot (e.g. at the start of a new turn).
pub fn clear_pending_image() {
    if let Ok(mut slot) = PENDING_IMAGE.lock() {
        *slot = None;
    }
}

/// True when `program` means "the whole desktop" rather than a specific window.
pub fn is_all_programs(program: &str) -> bool {
    let p = program.trim().to_ascii_lowercase();
    p.is_empty() || matches!(p.as_str(), "*" | "all" | "everything" | "desktop")
}

/// Does `program` select this window? Accepts a process name (`notepad`,
/// `notepad.exe`), a window title substring, a window class, `0x<HWND>`, or a
/// numeric PID.
pub fn window_matches(program: &str, window: &WindowInfo) -> bool {
    let p = program.trim().to_ascii_lowercase();
    if is_all_programs(&p) {
        return true;
    }
    if let Some(hex) = p.strip_prefix("0x") {
        if let Ok(value) = isize::from_str_radix(hex, 16) {
            if window.hwnd == value {
                return true;
            }
        }
    }
    let process = window.process.to_ascii_lowercase();
    let process_no_ext = process.strip_suffix(".exe").unwrap_or(&process);
    let title = window.title.to_ascii_lowercase();
    let class = window.class.to_ascii_lowercase();
    if process == p
        || process_no_ext == p
        || process.contains(&p)
        || title.contains(&p)
        || class.contains(&p)
    {
        return true;
    }
    p.parse::<u32>()
        .map(|pid| pid == window.pid)
        .unwrap_or(false)
}

/// Pick the windows targeted by `program` (omitted = everything). Preserves the
/// z-order (top-most first) so later steps can take the first match.
pub fn select_targets(windows: &[WindowInfo], program: Option<&str>) -> Vec<WindowInfo> {
    match program.map(str::trim).filter(|p| !is_all_programs(p)) {
        None => windows.to_vec(),
        Some(p) => windows
            .iter()
            .filter(|window| window_matches(p, window))
            .cloned()
            .collect(),
    }
}

/// Enumerate visible top-level windows, top-most first.
pub fn windows() -> Result<Vec<WindowInfo>, String> {
    #[cfg(windows)]
    {
        imp::windows()
    }
    #[cfg(not(windows))]
    {
        Err("desktop control is only available on Windows".into())
    }
}

/// Read UIA controls + (optionally) a screenshot for `program` (omitted = whole
/// desktop). Arms the overlay highlight for the target.
pub fn read(program: Option<&str>, want_screenshot: bool) -> Result<ReadOutput, String> {
    if !is_armed() {
        return Err(DISABLED_MSG.into());
    }
    #[cfg(windows)]
    {
        imp::read(program, want_screenshot)
    }
    #[cfg(not(windows))]
    {
        let _ = (program, want_screenshot);
        Err("desktop control is only available on Windows".into())
    }
}

/// Click a control or point. Returns a description of the method used.
pub fn click(request: ClickRequest) -> Result<String, String> {
    if !is_armed() {
        return Err(DISABLED_MSG.into());
    }
    #[cfg(windows)]
    {
        imp::click(request)
    }
    #[cfg(not(windows))]
    {
        let _ = request;
        Err("desktop control is only available on Windows".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(hwnd: isize, pid: u32, process: &str, title: &str, class: &str) -> WindowInfo {
        WindowInfo {
            hwnd,
            pid,
            process: process.into(),
            title: title.into(),
            class: class.into(),
            rect: ScreenRect {
                x: 0,
                y: 0,
                w: 100,
                h: 100,
            },
            minimized: false,
        }
    }

    #[test]
    fn program_matching_accepts_process_title_class_hwnd_and_pid() {
        let notepad = win(0x1234, 42, "notepad.exe", "Untitled - Notepad", "Notepad");
        assert!(window_matches("notepad", &notepad));
        assert!(window_matches("Notepad.exe", &notepad));
        assert!(window_matches("Untitled", &notepad));
        assert!(window_matches("0x1234", &notepad));
        assert!(window_matches("42", &notepad));
        assert!(!window_matches("calc", &notepad));
        assert!(!window_matches("0x9999", &notepad));
    }

    #[test]
    fn everything_means_every_window() {
        let a = win(1, 1, "a.exe", "A", "CLS");
        let b = win(2, 2, "b.exe", "B", "CLS");
        let all = vec![a.clone(), b.clone()];
        assert_eq!(select_targets(&all, None).len(), 2);
        assert_eq!(select_targets(&all, Some("*")).len(), 2);
        assert_eq!(select_targets(&all, Some("everything")).len(), 2);
        let only = select_targets(&all, Some("b.exe"));
        assert_eq!(only.len(), 1);
        assert_eq!(only[0].hwnd, 2);
        assert!(select_targets(&all, Some("missing")).is_empty());
    }

    #[test]
    fn rect_helpers() {
        let r = ScreenRect {
            x: 10,
            y: 20,
            w: 100,
            h: 40,
        };
        assert_eq!(r.center(), (60, 40));
        assert!(r.contains(10, 20));
        assert!(r.contains(109, 59));
        assert!(!r.contains(110, 40));
        assert!(!r.contains(10, 60));
    }

    #[test]
    fn armed_state_toggles_and_disabled_read_is_refused() {
        let previous = is_armed();
        set_armed(false);
        assert!(!is_armed());
        let err = read(None, false).unwrap_err();
        assert!(err.contains("disabled"), "unexpected: {err}");
        let err = click(ClickRequest::default()).unwrap_err();
        assert!(err.contains("disabled"), "unexpected: {err}");
        set_armed(true);
        assert!(is_armed());
        set_armed(previous);
    }
}
