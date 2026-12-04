# Rush IDE

A fast, native coding IDE in Rust: many providers, many projects, MCP servers,
skills, and an agent that edits your workspace — with a headless core that a
desktop GUI (and later a TUI or daemon) can share.

> Status: **early but working**. The window opens, streaming + provider failover
> are verified against a real socket, the agent loop executes tools, MCP servers
> are callable, and sessions persist across restarts. The editor is still a
> placeholder widget and the daemon transport is a stub.
> See [`docs/ROADMAP.md`](docs/ROADMAP.md).

## What's here

- **`rush`** — desktop GUI (`eframe`/`egui`, wgpu backend, custom dark theme).
- **`rushd`** — daemon stub; the future long-lived core.
- **Look & feel** — a warm dark palette, a serif display face, a hand-drawn
  vector icon set drawn at one uniform size (no icon font, no missing-glyph
  boxes), rounded cards/pills, and a tuned scroll bar. The window is
  **borderless** with a drawn title bar: **home** top-left, classic
  minimize/maximize/close top-right, drag to move. Below it a **tab strip** —
  center tabs for **Files · Search · Git · Tools**, then your open files, then a
  terminal toggle. The agent conversation is docked to the **right**; the home
  screen is a centered welcome with starter chips and a centered composer
  (attach, a **model · effort** picker where effort maps to real `max_tokens`,
  and a send/stop circle). Dialogs are centered, non-movable modals over a
  dimmed backdrop.
- **Providers** — OpenAI-compatible (OpenAI, OpenRouter, Groq, DeepSeek, Ollama,
  LM Studio, …) and Anthropic Messages, both streaming with tool calls.
- **Provider rotation** — per-provider strategy, automatic failover on
  429/5xx/timeout *including mid-stream*, with cooldowns and prompt-cache
  affinity. Keys come from env vars. Settings can **test** a provider's
  connectivity, **list models** into a picker, and edit base URL / default model
  / rotation.
- **Command palette** — `Ctrl+P` for save, close, new session, refresh git,
  fetch models, test provider, reconnect MCP, settings, quit.
- **Agent-first surface** — the chat is a task view, not a chat log:
  - user/assistant cards; markdown rendering (headings, lists, code blocks)
  - **collapsible tool-call rows** with human verbs ("Read src/x.rs",
    "Edited src/x.rs"), status glyph, expandable input/output
  - **"Thought for Ns"** reasoning disclosure
  - **diff-first result summary** ("Changed N file(s)" + the paths)
  - **autonomy modes** `Plan` / `Ask` / `Auto` (`Shift+Tab`), shown in the
    composer and status bar; Plan declines mutations, Ask prompts, Auto applies
  - **tiered approval** dialog (Write vs Destructive) with "Always allow (Auto)"
  - **interrupt** with `Esc` or Stop; queued messages while the agent runs
  - **reviewable edits** — a diff-first **Review** window with **Keep / Undo per
    hunk** (and Keep file / Revert file / Keep all); undo rewrites the file from
    its pre-turn base, so hunks toggle independently
  - context/model/token **status line**
- **Agent tools** — `read_file`, `write_file`, `list_dir`, `replace_in_file`
  with path confinement and an interactive **approval gate** for mutations
  (deny means the file is never touched).
- **Editor** — multi-file tabs with dirty markers, a breadcrumb path, and syntax
  highlighting for Rust, JSON, TOML and Markdown; rope buffer + inverse-edit
  undo/redo underneath. The status bar shows cursor `Ln, Col`, language, char
  count and estimated tokens.
- **Find in files** — a project-wide search with a case toggle; results show
  `path:line preview`, and clicking one opens the file and jumps to the line.
- **Skills** — `SKILL.md` discovery with frontmatter.
- **MCP** — JSON-RPC over **stdio and Streamable HTTP**: initialize, list tools,
  call tool. Connected servers are namespaced (`server__tool`).
- **Git** — branch, changed files, per-file diff, stage/unstage, commit.
- **Terminal** — a real PTY shell (PowerShell/cmd on Windows) rendered by a
  hand-written VT screen with ANSI colour, cursor movement, erase, scrollback,
  and ConPTY query replies. Toggle with `Ctrl+\`` or the toolbar icon, click to
  focus and type.
- **Sessions** — persisted per project under the config dir; reopened on launch.
- **Projects** — remembered with last-opened timestamp; recursive file tree that
  skips `.git`, `target`, `node_modules`, and other heavy dirs.

## Tests

```powershell
cargo test --workspace
```

60 tests cover account rotation (including a real SSE socket, a mid-stream
restart, and a `/models` probe), OpenAI message mapping, the agent tool loop,
approval gating, MCP over stdio and HTTP, session persistence, Git
status/stage/commit, rope undo/redo, path confinement, syntax highlighting,
markdown rendering, skill parsing, the Myers line diff and hunk apply/revert
model, the change ledger that backs per-hunk review, the VT screen, a live PTY
round-trip, and find-in-files (ignore rules + case sensitivity).

## Build & run

Requires Rust 1.85+ (developed on 1.96).

```powershell
cargo run -p ide-gui        # opens the Rush window
cargo run -p ide-server     # boots the core headlessly
cargo check --workspace     # type-check everything
```

## First-run setup

Rush reads `config.json` from the platform config dir (on Windows,
`%APPDATA%\rushide\rush-ide\config\config.json`); it is created with provider
shells on first launch. Add an account in **Settings**, then set the env var it
names:

```powershell
$env:ANTHROPIC_API_KEY = "sk-ant-..."
$env:OPENROUTER_API_KEY = "sk-or-..."
```

Restart the app so the pool resolves the key.

Set `RUSH_CONFIG_DIR` to use a different config directory (handy for tests and
portable installs).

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
      "id": "openrouter",
      "kind": "open_ai_compatible",
      "base_url": "https://openrouter.ai/api/v1",
      "default_model": "anthropic/claude-sonnet-4.5",
      "rotation": "round_robin",
      "accounts": [
        { "label": "key-a", "api_key_env": "OPENROUTER_KEY_A", "weight": 1 },
        { "label": "key-b", "api_key_env": "OPENROUTER_KEY_B", "weight": 1 }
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
  ide-core/      domain types, config
  ide-editor/    rope buffer, cursor, undo
  ide-provider/  provider clients, account pool + rotation
  ide-agent/     agent loop, built-in tools, approval gate, MCP bridge
  ide-mcp/       MCP client (stdio + Streamable HTTP)
  ide-skills/    SKILL.md discovery
  ide-vcs/       git CLI integration
  ide-terminal/  PTY + VT screen
  ide-app/       Core facade
  ide-gui/       rush — desktop app
  ide-server/    rushd — daemon stub
docs/
  ARCHITECTURE.md
  ROADMAP.md
```

## Packaging

```powershell
powershell -ExecutionPolicy Bypass -File scripts/package.ps1
```

Builds the release workspace and writes `dist/rush-ide-<version>-windows-x64.zip`
containing `rush.exe`, `rushd.exe`, the README, license, example config and a
sample skill.

## Known gaps

This is a solid v0.1, not a finished IDE. Missing:

- **LSP** — no diagnostics, completion or go-to-definition yet.
- **Custom editor widget** — tabs and highlighting work, but the editor is
  egui's multiline widget over the rope core, so no multi-cursor or inline
  diagnostics yet.
- **Daemon transport** — `rushd` boots the core headlessly but has no socket;
  the GUI runs the core in-process.
- **Installer/signing** — packaging is a portable zip.

See [`docs/ROADMAP.md`](docs/ROADMAP.md) for the plan.

## License

MIT — see [LICENSE](LICENSE).