# Rush IDE

A fast, native coding IDE in Rust: your own providers, projects, MCP servers and
skills, plus an agent that edits your workspace — with a headless core the GUI
shares with a long-lived daemon.

> Status: **v1.0.0 (released).** The custom multi-cursor rope editor
> is the default, LSP navigation is in, the `rushd` daemon runs agent turns
> out-of-process (and reattaches after a restart), and languages can be edited and
> refactored with the agent in the loop.
> See [`docs/V1_ROADMAP.md`](docs/V1_ROADMAP.md) and
> [`docs/GETTING_STARTED.md`](docs/GETTING_STARTED.md), or the
> [v1.0.0 release](https://github.com/Fe4rlessKirito/IDE/releases/tag/v1.0.0).

## What's here

- **`rush`** — desktop GUI (`eframe`/`egui`, wgpu backend, custom dark theme).
- **`rushd`** — the agent daemon: runs turns, sessions, approvals and config over
  a Windows named pipe; the GUI starts it on demand and reattaches to an
  in-flight turn after a restart.
- **Layout** — with a file open it is **chat (left) · editor (centre) · explorer
  (right)**; with no file open the agent chat is the centre. The top strip holds
  one tab per open chat plus a bare `+`. A borderless window with a drawn title
  bar (home top-left, window controls top-right) rounded by DWM.
- **Editor** — its **own rope-backed core** (`ide_editor::TextBuffer`) and a
  custom multi-cursor widget: internal scrolling, line-number/diagnostic gutter,
  drag-to-select, double-click word select, IME, find/replace (Ctrl+F/H), a
  minimap, auto-indent, bracket/quote auto-close, and a large-file mode above 2M
  characters. `RUSH_TEXT_EDIT=1` falls back to egui's `TextEdit`.
- **Providers** — OpenAI-compatible (OpenAI, OpenRouter, Groq, DeepSeek, Ollama,
  LM Studio, …) and Anthropic, both streaming with tool calls, per-provider
  rotation and mid-stream failover. API keys are pasted in-app (stored locally in
  the config) or read from env vars.
- **Agent** — plan card (`todo_write`), sub-agents (`task`), streaming, stop
  (`Esc`), queued messages, token usage, tool-result capping and a **context
  budget derived from the model's window**. Long chats **fold** older turns into
  a searchable archive (`search_archive` / `read_archive`) instead of dropping
  them, and a **symbol index** (`search_symbols` / `read_symbol`) across **Rust,
  TypeScript/JavaScript, Python and Go** lets the agent fetch one definition's
  code rather than whole files. Ask mode prompts via a tiered approval dialog
  with **"Always allow this tool"**; every tool can be set to **Allow / Ask /
  Deny** from the onboarding tool list (`Config::tool_permissions`). File tools
  are **sandboxed to the workspace root** (symlinks/junctions included) and a
  turn's edits can be **reverted** from Review. A skippable three-step **Agent
  setup** wizard introduces the code map, memory folding and MCP tools on first
  use.
- **MCP** — JSON-RPC over stdio and Streamable HTTP; small servers inject their
  tools directly, large ones go behind discovery meta-tools.
- **LSP** — diagnostics, hover, definition, **type definition**, **implementation**,
  **references**, **completion** (with docs), signature help, **workspace symbols**,
  document outline, **code actions**, format and rename; servers restart after a
  crash and re-sync open documents; **incremental** document sync.
- **Skills** — `SKILL.md` discovery with frontmatter.
- **Git** — branch, changed files, per-file diff, stage/unstage, commit; a
  side-by-side Review diff for agent edits.
- **Terminal** — a real PTY shell rendered by a hand-written VT screen.
- **Sessions** — an indexed **SQLite** store with an FTS5 message index; Home
  search over titles and message text; export to Markdown/JSON.
- **Projects** — remembered with last-opened time; a folder tree that skips
  `.git`/`target`/`node_modules`; **multi-root** via `.rush/settings.json`; per-project
  default mode and input budget.

## Quick start

See [`docs/GETTING_STARTED.md`](docs/GETTING_STARTED.md). In short: extract the
portable zip, run `rush.exe`, click **Connect a model provider**, open a folder,
and ask the agent for something.

## Tests

```powershell
cargo test --workspace        # 34 suites
powershell -ExecutionPolicy Bypass -File scripts/check-perf.ps1   # editor perf gate
```

Coverage includes account rotation (real SSE socket, mid-stream restart),
provider message mapping, the agent tool loop and mode-aware approvals, MCP over
stdio/HTTP, the daemon pipe protocol (round-trip, turn control, approvals), LSP
end-to-end against a fake server, session log replay/migration/compaction, git,
the rope buffer (a 3,000-edit property test), the diff/hunk review model, the VT
screen and a live PTY round-trip.

## Build & run

Requires Rust 1.85+ (developed on 1.96).

```powershell
cargo run -p ide-gui        # opens the Rush window
cargo run -p ide-server     # boots the daemon headlessly
cargo check --workspace     # type-check everything
```

## Configuration

Rush reads `config.json` from the platform config dir (on Windows,
`%APPDATA%\rushide\rush-ide\config\config.json`), created with provider shells on
first launch. Add an **API key** for a provider in **Integrations** (from the
model picker's `+`), then set the env var it names:

```powershell
$env:ANTHROPIC_API_KEY = "sk-ant-..."
$env:OPENROUTER_API_KEY = "sk-or-..."
```

Set `RUSH_CONFIG_DIR` to use a different config directory (portable installs,
tests). `RUSH_DAEMON=0` forces in-process turns; `rushd` runs by default.

### Example config

```json
{
  "providers": [
    {
      "id": "anthropic",
      "kind": "anthropic",
      "base_url": "https://api.anthropic.com",
      "default_model": "claude-sonnet-4-5",
      "rotation": "sticky",
      "accounts": [
        { "label": "personal", "api_key_env": "ANTHROPIC_API_KEY", "priority": 10 }
      ]
    },
    {
      "id": "ollama",
      "kind": "open_ai_compatible",
      "base_url": "http://localhost:11434/v1",
      "default_model": "qwen2.5-coder:14b",
      "rotation": "sticky",
      "accounts": [{ "label": "local" }]
    }
  ],
  "skills_dirs": ["<config-dir>/skills"],
  "mcp_servers": [
    {
      "name": "filesystem",
      "enabled": true,
      "transport": "stdio",
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "."]
    }
  ]
}
```

Rotation strategies: `sticky` (cache-friendly), `round_robin` (spread limits),
`least_recently_used`, `weighted`.

## Skills

```
<config-dir>/skills/my-skill/SKILL.md
```

```markdown
---
name: rust-review
description: Review Rust code for ownership and error-handling problems.
---
When invoked, read the target files and report concrete, line-referenced issues.
```

## Workspace layout

```
crates/
  ide-core/      domain types, config, diff
  ide-editor/    rope buffer, cursor, undo
  ide-provider/  provider clients, account pool + rotation
  ide-agent/     agent loop, built-in tools, approval gate, MCP bridge
  ide-mcp/       MCP client (stdio + Streamable HTTP)
  ide-lsp/       LSP client (framing, sync, requests)
  ide-skills/    SKILL.md discovery
  ide-vcs/       git CLI integration
  ide-terminal/  PTY + VT screen
  ide-app/       Core facade
  ide-gui/       rush — desktop app
  ide-server/    rushd — daemon
docs/
  GETTING_STARTED.md
  ARCHITECTURE.md
  V1_ROADMAP.md
  PACKAGING.md
```

## Packaging & updating

```powershell
powershell -ExecutionPolicy Bypass -File scripts/package.ps1   # dist/ zip + checksums
powershell -ExecutionPolicy Bypass -File scripts/update.ps1 -Repo owner/name -Version x.y.z
```

The release is an **unsigned** portable zip (`rush.exe`, `rushd.exe`, docs,
`SHA256SUMS.txt`) plus an optional free NSIS installer. Code signing was removed
(a trusted certificate costs money); verify downloads with the published SHA-256.
`scripts/update.ps1` applies an unsigned update after verifying its checksum.

## Known gaps

Working toward 1.0 (tracked in [`docs/V1_ROADMAP.md`](docs/V1_ROADMAP.md); P0/P1
triage in [`docs/TRIAGE.md`](docs/TRIAGE.md)):

- Emoji glyphs fall back to the UI face (egui's emoji fonts are dropped to hold the
  idle-memory budget).
- The Windows/GPU matrix and a human screen-reader pass are deferred; the gates and
  automated accessibility tests pass on the development machine.

## License

MIT — see [LICENSE](LICENSE).
