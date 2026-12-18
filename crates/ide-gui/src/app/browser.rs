//! Embedded Browser tab: the Brave browser window reparented into the right
//! tools panel, with WebView2 (`wry`) as a fallback when Brave is not installed.
//!
//! Brave is spawned with its own chrome (tabs + address bar + search), then its
//! top-level window is turned into a child of the eframe window and positioned
//! over the panel's content rect. It is hidden whenever the tab/modal is not
//! visible. `wry`/WebView2 is only built on Windows; elsewhere the tab shows
//! nothing until a fallback view is created.

use super::*;

/// Wry hands navigation events back on its own thread (WebView2 fallback).
pub(super) enum BrowserNav {
    Url(String),
    NewWindow(String),
}

/// The page the Browser opens to automatically.
pub(super) const BROWSER_HOME: &str = "https://www.google.com/";

/// Turn address-bar text into a URL: real URLs get a scheme, anything else is
/// searched with Google.
pub(super) fn browser_target(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    let looks_like_url = lower.contains("://")
        || lower.starts_with("localhost")
        || lower.starts_with("127.")
        || lower.starts_with("0.0.0.0")
        || lower.starts_with('[')
        || (trimmed.contains('.') && !trimmed.chars().any(char::is_whitespace));
    if looks_like_url {
        normalize_url(trimmed)
    } else {
        format!("{BROWSER_HOME}search?q={}", encode_query(trimmed))
    }
}

fn encode_query(text: &str) -> String {
    let mut out = String::new();
    for byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// A reparented Brave window (Windows only).
pub(super) struct BraveView {
    hwnd: isize,
    visible: bool,
}

impl RushApp {
    /// Navigate the embedded browser (opening it on the first call). Brave owns
    /// its own address bar, so once it is attached this only seeds the URL.
    pub(super) fn browser_navigate(&mut self, raw: &str) {
        let url = browser_target(raw);
        if url.is_empty() {
            self.report_error("enter a URL or search first");
            return;
        }
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            self.report_error("the browser only opens http and https URLs");
            return;
        }
        if let Some(view) = &self.browser {
            let _ = view.webview.load_url(&url);
        }
        self.browser_url = url;
        self.browser_started = true;
    }

    /// Drain URL updates from wry (WebView2 fallback only).
    pub(super) fn poll_browser(&mut self) {
        let events = match &self.browser_nav_rx {
            Some(rx) => {
                let mut events = Vec::new();
                while let Ok(event) = rx.try_recv() {
                    events.push(event);
                }
                events
            }
            None => return,
        };
        for event in events {
            let (BrowserNav::Url(url) | BrowserNav::NewWindow(url)) = event;
            self.browser_url = url;
        }
    }

    /// True when the Browser tab owns the visible right panel and no overlay is
    /// covering it (native windows always paint above egui).
    pub(super) fn browser_should_show(&self) -> bool {
        self.show_extras
            && !self.show_home
            && !self.show_settings
            && !self.show_help
            && !self.show_context
            && !self.show_agent_setup
            && !self.show_icons
            && !self.logs_open
            && !self.show_integrations
            && !self.show_model_manager
            && !self.show_review
            && !self.palette_open
            && !self.rename_open
            && self.pending_close.is_none()
            && self.preview.is_none()
            && self.active_tool_tab() == Some(SidebarTab::Browser)
    }

    /// Hide the native browser windows when the Browser tab is not visible.
    pub(super) fn sync_browser_visibility(&mut self) {
        if !self.browser_should_show() {
            self.hide_browser();
        }
    }

    pub(super) fn hide_browser(&mut self) {
        #[cfg(windows)]
        if let Some(view) = &mut self.brave {
            if view.visible {
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                        windows::Win32::Foundation::HWND(view.hwnd as *mut _),
                        windows::Win32::UI::WindowsAndMessaging::SW_HIDE,
                    );
                }
                view.visible = false;
            }
        }
        #[cfg(windows)]
        if let Some(view) = &mut self.browser {
            if view.visible {
                let _ = view.webview.set_visible(false);
                view.visible = false;
            }
        }
    }

    /// Place/show the Brave (or WebView2 fallback) window over `rect`.
    #[cfg(windows)]
    pub(super) fn attach_browser(&mut self, ctx: &egui::Context, rect: egui::Rect) {
        if rect.width() < 2.0 || rect.height() < 2.0 {
            return;
        }
        let scale = ctx.pixels_per_point();
        // Kick off Brave detection once (background: enumeration can take a
        // moment while the browser starts).
        if self.brave.is_none() && self.browser.is_none() && self.brave_rx.is_none() {
            let url = self.browser_url.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            self.brave_rx = Some(rx);
            std::thread::Builder::new()
                .name("rush-brave-embed".into())
                .spawn(move || {
                    let found = spawn_brave_blocking(&url);
                    let _ = tx.send(found);
                })
                .ok();
            return;
        }
        let mut brave_failed = false;
        if let Some(rx) = self.brave_rx.take() {
            match rx.try_recv() {
                Ok(Some(view)) => self.brave = Some(view),
                Ok(None) => brave_failed = true,
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.brave_rx = Some(rx);
                    return;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => brave_failed = true,
            }
        }
        if let Some(view) = &mut self.brave {
            position_brave(view, self.window_hwnd.unwrap_or(0), rect, scale);
            return;
        }
        if !brave_failed {
            return;
        }
        // Brave is not installed: fall back to the in-process WebView2 page.
        let bounds = wry::Rect {
            position: wry::dpi::Position::Physical(wry::dpi::PhysicalPosition::new(
                (rect.min.x * scale).round() as i32,
                (rect.min.y * scale).round() as i32,
            )),
            size: wry::dpi::Size::Physical(wry::dpi::PhysicalSize::new(
                (rect.width() * scale).round().max(1.0) as u32,
                (rect.height() * scale).round().max(1.0) as u32,
            )),
        };
        if self.browser.is_none() {
            match self.create_webview(bounds) {
                Ok(view) => self.browser = Some(view),
                Err(err) => {
                    self.browser_started = false;
                    self.report_error(format!("browser: {err}"));
                    return;
                }
            }
        }
        if let Some(view) = &mut self.browser {
            let _ = view.webview.set_bounds(bounds);
            if !view.visible {
                let _ = view.webview.set_visible(true);
                view.visible = true;
            }
        }
    }

    #[cfg(not(windows))]
    pub(super) fn attach_browser(&mut self, _ctx: &egui::Context, _rect: egui::Rect) {}

    #[cfg(windows)]
    fn create_webview(&mut self, bounds: wry::Rect) -> Result<BrowserView, String> {
        let hwnd = self
            .window_hwnd
            .ok_or_else(|| "no window handle available".to_string())?;
        let url = self.browser_url.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.browser_nav_rx = Some(rx);
        let nav_tx = tx.clone();
        let webview = wry::WebViewBuilder::new()
            .with_url(url)
            .with_bounds(bounds)
            .with_visible(true)
            .with_focused(false)
            .with_navigation_handler(move |url| {
                let _ = nav_tx.send(BrowserNav::Url(url));
                true
            })
            .with_new_window_req_handler(move |url, _features| {
                let _ = tx.send(BrowserNav::NewWindow(url));
                wry::NewWindowResponse::Deny
            })
            .build_as_child(&ParentWindow(hwnd))
            .map_err(|err| err.to_string())?;
        Ok(BrowserView {
            webview,
            visible: true,
        })
    }
}

#[cfg(windows)]
pub(super) struct BrowserView {
    webview: wry::WebView,
    visible: bool,
}

#[cfg(not(windows))]
pub(super) struct BrowserView;

#[cfg(windows)]
struct ParentWindow(isize);

#[cfg(windows)]
impl raw_window_handle::HasWindowHandle for ParentWindow {
    fn window_handle(
        &self,
    ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        let hwnd = std::num::NonZeroIsize::new(self.0)
            .ok_or(raw_window_handle::HandleError::Unavailable)?;
        let raw = raw_window_handle::RawWindowHandle::Win32(
            raw_window_handle::Win32WindowHandle::new(hwnd),
        );
        // SAFETY: the HWND is the live eframe parent window for this app.
        Ok(unsafe { raw_window_handle::WindowHandle::borrow_raw(raw) })
    }
}

// ---------------------------------------------------------------------------
// Brave embedding (Windows)
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn brave_exe() -> Option<std::path::PathBuf> {
    let mut candidates = vec![
        std::path::PathBuf::from(
            r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe",
        ),
        std::path::PathBuf::from(
            r"C:\Program Files (x86)\BraveSoftware\Brave-Browser\Application\brave.exe",
        ),
    ];
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        candidates.push(
            std::path::Path::new(&local)
                .join("BraveSoftware")
                .join("Brave-Browser")
                .join("Application")
                .join("brave.exe"),
        );
    }
    if let Ok(path) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path) {
            candidates.push(dir.join("brave.exe"));
        }
    }
    candidates.into_iter().find(|path| path.is_file())
}

#[cfg(windows)]
struct EnumState {
    before: Vec<isize>,
    found: Vec<isize>,
}

#[cfg(windows)]
unsafe extern "system" fn enum_brave_window(
    hwnd: windows::Win32::Foundation::HWND,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::BOOL {
    use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, IsWindowVisible};
    let state = &mut *(lparam.0 as *mut EnumState);
    let key = hwnd.0 as isize;
    if IsWindowVisible(hwnd).as_bool() && !state.before.contains(&key) {
        let mut buffer = [0_u16; 256];
        let len = GetClassNameW(hwnd, &mut buffer);
        if len > 0 {
            let class = String::from_utf16_lossy(&buffer[..len as usize]);
            if class == "Chrome_WidgetWin_1" {
                state.found.push(key);
            }
        }
    }
    windows::Win32::Foundation::TRUE
}

#[cfg(windows)]
fn brave_windows() -> Vec<isize> {
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::UI::WindowsAndMessaging::EnumWindows;
    let mut state = EnumState {
        before: Vec::new(),
        found: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_brave_window),
            LPARAM(&mut state as *mut _ as isize),
        );
    }
    state.found
}

#[cfg(windows)]
fn spawn_brave_blocking(url: &str) -> Option<BraveView> {
    use std::os::windows::process::CommandExt;
    let exe = brave_exe()?;
    let before = brave_windows();
    let mut command = std::process::Command::new(exe);
    command
        .arg("--new-window")
        // Brave's default engine is Brave Search; the user asked for Google.
        .arg("--search-engine-provider=google")
        .arg(url)
        .creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    command.spawn().ok()?;
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        let found = brave_windows();
        if let Some(hwnd) = found.into_iter().find(|hwnd| !before.contains(hwnd)) {
            return Some(BraveView {
                hwnd,
                visible: false,
            });
        }
    }
    None
}

#[cfg(windows)]
fn position_brave(view: &mut BraveView, parent: isize, rect: egui::Rect, scale: f32) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetParent, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWL_EXSTYLE,
        GWL_STYLE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW,
        SW_SHOWNOACTIVATE, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_APPWINDOW,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU,
        WS_THICKFRAME, WS_VISIBLE,
    };
    if parent == 0 {
        return;
    }
    let hwnd = HWND(view.hwnd as *mut _);
    let x = (rect.min.x * scale).round() as i32;
    let y = (rect.min.y * scale).round() as i32;
    let w = (rect.width() * scale).round().max(1.0) as i32;
    let h = (rect.height() * scale).round().max(1.0) as i32;
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let drop = (WS_POPUP.0
            | WS_CAPTION.0
            | WS_THICKFRAME.0
            | WS_MINIMIZEBOX.0
            | WS_MAXIMIZEBOX.0
            | WS_SYSMENU.0
            | WS_VISIBLE.0) as isize;
        let add = (WS_CHILD.0 | WS_VISIBLE.0 | WS_CLIPSIBLINGS.0 | WS_CLIPCHILDREN.0) as isize;
        SetWindowLongPtrW(hwnd, GWL_STYLE, (style & !drop) | add);
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let ex_drop = (WS_EX_APPWINDOW.0 | WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0) as isize;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & !ex_drop);
        let _ = SetParent(hwnd, HWND(parent as *mut _));
        let _ = SetWindowPos(
            hwnd,
            HWND::default(),
            x,
            y,
            w,
            h,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
        );
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    view.visible = true;
}
