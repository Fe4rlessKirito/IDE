# Rush IDE — Roadmap

Ordered by dependency, not by excitement. Each milestone should end in a
runnable binary and a green `cargo check --workspace`.

## Status snapshot

Pulled forward from later milestones and verified by tests:

- M1 — real SSE fixture tests, 429 failover, mid-stream restart, model listing
  and a connectivity probe.
- M3 (partial) — agent tool loop (headless), path-confined file tools, interactive
  approval gate (deny blocks the write), and **reviewable edits**: a change
  ledger feeds a per-hunk Keep/Undo review surface.
- M4 — stdio **and** Streamable-HTTP MCP clients; namespaced tools wired into
  the agent/Core; add/remove servers in Settings.
- M5 — skills discovery + catalog injection.
- M6 — per-project session persistence and resume.
- M7 (partial) — multi-file tabs, syntax highlighting, Markdown chat, command
  palette, Git status/diff/stage/commit, provider/MCP settings, a full sensory
  pass (warm dark theme, hand-drawn icon set, centered home + composer,
  breadcrumb, status line), an integrated **PTY terminal** with a VT screen, and
  **find in files** with click-to-line results.
- M8 (partial) — release profile, `scripts/package.ps1`, license, changelog.
- M9 (steps 1–5) — mode-aware tool policy at the call boundary (unknown and MCP
  tools default to `Ask`, Plan runs only `Allow` tools, sub-agents inherit the
  caller's mode; tests cover Plan/Ask/Auto and the unclassified-tool case); a
  usage baseline (provider token usage captured per turn, shown in the header,
  with a system/conversation/tool-schema size estimate logged per request);
  tool-result capping in the request view (full text kept in history); an input
  budget (`budgeted_messages`, selectable in Settings → General) that drops oldest
  turns at a user boundary with an "omitted" note, leaving the saved transcript
  intact; and per-server tool
  discovery (`connect_with_discovery`) that hides large MCP catalogs behind
  `search_mcp_tools` / `describe_mcp_tool` / `call_mcp_tool`.

Status: **the v0.1 roadmap is complete.** See `docs/V1_ROADMAP.md` for the plan
from here to **1.0** (editor performance, LSP maturity, agent trust/review,
sessions/settings, platform hardening, accessibility, stabilization). The last
v0.1 item, M9 step 6, is
answered by an offline token estimate (`cargo run -p ide-agent --example
m9_estimate`): MCP tool schemas are the dominant input cost at every catalog size
(~69% at 4 tools, ~95% at 64), and discovery saves 39–87% of total input — so the
per-server discovery path is kept for large servers. (A live latency comparison
is optional and needs API keys.) The editor is **done**: the custom multi-cursor
editor is the default and `OpenFile`
is backed by the rope `ide_editor::TextBuffer` (see below). Packaging is
**done**: unsigned portable zip + checksums, optional free NSIS installer; code
signing was removed (costs money — see below). The daemon GUI split is **done**
(transport + `proto` dispatch + `CoreClient` + turn streaming + session
persistence + approval round-trips + reattach, and the daemon is **on by
default** with safe in-process fallback; provider probes stay in-process and MCP
changes restart the daemon).

## M0 — Skeleton ✅ (this commit)

- Workspace of 9 crates, core/frontend boundary enforced.
- `rush` window: provider picker, model field, project open, file list, basic
  editor, agent chat, account settings.
- Provider trait + OpenAI-compatible and Anthropic streaming clients.
- `AccountPool` with four rotation strategies and cooldowns.
- Agent loop with `read_file` / `write_file` / `list_dir` / `replace_in_file`.
- Rope buffer with inverse-edit undo/redo.
- Skill discovery, MCP stdio client.
- `rushd` daemon stub.

**Exit:** window opens, you can open a folder, ask the agent a question, and see
streamed output (given an account with a valid key).

## M1 — Providers you can trust

- Unit + recorded-fixture tests for SSE parsing (both wires), tool-call assembly,
  usage accounting, and error classification.
- Model catalog per provider; model picker instead of a free-text id.
- Config validation UI: missing key, bad base URL, unreachable endpoint.
- Live account status in the UI (healthy / cooling down `n`s / failures).
- Token + cost display per turn.
- Prompt caching: mark system + tool blocks as cacheable for Anthropic;
  keep sticky affinity effective.
- Request cancellation (stop button) and timeout policy.

**Exit:** a 429 mid-stream visibly rotates accounts and completes; no leaked
partial output.

## M2 — An editor that feels real

- Custom rope-backed editor widget: viewport-culled rendering, cursor blink,
  selection, multi-cursor, smooth scroll.
- Tree-sitter highlighting (incremental parse) with a fallback lexer.
- File tree with lazy expansion; tabs; dirty markers; hot-exit recovery.
- LSP client: diagnostics, hover, go-to-definition, completion, format-on-save.
- Search: project-wide ripgrep, buffer search/replace.
- Keymap layer (Windows defaults + optional vim mode), command palette.

**Exit:** open a mid-size repo, navigate by symbol, get diagnostics, edit with
undo/redo, without touching the mouse.

## M3 — Agent that edits safely

- Approval modal for mutating tools with an inline diff preview (`+`/`-` hunks).
- Checkpoints: snapshot before each agent turn, one-click revert.
- Token budget: count context, compact/summarize old turns, pin files.
- Structured plans (todo list) and progress events.
- Subagents with isolated context and a shared tool policy.
- `apply_patch` plus edit-with-context tools.
- Ignore rules (`.gitignore`, `.rushignore`) for tools and search.

**Exit:** agent makes a multi-file change; you review a diff, accept/reject,
revert if needed.

## M4 — MCP ecosystem

- Full stdio lifecycle: spawn, initialize, health, restart, shutdown.
- Streamable HTTP transport (and legacy SSE).
- Namespaced tools (`server__tool`), per-server enable/disable and permissions.
- Resources and prompts surfaces.
- Settings UI to add/edit servers with a connection test.

**Exit:** install a third-party MCP server from config and call its tools from
chat without restarting the app.

## M5 — Skills

- Multiple discovery roots: global, project `.rush/skills`, configured dirs.
- Progressive disclosure: catalog in system prompt, full text on invocation.
- `/skill` invocation from chat; per-skill allowed tools.
- Validation + authoring help; reload on file change.

**Exit:** drop a `SKILL.md` into a project, invoke it, see its instructions
applied.

## M6 — Daemon + persistence

- Socket transport (named pipe / UDS), request IDs, streaming events,
  reconnect with resume.
- Sessions persisted to disk (messages, checkpoints, workspace state).
- `rushd` owns projects; multiple GUI/TUI clients attach.
- Auth token on the socket; single-instance per user.

**Exit:** close and reopen the GUI mid-run; the agent keeps going and reattaches.

## M7 — IDE polish

- Git: status, staging, commit, branch switch, diff view.
- Integrated terminal (portable-pty) with agent-visible output.
- Themes, font settings, ligatures, zoom.
- Notifications + task/agent activity center.
- Markdown rendering for assistant messages; image attachments.

## M8 — Performance & packaging

- Startup budget (< 200 ms to first frame on Windows), incremental config load.
- Memory budget and profiling; allocator choice.
- Installers (MSI/NSIS), auto-update. (No code signing — removed; unsigned
  releases + checksums.)
- Crash reporting and structured logs.

## M9 — Safe tools & context economy

Two goals: make tool use **safe under every autonomy mode** (today MCP tools
slip past Plan), and keep the **per-request token cost bounded** as sessions and
MCP catalogs grow. Ordered so the correctness fix lands first and measurement
gates the optimization work.

1. **Mode-aware tool policy (do first).** `ToolRegistry::permission` defaults to
   `Allow`, so MCP tools — registered without a permission — bypass Plan mode:
   `call` only consults the approval gate for `Ask`, and Plan is expressed only
   as `DenyAllGate`. Add an explicit `PermissionMode` (Plan / Ask / Auto) to
   `ToolContext`, resolve it inside `call`, and default unknown tools to `Ask`.
   Mark read-only built-ins `Allow` explicitly; sub-agents inherit the caller's
   mode. *Exit:* Plan cannot run a mutating MCP tool, Ask prompts for MCP calls,
   Auto applies; tests cover all three.
2. **Usage baseline.** Record `ChatEvent::Usage` (input/output plus cache
   read/write) per request in `ide-agent` instead of discarding it, and surface a
   per-turn token/cost readout. *Exit:* a saved baseline to compare against.
3. **Tool-result capping.** Truncate oversized tool outputs (`read_file`, MCP
   output) at append time; keep the full text in the display transcript.
4. **Context bounding.** Build a request-only view of the session: keep recent
   turns, summarize older ones, and never split a `ToolUse`/`ToolResult` pair.
   Keep the full transcript separately for display and recovery. *Exit:* long
   sessions stay within a configured input budget without losing data.
5. **Per-server tool discovery — only if (2) shows schemas dominate.**
   `search_mcp_tools` / `describe_mcp_tool` / `call_mcp_tool` over an **in-memory**
   catalog captured at connect time (no on-disk cache; the connection already
   holds the live list). Choose per server: inject small catalogs directly,
   discover large ones. Validate arguments against the cached schema and return
   the current schema on mismatch. *Exit:* large MCP servers stop shipping every
   schema per step; small ones keep direct injection.
6. **Compare & keep both paths.** Compare input tokens (net of cache hits) and
   latency against (2); retain direct injection for small servers. **(Done —
   offline token estimate: `cargo run -p ide-agent --example m9_estimate`.
   Tool schemas are ~69% of input at 4 tools, ~85% at 16 and ~95% at 64;
   discovery removes 39–87% of total input. Keep discovery for large servers and
   direct injection for small ones. The latency half needs live keys and is
   optional.)**

Depends on M3 (approval gate, token budget) and M4 (MCP tools). Steps 1 and 3 are
independent and can land immediately; 5 is skipped if measurement says schemas
are not a meaningful share of input.

---

## Next (v0.2)

1. Generic LSP client: spawn servers, sync documents, diagnostics panel,
   go-to-definition, completion. **(Landed: `ide-lsp` stdio client + framing,
   `Config::lsp_servers` defaults, a per-project `LspManager` that syncs open
   files (open/debounced edit/save/close), and a **Problems** tab with
   click-to-jump + toolbar counts; hover, go-to-definition, completion, signature
   help, document symbols (Outline), formatting and rename; a Settings →
   Languages editor; and an end-to-end test against a fake server process.)**
2. Integrated terminal via `portable-pty` with ANSI rendering.
3. Custom rope editor widget: multi-cursor, inline diagnostics, minimap.
   **(Partial: minimap with diagnostic markers + click-scroll; line-number
   gutter with diagnostic dots and current-line highlight; and a tested
   rope-backed `MultiCursor` engine. A custom multi-cursor widget now exists
   (`ide-gui/src/editor.rs`) with internal scrolling, multiple carets/selections,
   edits at every caret, edit-group undo/redo, copy/cut/paste, click/drag
   selection, double-click word select, IME commit and minimap click-scroll; it
   is **the only editor** now (the `RUSH_TEXT_EDIT` fallback was removed in v1.0),
   and `OpenFile` is **backed by the rope `ide_editor::TextBuffer`** — edits go through rope
   `insert`/`remove`/`replace` in char indices.)**
4. `rushd` socket transport + a `CoreClient` so the GUI can run out-of-process
   and reattach. **(Landed: named-pipe JSON-RPC transport (`serve`/`serve_one`,
   `Client::call`), a typed `proto` layer (`dispatch` over `Core` for
   config/providers/skills/tools/projects/sessions), a `CoreClient`, agent-turn
   streaming (`Daemon` + `turns::TurnManager`: `agent_start`/`agent_poll`/
   `agent_stop` with serializable `AgentEvent`s), and a `rushd` bin that boots
   one `Daemon` behind a mutex, serving each client on its own task; the GUI runs
   turns and persists sessions through the daemon, Ask-mode approvals round-trip
   over the pipe, the daemon journals each turn so a **restarted GUI reattaches
   to a still-running turn**, and **the daemon is on by default** (started before
   any project/session work, in-process fallback if `rushd` is absent;
   `RUSH_DAEMON=0` opts out and the demo harness stays in-process); tested with
   pipe round-trips, an end-to-end `CoreClient`↔`Daemon` test, an approval
   round-trip, and a kill-the-GUI/relaunch reattach check. Provider probes stay
   in-process (the config source) and runtime MCP changes restart the daemon.)**
5. Installer (MSI/NSIS); side-by-side diff view. **(Side-by-side diff landed;
   packaging emits checksums, `installer/rush.nsi` builds a per-user NSIS
   installer when `makensis` is present, and the portable zip is the supported
   distribution — verified end to end (the extracted app runs and auto-starts its
   bundled `rushd.exe`). Code signing was **removed** (a trusted cert costs money;
   self-signed doesn't clear SmartScreen), so releases are unsigned + checksummed.
   See §8 "Rejected".)**