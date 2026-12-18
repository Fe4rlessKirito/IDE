# Architecture

Rush is a Windows-first Rust workspace. The GUI (`rush.exe`) and the daemon
(`rushd.exe`) are separate processes; the daemon owns providers and agent turns,
the GUI owns editor/LSP/session-UI state. They speak newline-delimited JSON-RPC
over a named pipe.

```
 rush.exe (ide-gui)                     rushd.exe (ide-server)
 ─────────────────                      ────────────────────
 app/ (UI state + screens)              proto::Daemon
 editor / icons / theme                 Core (ide-app)
 lsp manager (rust-analyzer, …)         providers (ide-provider)
 terminal (ide-terminal)                agent loop (ide-agent)
       │                                       │
       └──────── named pipe (ide-server) ──────┘
                       │
                SQLite session store (<config>/sessions/sessions.db)
```

## Crates

| Crate | Responsibility |
|---|---|
| `ide-core` | Config, messages, sessions, projects, diff, errors. No I/O policy. |
| `ide-provider` | Anthropic/OpenAI wire clients, account pools, rotation/retry. |
| `ide-agent` | Agent loop, tool registry, built-in tools, memory, symbols, MCP. |
| `ide-mcp` | MCP client/transport. |
| `ide-skills` | Skill discovery (`SKILL.md`). |
| `ide-editor` | Rope buffer and multi-cursor primitives. |
| `ide-lsp` | LSP framing/client and fake-LSP test server. |
| `ide-vcs` | Git subprocess wrappers. **`git_command` sets `CREATE_NO_WINDOW`.** |
| `ide-terminal` | PTY + VT parser. |
| `ide-desktop` | Windows desktop control (UIA, capture, background click, overlay). |
| `ide-app` | `Core` facade: config, providers, sessions, agent construction, prompt. |
| `ide-gui` | eframe/egui app (`app/`), editor, theme, icons, LSP manager, terminal UI. |
| `ide-server` | Named-pipe transport, RPC protocol, turn manager, `rushd` bin. |

## GUI module map (`crates/ide-gui/src/app/`)

`mod.rs` is the **state root**: it defines `RushApp`, all shared enums/structs,
constants, and the cross-module glob imports. Implementation lives in the
sibling modules. Child modules can read private parent items with
`use super::*`; methods moved out of the root are `pub(super)`.

| Module | Contents |
|---|---|
| `boot.rs` | `RushApp::new`, daemon connect/spawn/restart, config save, project open/picker, new/rename project. |
| `update.rs` | `eframe::App::update`: poll order, startup timing, drag-and-drop, modal ordering, focus ring, frame stats. |
| `agent.rs` | Turn start (in-process + daemon), reattach, stop, retry, approval window, polling agent/MCP. |
| `projects.rs` | Background project/session loading (`load_sessions_snapshot`), selection, session creation/persistence. |
| `sessions.rs` | Chat sessions: switch/resume, open-chat tabs, workspace snapshots, export/import. |
| `files.rs` | Open-file lifecycle: open/restore/save/close, dirty checks, crash backups, scroll persistence. |
| `lsp.rs` | LSP manager wiring, document sync, diagnostics, navigation/completion/format/rename, find bar. |
| `git.rs` | Background git refresh, GitHub consent/login, stage/unstage/commit, git window. |
| `review.rs` | Agent change ledger → review, per-hunk keep/revert, apply/revert all, review UI. |
| `home.rs` | Home dashboard: project rail, session list/search, async loading spinner. |
| `chat.rs` | Agent surface: header/context ring, transcript container, live block, plan strip/popup, retry chip. |
| `composer.rs` | Composer tray, attachment chips, `@` mentions, model/effort pickers, context breakdown. |
| `panels.rs` | Top bar, chat tabs/side panel, tools-panel shell, editor surface + file tabs + breadcrumb. |
| `extras.rs` | Explorer tree, search, source control, tools/MCP, terminal, browser, problems, outline, memory. |
| `settings.rs` | Settings page and all sections (General/Appearance/Controls/Extensions/Languages/Skills/About). |
| `setup.rs` | First-run Agent setup wizard + illustrations. |
| `modals.rs` | Modal shell, quit/close/restore confirmation, new-project/rename, Help, logs, context. |
| `integrations.rs` | Integrations + model manager, probes, model/metadata/update fetching. |
| `palette.rs` | Command palette entries and execution. |
| `demo.rs` | `RUSH_DEMO_FULL`/`RUSH_DEMO_HOME`… throwaway demo data (never the repo). |
| `format.rs` | Token/cost/duration/version/path/model labels. |
| `keys.rs` | Keybinding parse/match/conflict/display helpers. |
| `text.rs` | Char/line/column conversions, find matches, LSP UTF-16 diff/position. |
| `images.rs` | Image base64 keys, PNG decode/encode. |
| `fs.rs` | Project file search, grep hits, ignore rules, text-file detection. |
| `terminal_style.rs` | ANSI palette/color mapping and key sequences. |
| `transcript.rs` | Message/tool/Thought/Used rendering, plan, live output, empty state. |
| `widgets.rs` | Shared tab/button/badge/toggle/modal/row widgets + focus ring. |
| `toast.rs` | Bottom-left error/success pill. |
| `tests.rs` | Headless UI snapshots + unit tests. |

`main.rs` still does `mod app; use app::RushApp;`, so the public entry point is
stable.

### Secondary module maps

| Area | Modules |
|---|---|
| `ide-agent/tools/` | `mod` (trait/registry/context/sandbox), `files`, `search`, `plan_tools`, `task`, `memory_tools` |
| `ide-agent/symbols/` | `mod` (types/index/lexer), `rust`, `typescript`, `python`, `go`, `tests` |
| `ide-agent/memory/` | `mod` (types), `parse`, `vault`, `search`, `prompt`, `tests` |
| `ide-core/config/` | `mod` (Config), `lsp`, `models`, `project`, `tests` |
| `ide-gui/editor/` | `mod` (state/motions/undo), `view` (rendering/input), `tests` |

Every module starts with a `//!` purpose line; keep files under ~1,200 lines.

## Adding a feature

- **New screen/panel**: add a method module under `app/`, wire it from
  `panels.rs`/`extras.rs`, and keep per-frame work allocation-light.
- **New agent tool**: add it in `ide-agent` (`tools.rs` or a tool family), register
  in `ToolRegistry::with_builtins`, set its permission, update the prompt in
  `ide-app` if discovery matters.
- **New background work**: never block the UI thread; use a worker + channel and
  poll it from `update.rs` (see `project_load_rx` / `git_refresh_rx`).
- **New config**: add to `ide-core::config` with serde defaults, then expose it in
  `settings.rs`.

## Session store

SQLite only (`crates/ide-app/src/session_db.rs`). `load_sessions` returns
metadata-only rows; `Core::open_session`/the daemon `session` method reads the
full JSON when a chat opens. The JSONL/JSON logs and their migration path were
removed in v1.0; the last legacy file on this machine was imported before removal.

## Conventions

- **No behavior change in pure moves**; each module split is a separate commit.
- Module-level `//!` docs state purpose and ownership.
- UI thread: no SQLite, no `git`, no network. Spawn a worker and poll.
- Windows GUI: never spawn a console program without `CREATE_NO_WINDOW`.
- Tests: headless UI snapshots live in `app/tests.rs`; perf gates in
  `scripts/check-perf.ps1` / `check-gates.ps1`.