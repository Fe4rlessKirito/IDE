//! UI Automation reader + background action patterns.

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::*;

use super::hwnd_of;
use crate::ScreenRect;

/// Raw data read from one UI Automation element.
#[derive(Debug, Clone)]
pub struct RawElement {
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

const MAX_NAME_CHARS: usize = 200;

fn ensure_com() {
    // CoInitializeEx returns an error when COM is already initialized on this
    // thread, which is harmless. MTA lets automation calls run anywhere.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

fn automation() -> Option<IUIAutomation> {
    ensure_com();
    unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok() }
}

fn control_type_role(id: i32) -> &'static str {
    // Constants from `windows::Win32::UI::Accessibility`.
    let pairs: &[(UIA_CONTROLTYPE_ID, &str)] = &[
        (UIA_ButtonControlTypeId, "button"),
        (UIA_CalendarControlTypeId, "calendar"),
        (UIA_CheckBoxControlTypeId, "checkbox"),
        (UIA_ComboBoxControlTypeId, "combobox"),
        (UIA_EditControlTypeId, "edit"),
        (UIA_HyperlinkControlTypeId, "hyperlink"),
        (UIA_ImageControlTypeId, "image"),
        (UIA_ListItemControlTypeId, "listitem"),
        (UIA_ListControlTypeId, "list"),
        (UIA_MenuControlTypeId, "menu"),
        (UIA_MenuBarControlTypeId, "menubar"),
        (UIA_MenuItemControlTypeId, "menuitem"),
        (UIA_ProgressBarControlTypeId, "progressbar"),
        (UIA_RadioButtonControlTypeId, "radiobutton"),
        (UIA_ScrollBarControlTypeId, "scrollbar"),
        (UIA_SliderControlTypeId, "slider"),
        (UIA_SpinnerControlTypeId, "spinner"),
        (UIA_StatusBarControlTypeId, "statusbar"),
        (UIA_TabControlTypeId, "tab"),
        (UIA_TabItemControlTypeId, "tabitem"),
        (UIA_TextControlTypeId, "text"),
        (UIA_ToolBarControlTypeId, "toolbar"),
        (UIA_ToolTipControlTypeId, "tooltip"),
        (UIA_TreeControlTypeId, "tree"),
        (UIA_TreeItemControlTypeId, "treeitem"),
        (UIA_CustomControlTypeId, "custom"),
        (UIA_GroupControlTypeId, "group"),
        (UIA_ThumbControlTypeId, "thumb"),
        (UIA_DataGridControlTypeId, "datagrid"),
        (UIA_DataItemControlTypeId, "dataitem"),
        (UIA_DocumentControlTypeId, "document"),
        (UIA_SplitButtonControlTypeId, "splitbutton"),
        (UIA_WindowControlTypeId, "window"),
        (UIA_PaneControlTypeId, "pane"),
        (UIA_HeaderControlTypeId, "header"),
        (UIA_HeaderItemControlTypeId, "headeritem"),
        (UIA_TableControlTypeId, "table"),
        (UIA_TitleBarControlTypeId, "titlebar"),
        (UIA_SeparatorControlTypeId, "separator"),
    ];
    pairs
        .iter()
        .find(|(kind, _)| kind.0 == id)
        .map(|(_, name)| *name)
        .unwrap_or("unknown")
}

fn read_element(element: &IUIAutomationElement) -> Option<RawElement> {
    unsafe {
        let role_id = element.CurrentControlType().map(|v| v.0).unwrap_or(0);
        let role = control_type_role(role_id).to_string();
        let name = element
            .CurrentName()
            .map(|b| b.to_string())
            .unwrap_or_default();
        let name: String = name.chars().take(MAX_NAME_CHARS).collect();
        let automation_id = element
            .CurrentAutomationId()
            .map(|b| b.to_string())
            .unwrap_or_default();
        let enabled = element
            .CurrentIsEnabled()
            .map(|b| b.as_bool())
            .unwrap_or(true);
        let offscreen = element
            .CurrentIsOffscreen()
            .map(|b| b.as_bool())
            .unwrap_or(false);
        let rect = element
            .CurrentBoundingRectangle()
            .map(|r: RECT| ScreenRect {
                x: r.left,
                y: r.top,
                w: r.right - r.left,
                h: r.bottom - r.top,
            })
            .unwrap_or(ScreenRect {
                x: 0,
                y: 0,
                w: 0,
                h: 0,
            });
        // Query the common action patterns so the model knows what can be
        // clicked in the background. `GetCurrentPattern` errors when unsupported;
        // skip the probe for pure containers/text to keep large trees fast.
        let mut patterns = Vec::new();
        let probe = !matches!(
            role.as_str(),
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
                | "text"
                | "document"
        );
        if probe {
            for (pattern_id, label) in [
                (UIA_InvokePatternId, "invoke"),
                (UIA_TogglePatternId, "toggle"),
                (UIA_SelectionItemPatternId, "select"),
                (UIA_ExpandCollapsePatternId, "expand"),
            ] {
                if element.GetCurrentPattern(pattern_id).is_ok() {
                    patterns.push(label.to_string());
                }
            }
        }
        let value = if role == "edit" || role == "document" {
            element
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .ok()
                .and_then(|pattern| pattern.CurrentValue().ok())
                .map(|b| b.to_string())
                .filter(|v| !v.is_empty())
        } else {
            None
        };
        Some(RawElement {
            role_id,
            role,
            name,
            automation_id,
            value,
            rect,
            enabled,
            offscreen,
            patterns,
        })
    }
}

/// Scan all descendants of a window and return their raw elements. `limit`
/// bounds the count so a huge tree cannot stall the turn.
pub fn scan_window(hwnd: isize, limit: usize) -> Vec<RawElement> {
    let Some(auto) = automation() else {
        return Vec::new();
    };
    unsafe {
        let Ok(root) = auto.ElementFromHandle(hwnd_of(hwnd)) else {
            return Vec::new();
        };
        let Ok(condition) = auto.CreateTrueCondition() else {
            return Vec::new();
        };
        let Ok(found) = root.FindAll(TreeScope_Descendants, &condition) else {
            return Vec::new();
        };
        let length = found.Length().unwrap_or(0).max(0) as usize;
        let mut out = Vec::with_capacity(length.min(limit.max(1)));
        for index in 0..length.min(limit.max(1)) {
            let Ok(element) = found.GetElement(index as i32) else {
                continue;
            };
            if let Some(raw) = read_element(&element) {
                // Skip nameless container noise; named elements are kept.
                out.push(raw);
            }
        }
        out
    }
}

/// Perform a UIA action on the freshly-scanned element matching `record`.
/// Returns the pattern name used. Re-scans the window so refs stay valid even
/// if the app repainted since the read.
pub fn act_on_element(record: &super::ElementRecord) -> Result<&'static str, String> {
    let Some(auto) = automation() else {
        return Err("UI Automation unavailable".into());
    };
    unsafe {
        let root = auto
            .ElementFromHandle(hwnd_of(record.window_hwnd))
            .map_err(|err| err.message().to_string())?;
        let condition = auto
            .CreateTrueCondition()
            .map_err(|err| err.message().to_string())?;
        let found = root
            .FindAll(TreeScope_Descendants, &condition)
            .map_err(|err| err.message().to_string())?;
        let length = found.Length().unwrap_or(0).max(0);
        let mut best: Option<(u8, IUIAutomationElement)> = None;
        for index in 0..length {
            let Ok(element) = found.GetElement(index) else {
                continue;
            };
            let role_id = element.CurrentControlType().map(|v| v.0).unwrap_or(0);
            if role_id != record.role_id {
                continue;
            }
            let name = element
                .CurrentName()
                .map(|b| b.to_string())
                .unwrap_or_default();
            let automation_id = element
                .CurrentAutomationId()
                .map(|b| b.to_string())
                .unwrap_or_default();
            let score = if name == record.name {
                0u8
            } else if !record.automation_id.is_empty() && automation_id == record.automation_id {
                1
            } else if name.trim() == record.name.trim() {
                2
            } else {
                continue;
            };
            if best.as_ref().map(|(s, _)| score < *s).unwrap_or(true) {
                best = Some((score, element));
            }
            if score == 0 {
                break;
            }
        }
        let (_, element) = best.ok_or_else(|| "element no longer present".to_string())?;
        try_patterns(&element).ok_or_else(|| "no supported action pattern".to_string())
    }
}

unsafe fn try_patterns(element: &IUIAutomationElement) -> Option<&'static str> {
    // Order by preference: a real invoke is the most faithful click.
    if let Ok(pattern) =
        element.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
    {
        if pattern.Invoke().is_ok() {
            return Some("Invoke");
        }
    }
    if let Ok(pattern) =
        element.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
    {
        if pattern.Toggle().is_ok() {
            return Some("Toggle");
        }
    }
    if let Ok(pattern) =
        element.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
    {
        if pattern.Select().is_ok() {
            return Some("Select");
        }
    }
    if let Ok(pattern) = element
        .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
    {
        // Toggle expansion is what clicking a collapsed menu/tree node does.
        if pattern.Expand().is_ok() {
            return Some("Expand");
        }
    }
    if let Ok(pattern) = element.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
        UIA_LegacyIAccessiblePatternId,
    ) {
        if pattern.DoDefaultAction().is_ok() {
            return Some("LegacyIAccessible.DoDefaultAction");
        }
    }
    None
}

/// Desktop-wide UIA click at a screen point: `ElementFromPoint` then the same
/// action patterns. Returns the method if it worked.
pub fn act_at_point(x: i32, y: i32) -> Option<&'static str> {
    let auto = automation()?;
    unsafe {
        let element = auto.ElementFromPoint(POINT { x, y }).ok()?;
        try_patterns(&element)
    }
}
