# Rush IDE — Architecture

Rush is a Rust coding IDE built around one idea: **a headless, frontend-agnostic
core** that can drive a GPU desktop app today and a terminal or daemon later,
without rewriting the model layer.

```
┌─────────────────────────────────────────────────────────────────────┐
│ frontends                                                           │
│   ide-gui   (eframe/egui + wgpu)      ide-server (daemon, stub)     │
└───────────────┬───────────────────────────────┬─────────────────────┘
                │            Core API            │
        ┌───────▼───────────────────────────────▼───────┐
        │                   ide-app                     │
        │  Core facade: config, providers, pools,       │
        │  projects, sessions, skills, agent factory    │
        └──┬──────────┬──────────┬──────────┬───────────┘
           │          │          │          │
     ┌─────▼────┐ ┌───▼─────┐ ┌──▼──────┐ ┌─▼─────────┐
     │provider  │ │ agent   │ │  mcp    │ │  skills   │
     │clients + │ │ loop +  │ │ JSON-RPC│ │ discovery │
     │rotation  │ │ tools   │ │ stdio   │ │           │
     └─────┬────┘ └───┬─────┘ └─────────┘ └───────────┘
           │          │
        ┌──▼──────────▼──┐        ┌──────────────────┐
        │    ide-core     │        │   ide-editor     │
        │ domain types    │        │ rope + cursor +  │
        │ config, messages│        │ undo history     │
        └─────────────────┘        └──────────────────┘
```

## Crates

| Crate | Responsibility | Depends on |
|---|---|---|
| `ide-core` | IDs, messages, sessions, projects, config schema, Myers line diff. No async, no I/O beyond config files. | serde, uuid |
| `ide-editor` | Rope buffer (`ropey`), cursor/selection, inverse-edit undo/redo. Frontend-agnostic. | ropey |
| `ide-vcs` | Git status/diff/stage/commit via the `git` CLI. | — |
| `ide-terminal` | PTY shell + VT screen (colours, cursor, erase, scrollback). | portable-pty |
| `ide-provider` | Provider trait, OpenAI-compatible + Anthropic clients, account pool, rotation. | reqwest, tokio |
| `ide-agent` | Think → tool → observe loop, built-in file tools, permission policy. | ide-provider |
| `ide-mcp` | MCP client over stdio and Streamable HTTP (JSON-RPC 2.0). | tokio, reqwest |
| `ide-skills` | `SKILL.md` discovery + frontmatter parsing. | — |
| `ide-vcs` | Git via the `git` CLI: status, diff, stage, commit, log. | — |
| `ide-app` | `Core` facade wiring everything; the only surface a frontend needs. | all of the above |
| `ide-gui` | `rush` binary: eframe/egui desktop app. | ide-app, ide-editor |
| `ide-server` | `rushd` binary: future daemon transport. | ide-app |

The dependency graph is a DAG with `ide-core` at the bottom. Nothing below
`ide-app` imports a UI toolkit; nothing above `ide-app` touches provider HTTP
directly.

## Streaming data flow

```
Core.agent(provider, model, root)
  └─ Agent::run(history, event_tx)
       ├─ RotatingProvider::stream_chat(ChatRequest)
       │    ├─ AccountPool::acquire()        → choose credential
       │    ├─ Provider::stream_chat()       → SSE → ChatEvent
       │    └─ on retryable error            → report_failure, Restart, next account
       ├─ accumulate text + tool calls
       ├─ ToolRegistry::call(read/write/...) → ToolResult
       └─ loop until no tool calls, emit AgentEvent
```

`ChatEvent` and `AgentEvent` are deliberately vendor/UI neutral. The GUI maps
them to widgets; a TUI would map them to lines; the daemon would serialize them.

## Multi-account rotation

Each provider owns an `AccountPool`: a list of credentials plus health state
(`consecutive_failures`, `cooldown_until`, `last_used`).

- **Strategies are per provider** (`sticky`, `round_robin`, `least_recently_used`,
  `weighted`) — set in `config.json`.
- **Failure handling**: `429`, `408`, `5xx`, timeouts and stream breaks are
  *retryable*. The failing account gets exponential cooldown (10s → 300s) and
  the request is re-issued on the next healthy account.
- **Mid-stream rotation**: if a stream dies after tokens were emitted, the
  wrapper emits `ChatEvent::Restart` so the consumer drops partial output, then
  regenerates on another account.
- **Affinity**: `Sticky` keeps the same account so prompt caching stays warm;
  `RoundRobin` spreads rate limits on free/cheap tiers.

Keys are resolved from environment variables (`api_key_env`) first, inline
`api_key` second, so secrets normally never land in `config.json`.

## Approval gate

Mutating tools (`write_file`, `replace_in_file`) are marked `Ask`. When an
`ApprovalGate` is attached, `ToolRegistry::call` sends an `ApprovalRequest` to
the frontend and blocks the agent thread until a decision arrives on the
`SyncSender`; denial returns an error and the tool body never runs. Headless
contexts (daemon, CI) have no gate and proceed, logging a warning.

Read-only agent capabilities are always `Allow` (so they work in Plan mode):
`read_file`, `list_dir`, `todo_write`, `search_symbols`, `read_symbol`,
`search_archive`, `read_archive`, `read_skill`. Unknown tools (notably MCP)
default to `Ask`.

## Context window and folding

`Agent::request_view` caps oversized tool results, then — above
`FoldConfig::trigger_pct` (92%) of the input budget — replaces older interaction
groups with an append-only archive block and keeps the newest groups verbatim.
`ide_agent::Archive` backs `search_archive` / `read_archive`; the saved session
is never modified. See `docs/CONTEXT.md`.

## Workspace sandbox

`safe_path` rejects `..`, absolute escapes, `.git/` and `.env*` lexically, then
canonicalises the deepest existing ancestor of the path and requires it to stay
inside the workspace — so symlinks and Windows junctions cannot be used to read
or write outside the project.

## Symbol index

`ide_agent::symbols::SymbolIndex` scans **Rust, TypeScript/JavaScript, Python and
Go** files (comments/strings blanked, brace-matched declarations, dedents for
Python) for `search_symbols` / `read_symbol`. It is per project, lazily built,
skips `target`/`node_modules`/…, re-stats changed files at most every 2 s and
refreshes a file right after an agent write. `read_symbol` always re-reads the
file, so returned code is current.

## Reviewable edits

The agent writes files directly; *review* is a frontend concern layered on top.
Mutating tools call `ToolContext::record(path)` before writing, which stashes the
pre-edit contents in a shared `ChangeLedger` — once per path, so the recorded
*base* is always the start-of-turn state even if a file is edited repeatedly.
When a turn ends the GUI diffs each changed file's base against its new contents
with the dependency-free Myers diff in `ide_core::diff`.

A diff is a list of `Hunk { old_start, old_len, new_lines }`, each anchored to
the base. That anchoring is the key: `apply(base, hunks, accepted)` rebuilds the
file from the base plus whichever hunks are accepted, so the UI can toggle any
hunk (Keep/Undo) in any order and rewrite the file deterministically — no patch
context tracking, no drift.

## Terminal

`ide-terminal` has two halves:

- **`pty`** spawns a shell on a real pseudo-terminal (`portable-pty`), copies
  output to the UI over an `mpsc` channel, and writes keystrokes back. `drain()`
  never blocks; the GUI polls it from a repaint timer while the panel is open.
- **`vt`** is a small VT emulator: a grid of styled cells plus scrollback. It
  parses CR/LF/BS/TAB, SGR (16/256/true-color), CUP/CUU/CUD/CUF/CUB, ED/EL, and
  scroll. It also answers terminal queries — Windows ConPTY sends `ESC[6n` and
  waits for a cursor-position report before it will paint, so the screen queues
  replies and the PTY layer writes them back.

The GUI renders each row as runs of equal style (one background rect + one text
call per run), a beam cursor, and maps egui key events to shell bytes (Ctrl
combinations, arrows, Home/End, PageUp/Down, Delete/Insert, paste).

## Editor core

`ide-editor` is UI-free on purpose:

- `TextBuffer` wraps a `ropey::Rope`; indices are Unicode scalar values.
- Edits are stored as `Edit { start, removed, inserted }`; undo/redo is inverse
  application, so memory tracks the change size, not the file size.
- `Cursor`/`Selection` are pure data; movement methods take `&TextBuffer`.

The GUI uses egui's multiline widget with a custom **syntax-highlighting
layouter** and per-file tabs. A future custom widget renders the rope directly
with a cached galley + viewport culling; because the buffer API is UI-free, that
swap does not touch `ide-editor`.

## GUI choice

`eframe`/`egui` on the **wgpu** backend, custom dark theme.

Why: fastest route to a polished, GPU-rendered Windows app with immediate-mode
panels that suit a chat-heavy IDE. The tradeoff (immediate-mode text editing) is
acceptable because the editor is a custom widget either way. Because the core is
frontend-agnostic, moving to GPUI or a hand-rolled `winit` renderer later is a
frontend-only change.

## Agent-first UI

The chat panel is a **task surface**, not a chat log. It implements the 2026
converged patterns for agent products:

- user/assistant cards; tool calls become collapsible rows with human verbs
  ("Read src/x.rs") rather than `Called tool: file_read`
- reasoning behind a "Thought for Ns" disclosure, never dumped inline
- a diff-first result summary ("Changed N file(s)") instead of a narration
- **autonomy modes** Plan / Ask / Auto on `Shift+Tab`, always visible in the
  composer and status bar (Plan declines mutations, Ask prompts, Auto applies)
- **tiered approval** gates: reads are silent, writes prompt with
  "Always allow (Auto)", destructive tools get a distinct dialog shape
- `Esc` interrupts a run; messages typed while busy are queued
- **reviewable edits**: a per-hunk Keep/Undo diff window (see *Reviewable edits*)
- a status line with mode, model and a rough context-token estimate

References consulted: setproduct's "16 AI agent UI design patterns",
aidesign.guide's "Agentic UX Patterns" (39 patterns), agentpatterns.ai's
"Editor and Manager Surface Separation", and Cursor's "Best practices for
coding with agents".

## Daemon path

`ide-server` is a runnable stub. The split is intentionally mechanical:

1. Add a socket listener (named pipe on Windows, UDS on Unix).
2. Serialize `Core` calls (`serde` request/response + event stream).
3. Point `ide-gui` at `CoreClient` instead of constructing `Core`.

This buys UI/model isolation, reattach-after-restart, multiple frontends, and
remote operation. `Core` already touches no UI types, which is what makes it a
transport swap rather than a rewrite.

## Configuration

`Config::dir()` uses `directories::ProjectDirs` and falls back to
`%APPDATA%\rush-ide` on Windows. Layout:

```
config.json        providers, accounts, projects, skills dirs, MCP servers
skills/<name>/SKILL.md
```

See `README.md` for a full example.

## Non-goals (for now)

- Rendering markdown richly (plain text with monospace is enough initially).
- A plugin ABI (skills + MCP are the extension points).
- Bundled LSP binaries (integrate, don't ship engines).