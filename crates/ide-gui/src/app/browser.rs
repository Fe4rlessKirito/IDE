//! Embedded Browser tab (WebView2 through `wry`).
//!
//! The browser is a native child window of the eframe window, positioned over
//! the right tools panel. It is created lazily on the first navigation, hidden
//! whenever the tab/modal is not visible, and resized every frame to the panel
//! content rect. `wry`/WebView2 is only built on Windows; elsewhere the tab
//! keeps its start page (the URL bar still works with the external opener).

use super::*;

/// Wry hands navigation events back on its own thread.
pub(super) enum BrowserNav {
    Url(String),
    NewWindow(String),
}

/// The page the Browser opens to automatically and returns to on Home.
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

impl RushApp {
    /// Navigate the embedded browser (opening it on the first call).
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
        self.browser_url = url.clone();
        self.browser_started = true;
        self.browser_history.retain(|seen| seen != &url);
        self.browser_history.insert(0, url);
        self.browser_history.truncate(8);
    }

    pub(super) fn browser_back(&mut self) {
        if let Some(view) = &self.browser {
            let _ = view.webview.evaluate_script("history.back()");
        }
    }

    pub(super) fn browser_forward(&mut self) {
        if let Some(view) = &self.browser {
            let _ = view.webview.evaluate_script("history.forward()");
        }
    }

    pub(super) fn browser_reload(&mut self) {
        if let Some(view) = &self.browser {
            let _ = view.webview.reload();
        }
    }

    /// Go back to the browser's home page (the chosen search engine).
    pub(super) fn browser_home(&mut self) {
        self.browser_navigate(BROWSER_HOME);
    }

    pub(super) fn browser_open_external(&mut self) {
        if !self.browser_url.is_empty() {
            open_url(&self.browser_url);
        }
    }

    /// Drain URL updates from wry (link clicks, redirects, new-window requests).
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
            match event {
                BrowserNav::Url(url) => self.browser_url = url,
                BrowserNav::NewWindow(url) => self.browser_navigate(&url),
            }
        }
    }

    /// True when the Browser tab owns the visible right panel and no overlay is
    /// covering it (native webviews always paint above egui).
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

    /// Hide the native view when the Browser tab is not the visible surface.
    pub(super) fn sync_browser_visibility(&mut self) {
        if !self.browser_should_show() {
            self.hide_browser();
        }
    }

    pub(super) fn hide_browser(&mut self) {
        #[cfg(windows)]
        if let Some(view) = &mut self.browser {
            if view.visible {
                let _ = view.webview.set_visible(false);
                view.visible = false;
            }
        }
    }

    /// Place/show the webview over `rect` (egui points).
    #[cfg(windows)]
    pub(super) fn attach_browser(&mut self, ctx: &egui::Context, rect: egui::Rect) {
        if rect.width() < 2.0 || rect.height() < 2.0 {
            return;
        }
        let scale = ctx.pixels_per_point();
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
            match self.create_browser(bounds) {
                Ok(view) => {
                    self.browser = Some(view);
                }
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
    fn create_browser(&mut self, bounds: wry::Rect) -> Result<BrowserView, String> {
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
