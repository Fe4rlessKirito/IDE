//! The always-on-top overlay thread: highlight border, agent cursor + click
//! rings, and the top-of-screen desktop-control pill / global kill-switch.
//!
//! Two color-key layered windows (pure black = transparent):
//! - `RushDesktopOverlay` — full virtual screen, `WS_EX_TRANSPARENT` (clicks pass
//!   through). Draws the target border, the agent cursor, and click rings.
//! - `RushDesktopPill` — top-center, clickable. Shows the hotkey and toggles
//!   desktop mode on click; the global hotkey (`Ctrl+Alt+Shift+D`) also toggles.

use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, Ellipse,
    EndPaint, FillRect, GetStockObject, InvalidateRect, Polygon, Rectangle, RoundRect,
    SelectObject, SetBkMode, SetTextColor, DT_LEFT, DT_SINGLELINE, DT_VCENTER, HBRUSH, HFONT,
    HGDIOBJ, NULL_BRUSH, PAINTSTRUCT, PS_SOLID, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_SHIFT, VK_D,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetSystemMetrics,
    PeekMessageW, RegisterClassExW, SetLayeredWindowAttributes, ShowWindow, TranslateMessage,
    CS_HREDRAW, CS_VREDRAW, HCURSOR, HICON, LWA_COLORKEY, MA_NOACTIVATE, MSG, PM_REMOVE,
    SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SW_HIDE, SW_SHOWNOACTIVATE, WM_ERASEBKGND, WM_HOTKEY, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_PAINT, WNDCLASSEXW, WNDPROC, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::ScreenRect;

pub const OVERLAY_CLASS: &str = "RushDesktopOverlay";
pub const PILL_CLASS: &str = "RushDesktopPill";

const HOTKEY_ID: i32 = 0x5253; // 'RS'
const FLASH_MS: u64 = 650;
const CURSOR_MOVE_MS: u64 = 280;
const HIGHLIGHT_IDLE_MS: u64 = 12_000;
const DISABLED_PILL_SHOW_MS: u64 = 2_500;
// COLORREF is 0x00BBGGRR, so warm amber RGB(240,160,64) is 0x0040A0F0.
const ACCENT: u32 = 0x0040A0F0;
const ACCENT_2: u32 = 0x007AC9FF;

static OVERLAY_HWND: AtomicIsize = AtomicIsize::new(0);
static PILL_HWND: AtomicIsize = AtomicIsize::new(0);

struct Flash {
    x: i32,
    y: i32,
    born: Instant,
}

struct Shared {
    target: Option<ScreenRect>,
    cursor: Option<(i32, i32)>,
    cursor_from: Option<(i32, i32)>,
    cursor_started: Option<Instant>,
    flashes: Vec<Flash>,
    last_touch: Instant,
    disabled_pill_until: Option<Instant>,
    rev: u64,
}

impl Shared {
    fn new() -> Self {
        Self {
            target: None,
            cursor: None,
            cursor_from: None,
            cursor_started: None,
            flashes: Vec::new(),
            last_touch: Instant::now(),
            disabled_pill_until: None,
            rev: 0,
        }
    }

    fn clear_cursor(&mut self) {
        self.cursor = None;
        self.cursor_from = None;
        self.cursor_started = None;
    }
}

static STATE: OnceLock<Mutex<Shared>> = OnceLock::new();

fn state() -> &'static Mutex<Shared> {
    STATE.get_or_init(|| Mutex::new(Shared::new()))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | ((g as u32) << 8) | ((b as u32) << 16))
}

fn scale_factor() -> f32 {
    let dpi = unsafe { GetDpiForSystem() }.max(96) as f32;
    dpi / 96.0
}

pub fn start() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        let spawned = std::thread::Builder::new()
            .name("rush-desktop-overlay".into())
            .spawn(thread_main);
        if let Err(err) = spawned {
            tracing::warn!(error = %err, "failed to start desktop overlay thread");
        }
    });
}

pub fn virtual_screen() -> ScreenRect {
    unsafe {
        let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if w > 0 && h > 0 {
            ScreenRect {
                x: GetSystemMetrics(SM_XVIRTUALSCREEN),
                y: GetSystemMetrics(SM_YVIRTUALSCREEN),
                w,
                h,
            }
        } else {
            ScreenRect {
                x: 0,
                y: 0,
                w: GetSystemMetrics(SM_CXSCREEN).max(1),
                h: GetSystemMetrics(SM_CYSCREEN).max(1),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Public state updates (called from tool threads)
// ---------------------------------------------------------------------------

pub fn show_target(rect: ScreenRect) {
    // Clamp to the virtual screen: a maximized window's rect extends past the
    // screen edges, which would push the border off-screen.
    let v = virtual_screen();
    let left = rect.x.max(v.x);
    let top = rect.y.max(v.y);
    let right = (rect.x + rect.w).min(v.x + v.w);
    let bottom = (rect.y + rect.h).min(v.y + v.h);
    if right <= left || bottom <= top {
        return;
    }
    let clamped = ScreenRect {
        x: left,
        y: top,
        w: right - left,
        h: bottom - top,
    };
    if let Ok(mut shared) = state().lock() {
        shared.target = Some(clamped);
        // Give a first-time observer a visible agent cursor on the target.
        if shared.cursor.is_none() {
            shared.cursor = Some((clamped.x + clamped.w / 2, clamped.y + clamped.h / 2));
        }
        shared.last_touch = Instant::now();
        shared.rev = shared.rev.wrapping_add(1);
    }
}

pub fn flash_cursor(x: i32, y: i32) {
    if let Ok(mut shared) = state().lock() {
        let now = Instant::now();
        let from = shared.cursor.unwrap_or((x + 56, y + 40));
        if from != (x, y) {
            shared.cursor_from = Some(from);
            shared.cursor_started = Some(now);
        } else {
            shared.cursor_from = None;
            shared.cursor_started = None;
        }
        shared.cursor = Some((x, y));
        shared.flashes.push(Flash { x, y, born: now });
        if shared.flashes.len() > 6 {
            shared.flashes.remove(0);
        }
        shared.last_touch = Instant::now();
        shared.rev = shared.rev.wrapping_add(1);
    }
}

pub fn on_armed_changed(armed: bool) {
    if let Ok(mut shared) = state().lock() {
        if !armed {
            shared.target = None;
            shared.clear_cursor();
            shared.flashes.clear();
            shared.disabled_pill_until =
                Some(Instant::now() + Duration::from_millis(DISABLED_PILL_SHOW_MS));
        } else {
            shared.disabled_pill_until = None;
        }
        shared.rev = shared.rev.wrapping_add(1);
    }
}

// ---------------------------------------------------------------------------
// Overlay thread
// ---------------------------------------------------------------------------

unsafe extern "system" fn overlay_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            paint_overlay(hwnd);
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn pill_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            paint_pill(hwnd);
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONUP => {
            crate::toggle_armed();
            LRESULT(0)
        }
        WM_HOTKEY => {
            if wparam.0 as i32 == HOTKEY_ID {
                crate::toggle_armed();
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn register_class(name: &[u16], proc_: WNDPROC, hinst: HINSTANCE) -> u16 {
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: proc_,
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: HICON::default(),
        hCursor: HCURSOR::default(),
        hbrBackground: HBRUSH::default(),
        lpszMenuName: windows::core::PCWSTR::null(),
        lpszClassName: windows::core::PCWSTR(name.as_ptr()),
        hIconSm: HICON::default(),
    };
    unsafe { RegisterClassExW(&wc) }
}

fn thread_main() {
    let overlay_class = wide(OVERLAY_CLASS);
    let pill_class = wide(PILL_CLASS);
    unsafe {
        let hinst = match GetModuleHandleW(None) {
            Ok(module) => HINSTANCE(module.0),
            Err(_) => return,
        };
        register_class(&overlay_class, Some(overlay_wndproc), hinst);
        register_class(&pill_class, Some(pill_wndproc), hinst);

        let v = virtual_screen();
        let overlay = match CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            windows::core::PCWSTR(overlay_class.as_ptr()),
            windows::core::PCWSTR::null(),
            WS_POPUP,
            v.x,
            v.y,
            v.w,
            v.h,
            None,
            None,
            hinst,
            None,
        ) {
            Ok(hwnd) => hwnd,
            Err(err) => {
                tracing::warn!(error = %err, "failed to create desktop overlay window");
                return;
            }
        };
        let _ = SetLayeredWindowAttributes(overlay, COLORREF(0), 255, LWA_COLORKEY);
        let _ = ShowWindow(overlay, SW_HIDE);
        OVERLAY_HWND.store(overlay.0 as isize, Ordering::SeqCst);

        let scale = scale_factor();
        let pill_w = (372.0 * scale) as i32;
        let pill_h = (30.0 * scale) as i32;
        let pill_x = ((GetSystemMetrics(SM_CXSCREEN) - pill_w) / 2).max(0);
        let pill_y = (6.0 * scale) as i32;
        let pill = match CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            windows::core::PCWSTR(pill_class.as_ptr()),
            windows::core::PCWSTR::null(),
            WS_POPUP,
            pill_x,
            pill_y,
            pill_w,
            pill_h,
            None,
            None,
            hinst,
            None,
        ) {
            Ok(hwnd) => hwnd,
            Err(err) => {
                tracing::warn!(error = %err, "failed to create desktop control pill");
                overlay
            }
        };
        let _ = SetLayeredWindowAttributes(pill, COLORREF(0), 255, LWA_COLORKEY);
        PILL_HWND.store(pill.0 as isize, Ordering::SeqCst);
        // Hidden until the agent actually drives the desktop (or briefly when
        // the kill switch is toggled off).
        let _ = ShowWindow(pill, SW_HIDE);

        let modifiers = HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_ALT.0 | MOD_SHIFT.0);
        if let Err(err) = RegisterHotKey(pill, HOTKEY_ID, modifiers, VK_D.0 as u32) {
            tracing::warn!(
                error = %err,
                "failed to register Ctrl+Alt+Shift+D; the pill is still clickable"
            );
        } else {
            tracing::info!("desktop control armed; Ctrl+Alt+Shift+D (or the top pill) disables it");
        }

        // Initial paint.
        invalidate_window(overlay);
        invalidate_window(pill);

        let mut msg = MSG::default();
        let mut last_overlay_rev = u64::MAX;
        let mut last_pill_rev = u64::MAX;
        let mut overlay_visible = true;
        let mut pill_visible = false;
        let mut last_armed = !crate::is_armed();

        loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            let now = Instant::now();
            let (rev, has_content, flash_active, armed, show_pill) = {
                let Ok(mut shared) = state().lock() else {
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                };
                shared
                    .flashes
                    .retain(|f| f.born.elapsed().as_millis() < FLASH_MS as u128);
                let mut touched = false;
                if shared.last_touch.elapsed().as_millis() > HIGHLIGHT_IDLE_MS as u128
                    && (shared.target.is_some()
                        || shared.cursor.is_some()
                        || !shared.flashes.is_empty())
                {
                    shared.target = None;
                    shared.clear_cursor();
                    shared.flashes.clear();
                    touched = true;
                }
                if let Some(until) = shared.disabled_pill_until {
                    if now >= until {
                        shared.disabled_pill_until = None;
                    }
                }
                if touched {
                    shared.rev = shared.rev.wrapping_add(1);
                }
                let armed = crate::is_armed();
                let has_content = shared.target.is_some()
                    || shared.cursor.is_some()
                    || !shared.flashes.is_empty();
                let flash_active = !shared.flashes.is_empty();
                // The pill is a "desktop control in use" indicator; show it only
                // while the overlay has live target/cursor/click feedback, plus
                // briefly after the kill switch turns it off.
                let show_pill = has_content || shared.disabled_pill_until.is_some();
                (shared.rev, has_content, flash_active, armed, show_pill)
            };

            if armed != last_armed {
                last_armed = armed;
                last_pill_rev = u64::MAX;
            }

            // Overlay visibility + repaint.
            if has_content != overlay_visible {
                overlay_visible = has_content;
                let _ = ShowWindow(
                    overlay,
                    if overlay_visible {
                        SW_SHOWNOACTIVATE
                    } else {
                        SW_HIDE
                    },
                );
            }
            if rev != last_overlay_rev || (flash_active && overlay_visible) {
                last_overlay_rev = rev;
                if overlay_visible {
                    invalidate_window(overlay);
                }
            }

            // Pill visibility + repaint.
            if show_pill != pill_visible {
                pill_visible = show_pill;
                let _ = ShowWindow(
                    pill,
                    if pill_visible {
                        SW_SHOWNOACTIVATE
                    } else {
                        SW_HIDE
                    },
                );
            }
            if pill_visible && rev != last_pill_rev {
                last_pill_rev = rev;
                invalidate_window(pill);
            }

            std::thread::sleep(Duration::from_millis(if flash_active { 12 } else { 25 }));
        }
    }
}

/// Invalidate without erasing (keeps the color-key background black).
fn invalidate_window(hwnd: HWND) {
    unsafe {
        let _ = InvalidateRect(hwnd, None, false);
    }
}

unsafe fn paint_overlay(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);

    // Clear to pure black — the color key makes this transparent.
    let black = CreateSolidBrush(COLORREF(0));
    FillRect(hdc, &rc, black);
    let _ = DeleteObject(HGDIOBJ(black.0));

    let (target, cursor, flashes) = {
        let Ok(shared) = state().lock() else {
            let _ = EndPaint(hwnd, &ps);
            return;
        };
        let now = Instant::now();
        let cursor = shared
            .cursor
            .map(|to| match (shared.cursor_from, shared.cursor_started) {
                (Some(from), Some(started)) => {
                    let t = (now.saturating_duration_since(started).as_millis() as f32
                        / CURSOR_MOVE_MS as f32)
                        .clamp(0.0, 1.0);
                    let eased = 1.0 - (1.0 - t).powi(3);
                    (
                        (from.0 as f32 + (to.0 - from.0) as f32 * eased).round() as i32,
                        (from.1 as f32 + (to.1 - from.1) as f32 * eased).round() as i32,
                    )
                }
                _ => to,
            });
        (
            shared.target,
            cursor,
            shared
                .flashes
                .iter()
                .map(|f| (f.x, f.y, f.born))
                .collect::<Vec<_>>(),
        )
    };
    let v = virtual_screen();
    let origin_x = v.x;
    let origin_y = v.y;

    if let Some(rect) = target {
        let left = rect.x - origin_x - 2;
        let top = rect.y - origin_y - 2;
        let right = left + rect.w + 4;
        let bottom = top + rect.h + 4;
        let pen = CreatePen(PS_SOLID, 3, COLORREF(ACCENT));
        let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
        let null_brush = GetStockObject(NULL_BRUSH);
        let old_brush = SelectObject(hdc, null_brush);
        let _ = Rectangle(hdc, left, top, right, bottom);
        SelectObject(hdc, old_brush);
        SelectObject(hdc, old_pen);
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }

    let scale = scale_factor();
    for (fx, fy, born) in flashes {
        let t = born.elapsed().as_secs_f32() / (FLASH_MS as f32 / 1000.0);
        if t >= 1.0 {
            continue;
        }
        let radius = ((6.0 + 26.0 * t) * scale) as i32;
        let cx = fx - origin_x;
        let cy = fy - origin_y;
        let pen = CreatePen(PS_SOLID, (3.0 * scale) as i32, COLORREF(ACCENT_2));
        let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
        let null_brush = GetStockObject(NULL_BRUSH);
        let old_brush = SelectObject(hdc, null_brush);
        let _ = Ellipse(hdc, cx - radius, cy - radius, cx + radius, cy + radius);
        SelectObject(hdc, old_brush);
        SelectObject(hdc, old_pen);
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }

    if let Some((cx, cy)) = cursor {
        let x = cx - origin_x;
        let y = cy - origin_y;
        let s = scale;
        let pts = [
            POINT { x, y },
            POINT {
                x,
                y: y + (19.0 * s) as i32,
            },
            POINT {
                x: x + (5.0 * s) as i32,
                y: y + (14.0 * s) as i32,
            },
            POINT {
                x: x + (9.0 * s) as i32,
                y: y + (22.0 * s) as i32,
            },
            POINT {
                x: x + (13.0 * s) as i32,
                y: y + (20.0 * s) as i32,
            },
            POINT {
                x: x + (9.0 * s) as i32,
                y: y + (12.0 * s) as i32,
            },
            POINT {
                x: x + (16.0 * s) as i32,
                y: y + (12.0 * s) as i32,
            },
        ];
        let brush = CreateSolidBrush(rgb(250, 250, 250));
        let pen = CreatePen(PS_SOLID, 2, rgb(26, 26, 30));
        let old_brush = SelectObject(hdc, HGDIOBJ(brush.0));
        let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
        let _ = Polygon(hdc, &pts);
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
        let _ = DeleteObject(HGDIOBJ(pen.0));
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }

    let _ = EndPaint(hwnd, &ps);
}

unsafe fn paint_pill(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let width = rc.right - rc.left;
    let height = rc.bottom - rc.top;

    let black = CreateSolidBrush(COLORREF(0));
    FillRect(hdc, &rc, black);
    let _ = DeleteObject(HGDIOBJ(black.0));

    let armed = crate::is_armed();
    let s = scale_factor();

    // Pill body.
    let body = CreateSolidBrush(rgb(30, 30, 35));
    let border = CreatePen(PS_SOLID, 1, rgb(72, 72, 82));
    let old_brush = SelectObject(hdc, HGDIOBJ(body.0));
    let old_pen = SelectObject(hdc, HGDIOBJ(border.0));
    let _ = RoundRect(
        hdc,
        1,
        1,
        width - 1,
        height - 1,
        (14.0 * s) as i32,
        (14.0 * s) as i32,
    );
    SelectObject(hdc, old_pen);
    SelectObject(hdc, old_brush);
    let _ = DeleteObject(HGDIOBJ(border.0));
    let _ = DeleteObject(HGDIOBJ(body.0));

    // Status dot.
    let dot_color = if armed {
        rgb(240, 160, 64)
    } else {
        rgb(120, 120, 130)
    };
    let dot = CreateSolidBrush(dot_color);
    let dot_pen = CreatePen(PS_SOLID, 1, dot_color);
    let old_brush = SelectObject(hdc, HGDIOBJ(dot.0));
    let old_pen = SelectObject(hdc, HGDIOBJ(dot_pen.0));
    let dot_size = (8.0 * s) as i32;
    let dot_x = (12.0 * s) as i32;
    let dot_y = (height - dot_size) / 2;
    let _ = Ellipse(hdc, dot_x, dot_y, dot_x + dot_size, dot_y + dot_size);
    SelectObject(hdc, old_pen);
    SelectObject(hdc, old_brush);
    let _ = DeleteObject(HGDIOBJ(dot_pen.0));
    let _ = DeleteObject(HGDIOBJ(dot.0));

    // Label.
    let face = wide("Segoe UI");
    let font: HFONT = CreateFontW(
        -((13.0 * s) as i32),
        0,
        0,
        0,
        500,
        0,
        0,
        0,
        0,
        0,
        0,
        5,
        0,
        windows::core::PCWSTR(face.as_ptr()),
    );
    let old_font = SelectObject(hdc, HGDIOBJ(font.0));
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, rgb(232, 232, 238));
    let label = if armed {
        "Desktop control ON  ·  Ctrl+Alt+Shift+D to disable"
    } else {
        "Desktop control OFF  ·  Ctrl+Alt+Shift+D to enable"
    };
    let mut label_w = wide(label);
    let mut text_rect = RECT {
        left: (28.0 * s) as i32,
        top: 0,
        right: width - (8.0 * s) as i32,
        bottom: height,
    };
    // Drop the trailing NUL so DrawTextW paints only the visible characters.
    if let Some(last) = label_w.last_mut() {
        *last = 0;
    }
    let count = label_w.len().saturating_sub(1);
    DrawTextW(
        hdc,
        &mut label_w[..count],
        &mut text_rect,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER,
    );
    SelectObject(hdc, old_font);
    let _ = DeleteObject(HGDIOBJ(font.0));

    let _ = EndPaint(hwnd, &ps);
}
