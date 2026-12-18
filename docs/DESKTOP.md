# Desktop control (Windows)

Rush's agent can inspect and drive **other programs** through three tools.
It is a **background-first** system with its own cursor, so the user can keep
using the mouse and keyboard while the agent works in the target app.

## Tools

| Tool | What it does |
|---|---|
| `desktop_windows` | Lists visible top-level windows (hwnd, process, title, rect), top-most first. Use it to find the exact `program` name. |
| `desktop_read` | Reads a program's controls with **UI Automation** (refs like `e1`, role, name, bounds, available action patterns, edit values) and attaches a **screenshot** of its window (or the whole desktop). `program` is a process name (`notepad`), window title, or `0x<HWND>`; omit it for everything. |
| `desktop_click` | Clicks a control or point. Target with `ref` (from the last `desktop_read`), `name` (+ optional `role`), or `x`+`y`. Optional `program` scopes the click; `foreground: true` opts into real-cursor input when a background click has no effect. |

### Targeting

- `program` accepts a **process name** (`notepad`, `notepad.exe`), a **window
  title** substring, a **window class**, `0x<HWND>`, or a numeric PID.
- Omit `program` (or pass `all`) to scope to the whole desktop: all windows for
  reads, a full-screen highlight and screenshot.
- The prompt tells the agent to **prefer a specific program** over the whole
  desktop.

### Background-first clicking

1. **UI Automation patterns** — `Invoke`, `Toggle`, `Selection` (`Select`),
   `Expand`, then `LegacyIAccessible.DoDefaultAction`. These work without moving
   the real cursor or focusing the target window.
2. **Posted window messages** — `WM_MOUSEMOVE` / `WM_LBUTTONDOWN` /
   `WM_LBUTTONUP` sent to the deepest child window at the control's centre
   (`ChildWindowFromPointEx`), mapped to its client coordinates. Also does not
   move the real cursor.
3. **Foreground fallback (opt-in)** — `foreground: true` focuses the window and
   sends `SendInput` clicks with the real cursor. Needed only for apps that
   ignore background input (some custom-drawn/Electron UIs, games).

Element refs are caches of the most recent `desktop_read`; `desktop_click`
re-scans the window and matches the element by role + name/automation id before
acting, so a ref survives minor repaints but expires on the next read.

### Screenshots and vision

`desktop_read` captures the window with `PrintWindow(PW_RENDERFULLCONTENT)`
(falling back to a screen `BitBlt` of its rect), downscales to ≤1600 px wide and
encodes JPEG (~80 quality). The base64 image is queued in `ide-desktop` and the
agent loop appends it as a **transient user message** after the tool result on
the next request — it is never saved in the session history. UIA text always
comes with it, so the model can use either or both.

## Overlay & kill switch

- **Highlight border** — warm amber, around the target program's window, or
  around the whole (virtual) screen when the scope is everything. Clamped to the
  screen for maximized windows.
- **Agent cursor** — a drawn arrow at the click point plus an expanding ring
  (650 ms); it is the agent's own cursor, so the user's real cursor stays free.
- **No button boxes** — the agent already knows what to click from UIA refs;
  the border + cursor are just for the user to see what is happening.
- **Top-of-screen pill** — top-center, "Desktop control ON · Ctrl+Alt+Shift+D to
  disable". It is **hidden until the agent is actively driving the desktop**
  (a live target highlight, agent cursor, or click ring) and hides again when
  the overlay goes idle; clicking it or pressing the global hotkey disarms, and
  it briefly shows "OFF" before hiding. Press the hotkey again to re-arm.
- **Kill switch is the gate** — desktop control starts **armed** on launch. All
  three tools are `Allow` while armed (no per-call prompts), and every desktop
  call refuses with a "desktop control is disabled" error while disarmed.
  `Config::tool_permissions` can still override any of the tools to Ask/Deny.

The overlay/hotkey lives in the process that runs turns: `rushd` in daemon
mode, or the GUI when the daemon is disabled. The demo/screenshot harness skips
initializing it. Quitting that process removes the overlay (the daemon is a
shared service and stays armed until killed or disarmed).

## Prompt rules

`agent_system_prompt` includes a `Desktop control (Windows)` section:
- **Prefer background ways** (files, CLI/shell, APIs, config) to get the task
  done; the desktop tools are a last resort.
- **Only use them when the user explicitly asks or clearly implies it.**
- When used, **prefer a specific program** via `program` over the whole desktop.
- Stop if the tools report desktop control disabled; never try to re-enable it.

## Platform notes

- Windows-only implementation (`crates/ide-desktop/src/imp`), using the
  `windows` 0.58 crate (no extra runtime deps). Non-Windows builds get stubs
  that return "desktop control is only available on Windows".
- The process calls `SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)` so
  UIA's physical-pixel bounds and the overlay's Win32 coordinates line up.
- `PrintWindow` is declared as a raw `user32` extern so the `windows` crate does
  not need the Xps feature.
- UIA scans are capped (160 controls/window, 400 total, 12 windows for an
  "everything" read) so a huge accessibility tree cannot stall a turn.
- `desktop_smoke` is a dev helper:
  `cargo run -p ide-desktop --example desktop_smoke -- list`
  (`read notepad --shot --save out.jpg`, `click notepad "Add New Tab"`,
  `hold notepad 5`, `init 5`).
