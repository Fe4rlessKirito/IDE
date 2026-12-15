//! Windows implementation of desktop control.

use std::sync::{Mutex, Once};
use std::time::Duration;

use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEINPUT,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::{ClickRequest, PendingImage, ReadOutput, ScreenRect, WindowInfo};

pub mod capture;
pub mod overlay;
mod uia;

/// A captured control, kept in the last-read snapshot so `desktop_click` can
/// resolve a short ref (`e1`, `e2`, ...) to a UIA element.
#[derive(Debug, Clone)]
pub struct ElementRecord {
    pub reference: String,
    pub window_hwnd: isize,
    pub role_id: i32,
    pub role: String,
    pub name: String,
    pub automation_id: String,
    pub value: Option<String>,
    pub rect: ScreenRect,
    pub enabled: bool,
    pub offscreen: bool,
    pub patterns: Vec<String>,
}

/// The latest `desktop_read` snapshot (refs are valid until the next read).
static SNAPSHOT: Mutex<Vec<ElementRecord>> = Mutex::new(Vec::new());

const MAX_READ_WINDOWS: usize = 12;
const MAX_ELEMENTS_PER_WINDOW: usize = 160;
const MAX_TOTAL_ELEMENTS: usize = 400;

pub fn init() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        overlay::start();
    });
}

pub fn on_armed_changed(armed: bool) {
    overlay::on_armed_changed(armed);
}

fn hwnd_of(value: isize) -> HWND {
    HWND(value as *mut core::ffi::c_void)
}

fn window_text(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if n <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    if n <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

fn process_name(pid: u32) -> String {
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let full = if QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok()
        {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        };
        let _ = CloseHandle(handle);
        full.rsplit(['\\', '/']).next().unwrap_or(&full).to_string()
    }
}

fn window_info(hwnd: HWND) -> Option<WindowInfo> {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return None;
        }
        let class = class_name(hwnd);
        if class == overlay::OVERLAY_CLASS || class == overlay::PILL_CLASS {
            return None;
        }
        let title = window_text(hwnd);
        if title.trim().is_empty() {
            return None;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOOLWINDOW.0 != 0 {
            return None;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return None;
        }
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        if w <= 0 || h <= 0 {
            return None;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        Some(WindowInfo {
            hwnd: hwnd.0 as isize,
            pid,
            process: process_name(pid),
            title,
            class,
            rect: ScreenRect {
                x: rect.left,
                y: rect.top,
                w,
                h,
            },
            minimized: IsIconic(hwnd).as_bool(),
        })
    }
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let out = &mut *(lparam.0 as *mut Vec<WindowInfo>);
    if let Some(info) = window_info(hwnd) {
        out.push(info);
    }
    BOOL(1)
}

pub fn windows() -> Result<Vec<WindowInfo>, String> {
    let mut out: Vec<WindowInfo> = Vec::new();
    unsafe {
        let _ = EnumWindows(
            Some(enum_windows_proc),
            LPARAM(&mut out as *mut Vec<WindowInfo> as isize),
        );
    }
    Ok(out)
}

fn window_rect(hwnd: isize) -> Option<ScreenRect> {
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(hwnd_of(hwnd), &mut rect) }.is_err() {
        return None;
    }
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w <= 0 || h <= 0 {
        return None;
    }
    Some(ScreenRect {
        x: rect.left,
        y: rect.top,
        w,
        h,
    })
}

fn truncate(text: &str, max: usize) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if cleaned.chars().count() <= max {
        cleaned
    } else {
        let mut out: String = cleaned.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn format_element(rec: &ElementRecord) -> Option<String> {
    let interactive = matches!(
        rec.role.as_str(),
        "button"
            | "checkbox"
            | "radiobutton"
            | "combobox"
            | "edit"
            | "hyperlink"
            | "listitem"
            | "menuitem"
            | "tabitem"
            | "treeitem"
            | "slider"
            | "spinner"
            | "splitbutton"
            | "dataitem"
    );
    let container = matches!(
        rec.role.as_str(),
        "window"
            | "pane"
            | "group"
            | "titlebar"
            | "header"
            | "separator"
            | "scrollbar"
            | "image"
            | "thumb"
            | "toolbar"
            | "menubar"
            | "statusbar"
            | "table"
            | "datagrid"
            | "tree"
            | "list"
            | "tab"
            | "menu"
    );
    let name = rec.name.trim();
    if container && name.is_empty() && rec.patterns.is_empty() {
        return None;
    }
    if container && name.is_empty() {
        return None;
    }
    if !interactive && name.is_empty() {
        return None;
    }
    if rec.rect.w <= 0 || rec.rect.h <= 0 {
        return None;
    }
    let mut line = format!(
        "{} {} {:?} @{},{},{}x{}",
        rec.reference,
        rec.role,
        truncate(name, 80),
        rec.rect.x,
        rec.rect.y,
        rec.rect.w,
        rec.rect.h
    );
    if !rec.enabled {
        line.push_str(" disabled");
    }
    if rec.offscreen {
        line.push_str(" offscreen");
    }
    if !rec.patterns.is_empty() {
        line.push_str(" [");
        line.push_str(&rec.patterns.join(","));
        line.push(']');
    }
    if !rec.automation_id.is_empty() {
        line.push_str(&format!(" id={}", truncate(&rec.automation_id, 40)));
    }
    if let Some(value) = &rec.value {
        if !value.is_empty() {
            line.push_str(&format!(" value={:?}", truncate(value, 60)));
        }
    }
    Some(line)
}

pub fn read(program: Option<&str>, want_screenshot: bool) -> Result<ReadOutput, String> {
    let all = windows()?;
    let everything = program.map(crate::is_all_programs).unwrap_or(true);
    let targets = crate::select_targets(&all, program);
    if targets.is_empty() {
        return Err(match program {
            Some(p) if !everything => format!("no visible window matches program {p:?}"),
            _ => "no visible windows found".to_string(),
        });
    }
    let scan_targets: &[WindowInfo] = if everything {
        &targets[..targets.len().min(MAX_READ_WINDOWS)]
    } else {
        &targets
    };

    let mut text = String::new();
    if everything {
        let v = overlay::virtual_screen();
        text.push_str(&format!(
            "Scope: entire desktop (virtual screen {}x{} at {},{}). Prefer targeting one program with `program` when possible; the screenshot shows the whole desktop.\n\n",
            v.w, v.h, v.x, v.y
        ));
    } else {
        text.push_str(
            "Use the element refs (e1, e2, ...) from THIS output with desktop_click. Clicks prefer background UI Automation so the user's cursor stays free; pass foreground=true only if a click has no effect.\n\n",
        );
    }

    let mut records: Vec<ElementRecord> = Vec::new();
    let mut total = 0usize;
    for win in scan_targets {
        text.push_str(&format!(
            "window 0x{:08X} {:?} ({}) class={} rect=({},{} {}x{}){}\n",
            win.hwnd as usize,
            win.title,
            if win.process.is_empty() {
                "?"
            } else {
                &win.process
            },
            win.class,
            win.rect.x,
            win.rect.y,
            win.rect.w,
            win.rect.h,
            if win.minimized { " [minimized]" } else { "" }
        ));
        if win.minimized {
            continue;
        }
        let limit = MAX_ELEMENTS_PER_WINDOW.min(MAX_TOTAL_ELEMENTS.saturating_sub(total));
        let raw = uia::scan_window(win.hwnd, limit);
        let mut shown = 0usize;
        for raw in raw {
            if total >= MAX_TOTAL_ELEMENTS {
                break;
            }
            let record = ElementRecord {
                reference: format!("e{}", records.len() + 1),
                window_hwnd: win.hwnd,
                role_id: raw.role_id,
                role: raw.role,
                name: raw.name,
                automation_id: raw.automation_id,
                value: raw.value,
                rect: raw.rect,
                enabled: raw.enabled,
                offscreen: raw.offscreen,
                patterns: raw.patterns,
            };
            if let Some(line) = format_element(&record) {
                text.push_str("  ");
                text.push_str(&line);
                text.push('\n');
                records.push(record);
                total += 1;
                shown += 1;
            }
        }
        if shown == 0 {
            text.push_str(
                "  (no exposed UI Automation controls; rely on the screenshot and x/y clicks)\n",
            );
        }
        text.push('\n');
    }
    if everything && targets.len() > scan_targets.len() {
        text.push_str(&format!(
            "({} more windows not scanned; pass `program` to target one)\n",
            targets.len() - scan_targets.len()
        ));
    }
    if total >= MAX_TOTAL_ELEMENTS {
        text.push_str(&format!(
            "(element list truncated at {MAX_TOTAL_ELEMENTS}; pass `program` to narrow)\n"
        ));
    }

    if let Ok(mut snapshot) = SNAPSHOT.lock() {
        *snapshot = records;
    }

    // Highlight the target: the window, or the whole desktop for "everything".
    let highlight = if everything {
        overlay::virtual_screen()
    } else {
        targets[0].rect
    };
    overlay::show_target(highlight);

    let mut screenshot = None;
    if want_screenshot {
        let target_hwnd = if everything {
            None
        } else {
            Some(targets[0].hwnd)
        };
        match capture::capture(target_hwnd) {
            Ok(captured) => {
                let caption = if target_hwnd.is_some() {
                    format!(
                        "window {:?} ({}), {}x{}",
                        targets[0].title,
                        if targets[0].process.is_empty() {
                            "?"
                        } else {
                            &targets[0].process
                        },
                        captured.width,
                        captured.height
                    )
                } else {
                    format!("entire desktop {}x{}", captured.width, captured.height)
                };
                let image = PendingImage {
                    media_type: "image/jpeg".into(),
                    data: captured.base64,
                    caption: caption.clone(),
                };
                crate::set_pending_image(image.clone());
                text.push_str(&format!(
                    "Screenshot ({caption}) is attached to your next request as an image.\n"
                ));
                screenshot = Some(image);
            }
            Err(err) => {
                text.push_str(&format!("Screenshot unavailable: {err}\n"));
            }
        }
    }

    Ok(ReadOutput {
        text,
        windows: targets,
        screenshot,
    })
}

pub fn click(request: ClickRequest) -> Result<String, String> {
    if let Some(reference) = request
        .reference
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let record = SNAPSHOT
            .lock()
            .ok()
            .and_then(|snapshot| {
                snapshot
                    .iter()
                    .find(|e| e.reference.eq_ignore_ascii_case(reference))
                    .cloned()
            })
            .ok_or_else(|| {
                format!("unknown element ref `{reference}`; call desktop_read first (refs expire on the next read)")
            })?;
        return click_element(&record, request.foreground);
    }
    if let Some(name) = request
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let record = find_by_name(request.program.as_deref(), name, request.role.as_deref())?;
        return click_element(&record, request.foreground);
    }
    if let (Some(x), Some(y)) = (request.x, request.y) {
        return click_point(request.program.as_deref(), x, y, request.foreground);
    }
    Err("desktop_click needs one of: `ref` (from desktop_read), `name`, or `x`+`y`".into())
}

fn find_by_name(
    program: Option<&str>,
    name: &str,
    role: Option<&str>,
) -> Result<ElementRecord, String> {
    let all = windows()?;
    let targets = crate::select_targets(&all, program);
    if targets.is_empty() {
        return Err("no visible window matches the requested program".into());
    }
    let want = name.to_ascii_lowercase();
    let want_role = role.map(|r| r.trim().to_ascii_lowercase());
    let mut best: Option<(u8, ElementRecord)> = None;
    'outer: for win in targets.iter().take(MAX_READ_WINDOWS) {
        if win.minimized {
            continue;
        }
        for raw in uia::scan_window(win.hwnd, 300) {
            if let Some(role) = &want_role {
                if !raw.role.to_ascii_lowercase().contains(role.as_str()) {
                    continue;
                }
            }
            let candidate = raw.name.trim().to_ascii_lowercase();
            if candidate.is_empty() {
                continue;
            }
            let score = if candidate == want {
                0
            } else if candidate.contains(&want) {
                1
            } else {
                continue;
            };
            if best.as_ref().map(|(s, _)| score < *s).unwrap_or(true) {
                let record = ElementRecord {
                    reference: String::new(),
                    window_hwnd: win.hwnd,
                    role_id: raw.role_id,
                    role: raw.role,
                    name: raw.name,
                    automation_id: raw.automation_id,
                    value: raw.value,
                    rect: raw.rect,
                    enabled: raw.enabled,
                    offscreen: raw.offscreen,
                    patterns: raw.patterns,
                };
                best = Some((score, record));
                if score == 0 {
                    // Exact-name matches win; stop scanning further windows.
                    if want_role.is_none() {
                        break 'outer;
                    }
                }
            }
        }
    }
    best.map(|(_, record)| record).ok_or_else(|| {
        format!(
            "no control named {name:?}{} found; call desktop_read to list controls",
            role.map(|r| format!(" with role {r:?}"))
                .unwrap_or_default()
        )
    })
}

fn click_element(record: &ElementRecord, foreground: bool) -> Result<String, String> {
    let (cx, cy) = record.rect.center();
    let highlight = window_rect(record.window_hwnd).unwrap_or(record.rect);
    overlay::show_target(highlight);
    overlay::flash_cursor(cx, cy);
    if foreground {
        foreground_click(record.window_hwnd, cx, cy)?;
        return Ok(format!(
            "clicked {} {:?} at ({cx},{cy}) using foreground input (real cursor moved, window focused)",
            record.role,
            truncate(record.name.trim(), 60)
        ));
    }
    // 1. UI Automation action pattern (works in the background).
    if !record.patterns.is_empty() {
        if let Ok(method) = uia::act_on_element(record) {
            return Ok(format!(
                "clicked {} {:?} at ({cx},{cy}) via UIA {method} in the background (no cursor moved)",
                record.role,
                truncate(record.name.trim(), 60)
            ));
        }
    }
    // 2. Posted window message to the highest child window at the point.
    let target = child_hwnd_at(record.window_hwnd, cx, cy);
    post_click(target, cx, cy)
        .map_err(|err| format!("background click failed ({err}); retry with foreground=true"))?;
    Ok(format!(
        "clicked {} {:?} at ({cx},{cy}) via background window message to hwnd 0x{:X} (no cursor moved)",
        record.role,
        truncate(record.name.trim(), 60),
        target as usize
    ))
}

fn click_point(program: Option<&str>, x: i32, y: i32, foreground: bool) -> Result<String, String> {
    let all = windows()?;
    let everything = program.map(crate::is_all_programs).unwrap_or(true);
    let target_win: Option<WindowInfo> = if everything {
        all.iter().find(|w| w.rect.contains(x, y)).cloned()
    } else {
        crate::select_targets(&all, program).into_iter().next()
    };
    let Some(win) = target_win else {
        return Err(match program {
            Some(p) if !everything => format!("no visible window matches program {p:?}"),
            _ => format!("no visible window at screen point ({x},{y})"),
        });
    };
    overlay::show_target(win.rect);
    overlay::flash_cursor(x, y);
    if foreground {
        foreground_click(win.hwnd, x, y)?;
        return Ok(format!(
            "clicked at ({x},{y}) in window {:?} using foreground input (real cursor moved, window focused)",
            truncate(&win.title, 60)
        ));
    }
    // For the whole desktop, the top-most element at the point can often be
    // invoked through UIA with no cursor movement.
    if everything {
        if let Some(method) = uia::act_at_point(x, y) {
            return Ok(format!(
                "clicked at ({x},{y}) via UIA {method} in the background (no cursor moved)"
            ));
        }
    }
    let target = child_hwnd_at(win.hwnd, x, y);
    post_click(target, x, y)
        .map_err(|err| format!("background click failed ({err}); retry with foreground=true"))?;
    Ok(format!(
        "clicked at ({x},{y}) in window {:?} via background window message to hwnd 0x{:X} (no cursor moved)",
        truncate(&win.title, 60),
        target as usize
    ))
}

/// Walk down the child-window tree to the deepest visible, enabled child at the
/// screen point `(sx, sy)` owned by `top`. The point is mapped into each child's
/// client coordinates.
fn child_hwnd_at(top: isize, sx: i32, sy: i32) -> isize {
    unsafe {
        let mut current = hwnd_of(top);
        for _ in 0..8 {
            let mut local = POINT { x: sx, y: sy };
            let _ = ScreenToClient(current, &mut local);
            let child = ChildWindowFromPointEx(
                current,
                local,
                CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT,
            );
            if child.0.is_null() || child == current {
                break;
            }
            current = child;
        }
        current.0 as isize
    }
}

fn lparam_for(sx: i32, sy: i32, hwnd: isize) -> LPARAM {
    unsafe {
        let mut pt = POINT { x: sx, y: sy };
        let _ = ScreenToClient(hwnd_of(hwnd), &mut pt);
        let packed = ((pt.y as isize & 0xffff) << 16) | (pt.x as isize & 0xffff);
        LPARAM(packed)
    }
}

fn post_click(hwnd: isize, sx: i32, sy: i32) -> Result<(), String> {
    let target = hwnd_of(hwnd);
    let lparam = lparam_for(sx, sy, hwnd);
    unsafe {
        let _ = PostMessageW(target, WM_MOUSEMOVE, WPARAM(0), lparam);
        PostMessageW(target, WM_LBUTTONDOWN, WPARAM(1), lparam)
            .map_err(|err| err.message().to_string())?;
        PostMessageW(target, WM_LBUTTONUP, WPARAM(0), lparam)
            .map_err(|err| err.message().to_string())?;
    }
    Ok(())
}

fn mouse_input(flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS(flags),
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn foreground_click(hwnd: isize, sx: i32, sy: i32) -> Result<(), String> {
    unsafe {
        let _ = SetForegroundWindow(hwnd_of(hwnd));
        let _ = windows::Win32::UI::WindowsAndMessaging::SetCursorPos(sx, sy);
        std::thread::sleep(Duration::from_millis(25));
        let inputs = [
            mouse_input(MOUSEEVENTF_LEFTDOWN.0),
            mouse_input(MOUSEEVENTF_LEFTUP.0),
        ];
        let sent = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        if sent == 0 {
            return Err("SendInput failed".into());
        }
    }
    Ok(())
}
