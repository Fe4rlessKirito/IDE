# Getting started with Rush IDE

Rush is a Windows-first coding IDE with a built-in AI agent. It has **no accounts
and no sign-in** — you connect your own model provider with an API key, and
everything runs locally. This guide covers the first ten minutes and the common
tasks.

## 1. Install

Rush ships as an unsigned **portable zip** (`scripts/package.ps1` builds it too):

1. Download `rush-ide-<version>-windows-x64.zip`.
2. Verify it: `Get-FileHash .\rush-ide-<version>-windows-x64.zip -Algorithm SHA256`
   and compare with the published `.sha256`.
3. Extract it anywhere and run `rush.exe`. It starts `rushd.exe` (the agent
   daemon) from the same folder.

There is no installer requirement and no admin rights. Windows SmartScreen will
warn on first run because the build is unsigned — that is expected.

To update later, `scripts/update.ps1 -Repo owner/name -Version x.y.z` downloads a
release, verifies its SHA-256, and replaces `rush.exe`/`rushd.exe`.

## 2. Connect a model provider

On first run the chat says **Connect a model provider**. Click it (or use the
composer's model picker → **+**) to open **Integrations**, choose a service
(OpenRouter, OpenAI, Anthropic, Ollama, …), and paste its **API key**. The key is
stored locally in Rush's `config.json` and sent only to that provider; existing
configurations that use an environment variable (`api_key_env`) keep working.
After connecting, Rush fetches the provider's models and opens **Manage models**,
where you can toggle which ones appear in the picker. Each row also shows the
model's context window, input/output modalities and capabilities (tools,
reasoning), fetched from OpenRouter's public catalogue where available and
estimated otherwise.

Then pick a model in the composer (the model name, bottom-left) and choose an
effort level (Low/Medium/High) if you like.

## 3. Open a project

- Home → **New project** opens a native folder picker; name the project.
- Or the explorer's **Open folder…**, or drop a folder on the window.
- Or **Ctrl+P → "Open sample project"** to open the bundled `examples/sample-project`
  (a tiny Rust crate with an intentional bug and TODOs to try the agent on).

With a file open the layout is **chat (left) · editor (centre) · explorer
(right)**. The top-bar toggle collapses the chat panel; **Ctrl+P** reaches
everything else.

## 4. Work with the agent

Type a request in the composer (bottom) and press **Ctrl+Enter** (or the send
button). The agent plans (a **Plan** card appears at the top of the transcript),
reads files, edits them, and reports back. While it runs you can press **Esc** to
stop it (`working · 12s · esc to interrupt`).

- **Attach context**: the composer's **+** attaches the active file to the next
  message.
- **Mention a file or symbol**: type **`@`** in the composer to pick a project
  file (`@src/theme.rs`) or a symbol (`@src/theme.rs#apply`) from a list. The
  agent treats a leading `@` as an exact thing to inspect.
- **Review changes**: **Ctrl+Alt+R** shows a diff of everything the turn touched,
  with per-hunk accept/reject and per-file revert. **Revert all** (or the palette's
  *Revert agent changes*) restores every edited file to its pre-turn state.
- **Autonomy modes** cycle with **Shift+Tab**: **Plan** (read-only), **Ask**
  (prompt before edits — the default), **Auto** (apply everything).

### Approvals

In Ask mode a dialog appears before a mutating tool runs:

- **Approve** / **Deny** this call.
- **Always allow this tool** — never prompt for that tool again (stored in
  `allowed_tools`).

The agent's file tools are **sandboxed to the workspace root** and refuse
`.git/` and `.env*` paths.

## 5. Editing

Rush has its own multi-cursor editor (not a wrapped `TextEdit`). Useful keys:

| Key | Action |
|---|---|
| Ctrl+S / Ctrl+W | Save / close the active file |
| Ctrl+P | Command palette (commands **and files**) |
| Ctrl+F / Ctrl+H | Find / replace in file |
| Ctrl+` | Toggle the terminal |
| F12 / Ctrl+F12 / Shift+F12 | Definition / type def / references |
| Ctrl+T | Workspace symbols |
| Ctrl+. | Code actions / quick fix |
| Ctrl+Space | Completion |
| F2 / Shift+Alt+F | Rename / format |
| Ctrl+Alt+Down / Up | Add cursor below / above |

Rebind Save/Close/Palette/Find/Send/Terminal in **Settings → Controls**. The
Settings nav also has a search box.

## 6. Language servers

Rush drives rust-analyzer, typescript-language-server, pyright and gopls by
default. Edit **Settings → Languages** to enable/disable, change the command or
args, add a server, or reload. Diagnostics appear in the **Problems** tab and as
gutter dots; a crashed server restarts automatically.

## 7. MCP servers

Add Model Context Protocol servers (stdio or HTTP) in the **Extensions** section
of Settings. Small servers inject all their tools; larger ones go behind
`search_mcp_tools`/`describe_mcp_tool`/`call_mcp_tool` so they don't flood the
prompt.

## 8. Sessions, projects and settings

- Chat sessions persist in an append-only log under the config dir; Home lists and
  searches them (title **and message text**).
- Export a chat from the palette: **Export session (markdown)** / **(JSON)**.
- Per-project settings live in `<project>/.rush/settings.json` (`default_mode`,
  `input_budget_tokens`, `extra_roots`).
- Palette → **Export config** / **Import config** moves your whole configuration.

## 9. When something goes wrong

- **Logs**: palette → **Show logs** shows the recent tracing output.
- **Crash dumps**: a panic writes `<config>/crashes/crash-<ts>.log`.
- **Unsaved work**: dirty buffers are backed up every couple of seconds; if Rush
  exits uncleanly, the next launch offers **Restore / Discard**.
- **Config dir**: `%APPDATA%\rushide\rush-ide` (`RUSH_CONFIG_DIR` overrides it).

## 10. Command-line

```
rush.exe            # open the window
rush.exe --version  # print the version
```
