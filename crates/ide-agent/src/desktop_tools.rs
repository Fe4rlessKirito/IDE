//! Desktop-control agent tools (`desktop_windows`, `desktop_read`,
//! `desktop_click`). The Windows implementation lives in `ide-desktop`; these
//! are thin schema/argument wrappers.

use async_trait::async_trait;
use ide_desktop::ClickRequest;
use ide_provider::ToolSchema;
use serde_json::{json, Value};

use crate::tools::{Tool, ToolContext, ToolError, ToolOutput};

fn check_armed() -> Result<(), ToolError> {
    if ide_desktop::is_armed() {
        Ok(())
    } else {
        Err(ToolError::Failed(ide_desktop::DISABLED_MSG.into()))
    }
}

fn str_field(input: &Value, key: &str) -> Option<String> {
    input
        .get(key)
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn int_field(input: &Value, key: &str) -> Option<i32> {
    input
        .get(key)
        .and_then(|value| value.as_i64())
        .map(|value| value as i32)
}

/// `desktop_windows` — enumerate visible top-level windows.
pub struct DesktopWindowsTool;

#[async_trait]
impl Tool for DesktopWindowsTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "desktop_windows".into(),
            description: "List visible top-level desktop windows (hwnd, process, title, bounds), \
                top-most first. Use it to find the exact process/title to pass as `program` to \
                desktop_read. Only use desktop tools when the user explicitly asks for desktop \
                control or clearly implies it, and prefer background ways (files, CLI, APIs) \
                first."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        }
    }

    async fn run(&self, _ctx: &ToolContext, _input: Value) -> ToolOutput {
        check_armed()?;
        let windows = ide_desktop::windows().map_err(ToolError::Failed)?;
        if windows.is_empty() {
            return Ok("No visible windows.".into());
        }
        let lines: Vec<String> = windows
            .iter()
            .map(|window| {
                format!(
                    "0x{:08X}  {}  {:?}  @{},{},{}x{}{}",
                    window.hwnd as usize,
                    if window.process.is_empty() {
                        "?"
                    } else {
                        &window.process
                    },
                    window.title,
                    window.rect.x,
                    window.rect.y,
                    window.rect.w,
                    window.rect.h,
                    if window.minimized {
                        "  [minimized]"
                    } else {
                        ""
                    }
                )
            })
            .collect();
        Ok(format!(
            "{} visible window(s), top-most first:\n{}",
            windows.len(),
            lines.join("\n")
        ))
    }
}

/// `desktop_read` — UIA controls + screenshot for a program (or all).
pub struct DesktopReadTool;

#[async_trait]
impl Tool for DesktopReadTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "desktop_read".into(),
            description: "Read a program's controls with Windows UI Automation (buttons, edits, \
                menus: refs, role, name, bounds, available action patterns) and attach a \
                screenshot of its window for vision fallback. `program` is a process name \
                (e.g. \"notepad\"), a window title, or 0x<HWND>; omit it for the whole desktop. \
                Prefer targeting a specific program. Click a returned ref with desktop_click. \
                Only use when the user asks for it or clearly implies it, and prefer background \
                ways of doing the task first."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "program": {
                        "type": "string",
                        "description": "Process name (e.g. notepad), window title, or 0x<HWND>. Omit for the whole desktop (all windows + full screenshot)."
                    },
                    "screenshot": {
                        "type": "boolean",
                        "description": "Capture and attach a screenshot (default true)."
                    }
                },
                "additionalProperties": false
            }),
        }
    }

    async fn run(&self, _ctx: &ToolContext, input: Value) -> ToolOutput {
        check_armed()?;
        let program = str_field(&input, "program");
        let screenshot = input
            .get("screenshot")
            .and_then(|value| value.as_bool())
            .unwrap_or(true);
        let output =
            ide_desktop::read(program.as_deref(), screenshot).map_err(ToolError::Failed)?;
        Ok(output.text)
    }
}

/// `desktop_click` — click a control by ref/name or by screen coordinates.
pub struct DesktopClickTool;

#[async_trait]
impl Tool for DesktopClickTool {
    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "desktop_click".into(),
            description: "Click a control in a program. Provide one target: `ref` (an element \
                ref like \"e3\" from the last desktop_read), `name` (control name; optional \
                `role` filter like \"button\"), or `x`+`y` screen coordinates. Optional \
                `program` selects the window (process name, title, or 0x<HWND>; omitted = whole \
                desktop). Clicks are background by default (UI Automation Invoke/Toggle/Select \
                or a posted window message), so the user's own cursor, focus and keyboard stay \
                free; pass `foreground: true` only if a background click had no effect (it \
                focuses the window and moves the real cursor). Prefer background methods and \
                per-program targeting; only use when the user asks or clearly implies it."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "program": {
                        "type": "string",
                        "description": "Process name, window title, or 0x<HWND> to target. Omit for the whole desktop."
                    },
                    "ref": {
                        "type": "string",
                        "description": "Element ref from the most recent desktop_read (e.g. \"e3\")."
                    },
                    "name": {
                        "type": "string",
                        "description": "Control name (exact or substring) to click without a ref."
                    },
                    "role": {
                        "type": "string",
                        "description": "Optional control role filter with `name` (e.g. button, edit)."
                    },
                    "x": {
                        "type": "integer",
                        "description": "Screen x coordinate for a coordinate click."
                    },
                    "y": {
                        "type": "integer",
                        "description": "Screen y coordinate for a coordinate click."
                    },
                    "foreground": {
                        "type": "boolean",
                        "description": "Use foreground input (focus window + move the real cursor). Default false (background)."
                    }
                },
                "additionalProperties": false
            }),
        }
    }

    async fn run(&self, _ctx: &ToolContext, input: Value) -> ToolOutput {
        check_armed()?;
        let request = ClickRequest {
            program: str_field(&input, "program"),
            reference: str_field(&input, "ref").or_else(|| str_field(&input, "reference")),
            name: str_field(&input, "name"),
            role: str_field(&input, "role"),
            x: int_field(&input, "x"),
            y: int_field(&input, "y"),
            foreground: input
                .get("foreground")
                .and_then(|value| value.as_bool())
                .unwrap_or(false),
        };
        ide_desktop::click(request).map_err(ToolError::Failed)
    }
}

#[cfg(test)]
mod tests {
    use crate::tools::{Permission, ToolRegistry};

    #[test]
    fn desktop_tools_are_registered_and_allowed_while_armed() {
        let registry = ToolRegistry::with_builtins();
        for name in ["desktop_windows", "desktop_read", "desktop_click"] {
            assert!(registry.get(name).is_some(), "{name} registered");
            assert_eq!(
                registry.permission(name),
                Permission::Allow,
                "{name} policy"
            );
        }
        let schemas = registry.schemas();
        let click = schemas
            .iter()
            .find(|schema| schema.name == "desktop_click")
            .expect("desktop_click schema");
        let properties = click.input_schema["properties"]
            .as_object()
            .expect("click properties");
        for field in ["program", "ref", "name", "role", "x", "y", "foreground"] {
            assert!(properties.contains_key(field), "missing {field}");
        }
        let read = schemas
            .iter()
            .find(|schema| schema.name == "desktop_read")
            .expect("desktop_read schema");
        assert!(read.description.contains("program"));
        assert!(read.description.contains("screenshot"));
    }
}
