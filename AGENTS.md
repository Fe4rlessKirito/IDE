# AGENTS.md

Working notes for any agent (human or model) editing **Rush IDE**. This file is a
**living document**: update it as part of every change — it is where ideas,
"what's next", open questions, and **rejected ideas** live so we don't relitigate
them. If a change alters a decision below, edit the relevant section in the same
commit.

Last updated: 2026-12-18.

---

## 1. What we're building

A fast, native, **Windows-first** coding IDE in Rust with its **own rope editor
core**, a GUI-first shell (eframe/egui on wgpu), and a **balanced AI-agent +
editor** surface. No accounts: the product just connects the user's own
providers, MCP servers and skills.

Definition of done: **"v1.0.0 released"** (was "solid v0.1, gaps documented"). The
remainder is polish on the 1.x line.

## 2. Hard constraints (do not violate)

- **Made in Rust.** Windows first; own rope-based editing core; GUI first.
- **Claude-like *style* only**: warm dark palette, serif display face, centered
  composer, hand-drawn vector icons. **No brand or logo of any kind.**
- Icons are hand-authored on a **24×24 grid**, rasterized on a **≥128px canvas**
  and box-downsampled. They must **not look oversized**. Shared stroke is
  **1.5 units** (thinner than the Lucide 2.0 default) — see `icons.rs`.
- **Errors** appear as a dismissible **error pill bottom-left**. **Success**
  messages use the same bottom-left pill with a sage check (connect, save,
  export/import, revert); other info stays silent (no toasts).
- **Dialogs are sticky**: clicking the dimmed backdrop does **not** dismiss a
  dialog (only its X/buttons, or Esc). Dragging the backdrop moves the OS window
  — the scrim covers the borderless title bar, so this is how the window is
  dragged while a dialog is open.
- **Anything circled/boxed in yellow in a user screenshot is a problem → delete
  it.**
- Boxes/windows are **readable, not movable**. Dropdowns get a mild scrim;
  dialogs get a full scrim.
- **No logo/brand cluster; no right-side text buttons.** The top bar is exactly:
  home · chat tabs · classic 3 window buttons. **No footer/status bar.** (The
  tools-panel toggle lives in the tools panel header; the chat-panel toggle
  lives in the Agent header — see below.)
- **Three panes while editing.** With a file open the layout is **chat (left) ·
  editor (centre) · tools (right)**. The **chat-panel toggle sits in the Agent
  header** (the `ChatPanel` icon where the "Agent" label was, only while a file
  is open); hiding the panel leaves a slim collapsed rail on the left with the
  same toggle. With no file open the agent chat is the centre surface. The
  right side panel is **per-chat** and **must not stay open on Home**.
- The AI may drive the extras tabs but **must never steal focus**.
- Text is **not selectable on controls** (globally); the **agent conversation and
  the read-only text preview tab** are the exceptions.

## 3. Commands

```powershell
cargo run -p ide-gui                       # open the window
cargo fmt --all                            # always before building
cargo build --release -p ide-gui           # fast UI iteration build
cargo test --workspace                     # 36 suites; must stay green
cargo check --workspace                    # type-check everything

rush-demo.bat                              # launch the release build with RUSH_DEMO_FULL
                                           # (throwaway config dir); `rush-demo.bat memory`
                                           # picks one demo instead of the full tour

powershell -ExecutionPolicy Bypass -File scripts/look-shot.ps1   # all visual shots (~2 min)
powershell -ExecutionPolicy Bypass -File scripts/look-shot.ps1 -List           # shot names + groups
powershell -ExecutionPolicy Bypass -File scripts/look-shot.ps1 -Only images    # just one group
powershell -ExecutionPolicy Bypass -File scripts/look-shot.ps1 -Only shot-manage,shot.png
cargo run -p ide-desktop --example desktop_smoke -- list # desktop-control smoke helper (docs/DESKTOP.md)
powershell -ExecutionPolicy Bypass -File scripts/check-perf.ps1  # editor perf gate
powershell -ExecutionPolicy Bypass -File scripts/check-gates.ps1 # startup/memory gates
powershell -ExecutionPolicy Bypass -File scripts/soak.ps1        # stability soak (30 min)
powershell -ExecutionPolicy Bypass -File scripts/package.ps1   # dist/ zip
powershell -ExecutionPolicy Bypass -File scripts/release.ps1 -Bump patch   # bump+build+package+tag+push+publish
```

CI: `.github/workflows/ci.yml` (windows-latest) runs **clippy** (`-D warnings`),
builds all targets, runs `cargo test --workspace`, then the perf gate. The
toolchain is **pinned** in `rust-toolchain.toml` (`1.100.0`) and the workflow
installs the same tag, so an upstream stable release can't turn `main` red by
itself; bump both together (then `cargo fmt --all`, clippy, tests).

Screenshots land in **`testing-images/`** at the repo root (`shot.png`,
`shot-home.png`, `shot-wide.png`, `shot-tabs.png`, `shot-icons.png`,
`crop-*.png`, …) and are gitignored (only `testing-images/README.md` is
committed). Env flags that drive the harness: `RUSH_DEMO`, `RUSH_DEMO_REVIEW`,
`RUSH_DEMO_TERM`, `RUSH_DEMO_DIFF`, `RUSH_DEMO_BROWSER`, `RUSH_DEMO_SEARCH`, `RUSH_DEMO_MODEL`, `RUSH_DEMO_ERROR`,
`RUSH_DEMO_RETRY` (retry chip after a failed turn),
`RUSH_DEMO_MENTION` (composer `@` mention popup; pair with `RUSH_DEMO_FULL`),
`RUSH_DEMO_ICONS`, `RUSH_DEMO_HOME`, `RUSH_DEMO_TABS`, `RUSH_DEMO_MANYTABS`
(tab-overflow stress test), `RUSH_DEMO_CLOSED` (panel-collapsed state),
`RUSH_DEMO_EFFORT` (reasoning picker open), `RUSH_DEMO_SETTINGS` (Settings open;
`RUSH_SETTINGS_SECTION=general|appearance|controls|extensions|skills|about`
picks the pane; `RUSH_SETTINGS_QUERY=<text>` seeds the settings search box),
`RUSH_DEMO_INTEGRATIONS` (Integrations list), `RUSH_DEMO_CONNECT` (integration
connect sub-view), `RUSH_DEMO_MODELS` (Manage models), `RUSH_DEMO_PLAN` (task
plan card), `RUSH_DEMO_NEWPROJECT` (new-project naming dialog), `RUSH_DEMO_PROBLEMS`
(Problems tab with sample diagnostics), `RUSH_DEMO_OUTLINE` (Outline tab with
sample symbols), `RUSH_DEMO_MINIMAP` (editor with a minimap + sample
diagnostics), `RUSH_DEMO_MEMORY` (Memory tab seeded with a temp project/app
vault), `RUSH_DEMO_FILES` (repo root as the project, a nested file open, so
the explorer tree shows expanded folders), `RUSH_DEMO_SEND` (send a turn at
startup, for headless agent-path checks), `RUSH_DEMO_UNSAVED` (a file with
unsaved edits + the close-confirmation dialog), `RUSH_DEMO_FIND` (the find bar
with a query and highlighted matches), `RUSH_DEMO_ATTACH` (an attached-file chip
in the composer), `RUSH_DEMO_READER` (a read-only text preview tab in the right
panel), `RUSH_DEMO_EDITDIFF` (a per-edit changed-lines diff tab),
`RUSH_DEMO_IMAGE` / `RUSH_DEMO_IMAGE_PREVIEW` / `RUSH_DEMO_IMAGE_SENT` (an
attached image, its full-screen preview, and a sent turn with an image),
`RUSH_DEMO_SUCCESS` (success pill),
`RUSH_DEMO_FOCUS_COMPOSER` (focused composer, no outline), `RUSH_DEMO_LARGE` (a synthetic >2M-char file in large-file
mode), `RUSH_DEMO_MULTIROOT` (an extra workspace root in the explorer),
`RUSH_DEMO_PALETTE` + `RUSH_PALETTE_QUERY` (palette open with a query),
`RUSH_DEMO_LOGS` (the logs modal), `RUSH_DEMO_CONTEXT` (the context-budget modal),
`RUSH_DEMO_FULL` (one flag that seeds a real fake project on disk + Home
projects/sessions + a rich transcript + a project memory vault + an open file +
the Review panel, so every surface has content), `RUSH_DEMO_AGENT_SETUP` (the agent setup
wizard; `RUSH_SETUP_STEP=0|1|2` picks a page and `RUSH_SETUP_TOOLS=1` opens the
tool list), `RUSH_HIGH_CONTRAST` (high-contrast chrome),
`RUSH_TEXT_SCALE=<n>` (UI zoom), `RUSH_DEMO_IGNORE` + `RUSH_IGNORE=<name>` (seed a
project ignore rule), `RUSH_DEMO_TYPING=type|scroll` (per-frame latency harness),
`RUSH_DEMO_GOTO=<line>` (jump the caret), `RUSH_DEMO_SAMPLE` (open the bundled
sample project). The custom multi-cursor editor is the only editor. Agent turns
run in the `rushd` daemon
over the pipe **by default**; `RUSH_DAEMON=0` forces in-process (and any
`RUSH_DEMO*` flag keeps the demo harness in-process). `RUSH_CONFIG_DIR`
redirects the config dir (the harness uses a temp one).

## 4. The loop we work in

1. Kill any running `rush` (Windows exe lock) → `Get-Process rush | Stop-Process`.
2. Edit → `cargo fmt --all` → build.
3. Run `scripts/look-shot.ps1` (use `-Only <group>` for the screens you touched)
   and **actually look at the shots**; crop/zoom with `System.Drawing` when a
   seam or radius is in question.
4. `cargo test --workspace` stays green.
5. Update `CHANGELOG.md` (Unreleased → Changed) **and this file**.
6. Commit (`git -c core.autocrlf=false commit`) and push `main`.

**During development, don't block on `check-gates.ps1`/`check-perf.ps1`.** They
are release-time gates: run them when a change touches startup, memory, or editor
latency, and expect warm-start to miss under heavy background CPU (games,
recorders). A red startup number on a loaded machine is not a code regression —
CI's perf gate is the authoritative check.

## 5. Current UI decisions (living)

- **GUI module layout** (see `docs/ARCHITECTURE.md`): `crates/ide-gui/src/app/`
  is a directory. `app/mod.rs` is the **state root** (RushApp + shared types,
  constants, glob imports); implementation is split into `boot`, `update`,
  `agent`, `projects`, `sessions`, `files`, `lsp`, `git`, `review`, `home`,
  `chat`, `composer`, `panels`, `extras`, `settings`, `setup`, `modals`,
  `integrations`, `palette`, `demo`, `toast`, plus helper modules `format`,
  `keys`, `text`, `images`, `fs`, `terminal_style`, `transcript`, `widgets` and
  `tests`. Child modules use `super::*`; moved methods are `pub(super)`. Keep
  files under ~1,200 lines when adding code. The same pass split
  `ide-agent/tools` (files/search/task/memory), `ide-agent/symbols` (per
  language), `ide-agent/memory` (parse/vault/search/prompt), `ide-core/config`
  (lsp/models/project) and the custom editor (state/view); see
  `docs/ARCHITECTURE.md` for the maps.
- **Chat-first layout.** The agent conversation is the centre column (max 880px).
  The top strip is **one tab per *open* chat** plus a bare `+` for a new chat.
  `open_chats: Vec<SessionId>` drives it: a session gets a tab when it is opened
  (new chat, resume, or clicking it on Home). The strip is **global**: tabs stay
  put when the user switches projects on Home, and `find_session_in_cache`
  resolves a tab's session across every project's cache (clicking a foreign tab
  runs `resume_session`, which switches the active project). Each tab switches
  on click and has an **✕ to close**; closing only removes the tab (the chat
  stays on Home).
  Tabs can be **dragged to reorder** them (drop on another tab); closing the
  active tab moves to a neighbour, and closing the last one returns
  Home. Tab ids are per `SessionId`, so duplicate titles ("New session") no
  longer break switching. `ensure_open_chat` caps the strip at 8 tabs. The strip
  is in-memory (not persisted): a fresh launch opens just the resumed session.
- **Three-pane editing layout.** With a file open: `chat_side_panel` (a left
  `SidePanel::left("agent-chat")` running `agent_body`) · the editor in the
  central card · `extra_panel` on the right. `main_panel` shows the editor
  whenever `active_file.is_some()` (after settings/home). The left panel is
  gated on `show_chat_panel` (app-level, default on); the **Agent-header
  `ChatPanel` toggle** (a custom icon — left sidebar + left chevron, not the
  chat bubble) flips it, and when hidden a slim **collapsed rail** on the left
  shows the same toggle to reopen it. `+` / "New session" turn it back on.
  Widths: `chat_panel_width` (left, ~340) and `panel_open_width` (right, ~380);
  both resizable **by dragging their inner edge** and are otherwise pinned
  (`exact_width`): egui's own content-rect inference used to feed a wide child
  (long path/diff/toolbar) back into the panel width, growing the panel on every
  repaint. Hover or repainting cannot change the width. Opening a file **never force-opens the right panel**; it only
  reveals the path in the explorer if the panel is already open. With no file
  open the chat takes the centre. The old
  `SidebarTab::Editor` tools tab is gone.
- **File explorer is a folder tree** (`files_pane` + `file_tree`) in the right
  panel: folders expand/collapse (state in `ChatWorkspace::expanded_dirs`,
  `ChevronDown`/`ChevronRight`), dirs list before files and both are sorted;
  clicking a file opens it in the centre and `reveal_path` expands its ancestors.
  `IGNORED_DIRS` are skipped; the active file row is highlighted. Each file row
  uses `Icon::for_file`, which now covers the common languages (Java, Kotlin, C#,
  PHP, Swift, Lua, Perl, R, Scala, Dart, Elixir, Erlang, Haskell, Clojure, F#,
  Zig, assembly, Julia, Solidity, Groovy, Vue, Svelte, Astro), data/config
  (JSON, YAML, XML, TOML/INI, SQL, databases, notebooks), build/ops (Docker,
  Make, Git, Terraform, Nix, env), and kinds (archives, PDF, audio, video, fonts,
  diffs, LaTeX, keys, binaries, images) plus the original JS/TS, Rust, Python,
  C/C++, Go, Ruby, Markdown, shell, CSV, log, text and lock glyphs; well-known
  extensionless names (`Dockerfile`, `Makefile`, `.gitignore`, `.env`, `go.mod`,
  lock files, `LICENSE`, …) resolve too. Anything else falls back to the plain
  page. **Open folder…** launches the native picker and
  switches to the chosen folder (no inline path box).
  **Ignore rules**: `ProjectSettings::ignore` (from `<root>/.rush/settings.json`)
  hides names too — `is_ignored` (exact, case-insensitive, or `*suffix`); the
  palette's "Ignore the active file" / "…file's folder" append and persist a rule.
  **Multi-root**: `ProjectSettings::extra_roots` (from `<root>/.rush/settings.json`)
  are rendered first, each with a folder-name header, then the project root; the
  palette's "Add folder to workspace" appends one.
- **Per-project settings**: `<root>/.rush/settings.json` (`ide_core::config::
  ProjectSettings`) overrides `default_mode` and `input_budget_tokens` for that
  project (global `UiPrefs` otherwise) and holds `extra_roots`. Loaded in
  `open_project`; the budget is sent to the daemon via `agent_start`.
  `Config::sanitize_projects()` runs in `Core::boot`/`boot_thin` and drops
  `rushd-project-…` test projects plus **any** temp-rooted scratch/demo project
  that is gone or under a `rush-demo` root (the demo names its temp workspace
  "Aurora", so a name-only check let repeated `RUSH_DEMO_FULL` runs fill Home
  with duplicate "Aurora" rows), plus the demo's fake `C:/demo/…` rail entries.
  `remember_project` compares paths via `project_path_key` (case-insensitive,
  separator-normalised, `\\?\`-stripped on Windows), so the same folder opened as
  `C:\Repo`, `c:/repo` or with a trailing slash reuses one row. `RUSH_DEMO_FULL`
  uses a **stable** `%TEMP%\rush-demo-full` root so repeat demo runs don't add a
  project per PID.
- **Restore open files**: `UiPrefs::open_files` / `active_file` mirror the editor's
  open files whenever that set changes (`persist_open_files` in `open_file` /
  `do_close_file`); `restore_open_files` reopens them at launch (existing text
  files, capped at 20) and re-focuses the active one. Skipped under `RUSH_DEMO*`.
  Each file's editor scroll is remembered too (`UiPrefs::file_scroll`, keyed by
  `path_key`): `flush_scroll` runs on file close and on quit/close, and the saved
  offset seeds the `EditorState` on first open. Home's Projects rail is ordered by
  `last_opened_ms` (`sort_recent`).
- **Extras panel** = right-hand side panel with **browser-style tabs**
  (`ToolTab { kind, title, path, diff }`). Each tab has an icon, a name, and an
  `✕`. Two extra kinds are opened from agent-chat tool rows: **Reader** (a
  read-only, wrapped, selectable text preview of a non-code file, capped at
  200k chars) and **EditDiff** (the changed lines of one successful
  `write_file`/`replace_in_file` call, rendered with the shared unified diff
  helper). The bare
  `+` **opens a blank tab**; that blank tab's canvas *is* the options page -
  **Diff · Browser · Terminal · Explorer**. Choosing one turns the blank tab into
  that tool; **Explorer** shows the file tree and brings the editor forward in
  the centre. Problems and Outline are still reachable from the palette. A chat
  no longer starts on Explorer. **Ctrl+Alt+R / B / T / E** open Diff, Browser,
  Terminal and Explorer.
- **Diff tab** shows the agent's changes live from the `ChangeLedger` (rebuilt as
  the ledger grows, before the turn's review modal), plus the git branch, remote
  and a GitHub button. The first GitHub action asks once for permission
  (`UiPrefs::github_consent` / `github_consent_denied`, also a Settings → General
  toggle). With consent it uses the signed-in `gh` CLI (`gh api user` for
  identity, `gh repo view --web` to open the repo); without consent the GitHub
  button just opens the public web page. Local git status/diff is unchanged.
- **Browser tab is a chrome-less WebView2 page with a slim hotbar** (`wry`
  child HWND in `app/browser.rs`, Windows): Rush draws no page chrome (no tabs,
  no heading row). Above the page sits a **horizontally centred** hotbar —
  **Back / Forward / Reload** icon buttons plus a rounded **address bar**
  (globe + live URL, Enter navigates, non-URL input maps to Google search via
  `browser_target`) — laid out with equal 16px side margins (the bar's width
  accounts for the row's icons, gaps and frame padding). A **global hairline**
  runs under the tool-tab strip for **every** side-panel tab (`extra_panel`),
  and a second one sits between the hotbar and the page — drawn *before* the
  gap below it, since the native view (always above egui) would otherwise
  cover a line painted on its top edge. The native view fills the remaining
  content rect **edge to edge** and is created lazily on the first navigation;
  opening the tab auto-loads Google (`BROWSER_HOME`). The view is hidden
  whenever the tab/panel is not the visible surface or a modal/palette/image
  preview covers the UI, and its bounds are pushed to the native window
  **only when the rect changes** (a per-frame `set_bounds` made the view flash
  on every mouse move).
- **Terminal tab** spawns PowerShell through a PTY without probing it first (the
  old `powershell -Command exit` probe blocked the UI), polls output at ~20 fps,
  and focuses its own widget on click (auto-focus when opened), so typing works
  and output appears without mouse movement. **Ctrl+Alt+T** / Ctrl+` toggle it.
- **Panels are rounded, flat cards** on the app background: top bar (`PANEL`),
  extras panel (`PANEL`), composer (`PANEL_ALT`). All hairline separators are
  gone (`.show_separator_line(false)` on the panels; no divider by home; no
  composer outline).
- **One main surface card.** The entire chat area is a single rounded, flat
  `PANEL` card covering the whole background region (inset 8px, radius 12),
  matching the top bar and tools panel. A `PANEL`-filled composer tray is pinned
  to its bottom (the same colour, so it reads as the card continuing) and the
  transcript scrolls **behind** it, with bottom padding so the last message
  clears it. The composer itself is `PANEL_ALT` on top. Same card + tray on the
  welcome screen. The agent header ("Agent" label + a `working` pill only while a
  turn runs; the idle pill is gone) lives inside the card.
- **The transcript has no message cards.** Messages float directly on the panel.
  There are **no role labels/avatars**: a user turn is a **right-aligned** bubble
  with a soft `PANEL_ALT` highlight, an assistant turn is plain and left-aligned.
  An assistant turn renders, in order: a collapsible **`Thought <t>s`** block
  (the model's reasoning, `MessageMeta::reasoning`), the Markdown text, one
  **`Used N  Read, Edit`** collapsible grouping that step's tool calls (each row:
  icon, verb, target, and `+A -R` for `write_file`/`replace_in_file` — only when
  the edit succeeded, and scaling with the occurrence count for an `all: true`
  replace; result on hover), and a **`model · time · tok/s`** footer. A file
  tool's **target is clickable** (project-relative): `read_file`/`read_symbol`
  opens code (`is_code_path`) in the centre editor and readable non-code text in
  a right-panel Reader tab (binaries report an error); a successful edit target
  opens the file in the editor **and** opens an EditDiff tab for that call's
  changed lines (`replace_in_file` uses its old/new input; `write_file` takes
  its before-state from the change ledger when available). Explorer clicks are
  unchanged — they always open the editor.
  The footer appears **only on the turn's final assistant message** — the
  intermediate steps of the tool loop stay clean. Both the
  `Message` and the assistant step carry `MessageMeta` (model, reasoning,
  `elapsed_ms`, `output_tokens`) so the footer persists in the saved session.
  Both collapsibles (`Thought`, `Used`) use `collapsible_row`, which puts the
  **disclosure caret just after the label text** (egui's default is a left icon).
  The live block shows a **live `tok/s`** estimate under the streaming text.
- **Extras panel card fills the full window height.**
- **Rounded window.** The borderless window is rounded on Windows 11 via DWM
  (`DWMWA_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND`, set once in `RushApp::new`
  using the HWND from `cc.window_handle()`). DWM draws smooth corners and shows
  the desktop through; a maximized/fullscreen window is square automatically.
  The content itself stays square and is clipped by DWM.
- **Clean composer row**: attach `+`, then borderless model and effort labels —
  no scope label, no chevrons, no sliders icon, no filled chips/boxes, and no
  placeholder text. The `+` attaches the **active file**'s contents to the next
  message (a removable chip above the field; the file is wrapped in an
  `<attachment name="…">` block in the user turn, capped at 24k chars); with no
  active file it opens a file picker to attach a text file instead. Attachments
  are a **256×256 horizontal gallery strip** that scrolls (drag or wheel) instead
  of wrapping; hover lifts a tile and reveals a large-hit ✕. Text tiles show an
  icon plus a short contents snippet, their name only while hovered (an immediate
  floating label), and click to open the source file in the right-panel Reader.
  The `Image` button attaches a PNG/JPEG as a real image block (aspect-correct
  thumbnail in its tile; no filename; clicking opens a preview that starts small
  and eases out to full size). The
  preview supports **wheel zoom** (0.5×–8×, around the pointer), **drag to pan**,
  **double-click to reset**, and fixed screen-pinned ✕/Copy controls; a click
  anywhere outside the image/controls (or Esc/the ✕) closes it. Pasting a bitmap
  into the focused composer attaches it too. Sent images render as clickable
  thumbnails in the transcript (decoded cache keyed by bytes). Images and text
  can share one turn, and queued messages keep their blocks. Image tokens use a
  fixed ~1k estimate. Attach is file/image only for now (selection later).
- **Composer `@` mentions** (`mention_at` / `mention_results` / `mention_menu`):
  typing `@` in the composer opens a floating list of matching **project files**
  (`find_files`) then **symbols** (a lazily built `ide_agent::symbols::SymbolIndex`
  for the active project). Arrow keys move the highlight, **Enter/Tab** insert,
  **Esc** closes; the chosen row replaces the token with `@path` / `@path#Symbol`
  plus a trailing space and the caret is moved past it (`apply_mention`).
  Keyboard runs **before** the `TextEdit` so Enter doesn't insert a newline. The
  system prompt explains that a leading `@` names an exact file/symbol to inspect,
  so mentions give precise context **without attaching whole files**.
  `RUSH_DEMO_MENTION` seeds the popup (with `RUSH_DEMO_FULL`).
  Everything shares one font/size (14px); model and effort are
  the same muted colour and sit close together, gaining a soft background on hover
  (and while open) as the click affordance. The row is a fixed-height centred
  layout so the `+` sits level with the labels. The effort control opens a
  compact Low/Medium/High list (no header or descriptions) next to the composer;
  the model picker is centred in the window. The autonomy mode has **no visible
  control** (it still exists internally and `Shift+Tab` cycles it).
- **Empty-state onboarding**: with no usable provider key
  (`Core::probe_credentials(..).api_key` is `None`) the empty chat shows a
  "Connect a model provider" CTA that calls `open_integrations_for`; otherwise it
  shows the prompt starters (`render_empty_state` → `EmptyChoice`).
- **Tab strip**: one horizontally scrolling row. Tabs never widen the panel or
  wrap and flow **left-to-right from the panel edge**; the `+` sits right after
  the last tab and scrolls with it. The panel toggle stays pinned to the far
  right. Tabs, the `+` and the toggle are **vertically centred on one line**:
  the toggle matches the tab pill's rect (tracked from the last frame —
  `tool_pill_top` / `tool_strip_height`) inside a `Min` cross-aligned child,
  and the space above/below the strip is balanced so the gaps to the card edge
  and to the hairline below are equal. Closing the last tab closes the panel;
  a persistent toggle under the top bar (right edge) reopens it.
- **Font**: prefers `SegUIVar.ttf` (Windows 11) then `segoeui.ttf`. Custom UI,
  mono and serif faces are installed and egui's default **emoji fonts are dropped**
  (`install_fonts`) to hold the idle-memory gate; rare emoji fall back to the UI
  face.
- **Wording — no accounts**: the app has no accounts/sign-in. Provider
  credentials are always called **API keys**, never "accounts", in user-facing
  copy. "Manage models" opens Settings to add a key when a provider has none
  rather than showing an error.
- **Integrations & model visibility**: the model picker's `+` and Settings'
  **Manage integrations** button open the **Integrations** list — a searchable
  modal of services grouped **Connected / Popular / Services**, with a single
  **API key** field (masked). The key is stored inline in the local config (or
  read from an `api_key_env` for existing configs), then Rush **fetches all of
  its models and opens Manage models**. Manage models groups **by connected
  provider first** ("OpenCode", "Anthropic", …), with the **model vendor**
  (Anthropic, OpenAI, xAI, Google — e.g. an OpenRouter `anthropic/claude…` row)
  as a small label inside; each row has an on/off switch that persists a
  `provider/model` key in `Config::hidden_models`, and hidden models never
  appear in the normal selector. It proactively fetches model lists for all
  connected providers.
- **Model metadata**: opening Manage models (or connecting) also fetches the
  public **OpenRouter catalogue** (`/api/v1/models`, no key needed) for context
  windows, input/output modalities, `tools`/`reasoning` support and max output,
  plus **pricing** (`ModelMeta::prompt_price` / `completion_price`, USD per token).
  Entries are cached in `Config::model_meta` under `openrouter/<id>` and
  `model/<normalized>`; direct providers match by normalized model name for
  modalities/capabilities, while a model's **context window** only comes from an
  exact `provider/model` entry (an aggregator's limit may not apply to the direct
  API). Without data, family estimates apply (Claude 200k, Gemini 1M, Grok
  131k, most open models 128k). Each Manage-models row shows
  `context · in … · out … · tools · reasoning`; hovering adds max output and the
  full modality list. Modal dialogs are 12% wider (capped to the screen), the
  two list dialogs have a minimum height, and visibility switches animate.
- **Task plans**: the agent maintains a plan with the `todo_write` tool (full
  list each call; statuses pending / in_progress / completed; optional
  `active_form`). `ide-agent::plan` owns the types and parsing; the GUI shows a
  **collapsed plan strip above the composer** (`plan_strip`) — `Plan  done/total ·
  <running step>` on a `PANEL_ALT` pill — that is part of the composer tray, so
  the tray height (and thus the transcript's bottom padding) grows with it and
  recent history stays reachable. Clicking it expands a **floating plan popup**
  (`plan_popup`, anchored above the strip like the model picker) with the full
  list (struck-through completed steps, accented running step). `todo_write` is
  never listed as a tool row. The plan is per chat and rebuilt from history on
  resume.
- **Sub-agents**: the `task` tool runs a nested `Agent` (fresh history, ≤12
  steps, same root/approval gate/ledger/mode). `Core::agent` clones the base
  tool registry, registers `TaskTool` for the top level only, hands the *base*
  registry to sub-agents so they cannot recurse, and marks `task` `Allow`.
  `ide-agent::TaskTool`.
- **Crash-safe backups**: `crates/ide-gui/src/backup.rs` mirrors each dirty buffer
  (every ~2 s) to `<config>/backups/<hash>.json` (`Backup { path, text }`). On
  startup `backup::scan` feeds `pending_restore` and `restore_window` offers
  **Restore / Discard / Cancel**; backups are removed on save, close, and
  quit-discard. This is the safety net for a crash or force-quit with unsaved
  edits (the save/discard prompt only covers a normal close). Separately, a panic
  hook (`crash.rs`) writes `<config>/crashes/crash-<ts>.log`.
- **Packaging**: `scripts/package.ps1` builds the workspace and writes
  `dist/rush-ide-<version>/` (rush.exe, rushd.exe, docs, `SHA256SUMS.txt`) plus a
  `.zip` containing the `rush-ide-<version>/` folder (not a flat archive — the
  updater relies on that top level) and a `.zip.sha256`. The portable zip +
  checksums is the supported distribution. Binaries ship **unsigned** — code
  signing was removed (see §8). `scripts/update.ps1 -Repo owner/name -Version
  x.y.z` downloads a release, verifies its SHA-256, and replaces
  `rush.exe`/`rushd.exe` (`-DryRun` verifies only); `-BaseUrl` targets a mirror /
  local fixture. A **v0.1.0 release is published** at
  `github.com/Fe4rlessKirito/IDE/releases/tag/v0.1.0`, and the `-Repo` path is
  verified end-to-end; `scripts/update-selftest.ps1` re-runs the whole flow
  (checksum, replacement, tamper rejection, v0.1.0→0.1.1 upgrade) offline.
  `installer/rush.nsi` is a per-user NSIS installer built when `makensis.exe` is
  present. See `docs/PACKAGING.md`.
- **`rushd` daemon (`ide-server`)**: `transport` is newline-delimited JSON-RPC
  over a Windows named pipe (`DEFAULT_PIPE = \\.\pipe\rushd`): `Request { id,
  method, params }`, `Response { id, result, error }`, `windows::Server::accept`
  + `serve`/`serve_one`, and a retrying `windows::Client::connect` + `call`.
  `serve`/`serve_one` take an **async handler** (`FnMut(Request) -> Future`), so
  long-running daemon methods can await.
  The server creates the pipe with **`reject_remote_clients(true)`** so only this
  machine can connect.
  `proto` is the typed method layer: `dispatch(&mut Core, Request) -> Response`
  handles `ping`, `config`, `providers`, `skills`, `tool_count`, `projects`,
  `open_project`, `sessions`, `create_session`, `session`, `save_session`,
  `save_messages`, `set_config` (errors become `Response::error`). `set_config`
  replaces the daemon's config via `Core::apply_config` (rebuild providers +
  skills) and persists it, so a client's config edits reach the daemon.
  `Daemon::dispatch_async` also handles `models`, `probe` and `account_status`
  (list models / test connectivity server-side / per-account health, all of which
  await the network); the `rushd` bin holds the daemon behind a
  **`tokio::sync::Mutex`** so its handler can await. `probe` returns a human
  status string and never sends the API key back. **In daemon mode the GUI has no
  provider fallback for these reads** — they go only over the pipe; the in-process
  provider client is used only when the daemon is disabled (`RUSH_DAEMON=0` / the
  demo harness). In daemon mode the GUI boots a **thin core** (`Core::boot_thin`:
  config + skills, no provider runtimes) and builds them (`reload_providers`) only
  if it must fall back to in-process turns; the onboarding key check uses
  `Core::provider_has_key` (config/env).
  `Daemon` owns a `Core` plus
  a `turns::TurnManager` and adds the turn protocol: `agent_start` (spawns
  `Core::agent(..).run` on the runtime with the requested mode, tags the turn with
  its project/session, and returns at once; it **refuses a second turn while one
  is running**), `agent_status` (returns `{ active, project_id, session_id,
  input }` so a reconnecting client can restore the chat), `agent_poll(since)`
  (returns `{ events, seq, done, messages, approval }` — **events from the
  client's cursor to the end of an append-only journal**, so a late client replays
  the whole turn from `0`; `messages` is the grown history, present once on the
  poll that reports done), `agent_approve` (answers a pending Ask-mode prompt) and
  `agent_stop`. The turn manager owns the approval channel and the journal. This
  is what makes **reattach** work: a turn keeps running in `rushd` after the GUI
  dies, and a new GUI attaches to it.
  `AgentEvent` is `Serialize`/`Deserialize`. `CoreClient` is the typed pipe
  client. The `rushd`
  bin boots one `Daemon` behind an `Arc<Mutex>` and serves each client on its own
  task (requests serialize on the mutex), so several connections can be open at
  once. Tested with a pipe round-trip, an end-to-end `CoreClient`↔`Daemon` test,
  turn-control polling, an approval round-trip, and journal replay for a late
  client (`#[cfg(all(test, windows))]`). The transport is **fuzzed**: a stream of
  500 randomised requests (odd/unicode method names, 8 KB nested params) over one
  pipe asserts each response echoes its id in order (no framing desync), and a
  malformed line is rejected without poisoning a later connection.
  With the daemon enabled the GUI runs turns through it (`start_turn_daemon`
  spawns a thread that drives `CoreClient` and forwards events to the same `UiMsg`
  channel; approvals surface as `UiMsg::Approval` and the decision goes back as
  `agent_approve`) and keeps a persistent `daemon_client` connection for session
  persistence (`project_sessions`/`new_session`/`persist_messages` route to it,
  else fall back to the in-process `Core`). `connect_or_spawn_daemon` starts
  `rushd` (the binary next to the GUI) when the pipe is not already served, so
  it works on its own; the daemon is left running. It is a console-subsystem
  binary, so the GUI spawns it with **`CREATE_NO_WINDOW`** (as it does
  `taskkill` on restart) — `rushd.exe` is a background service and must never
  pop a terminal window. It probes with a **one-shot**
  `CoreClient::connect_once` first, so a missing daemon doesn't pay the ~1 s
  connect retry before spawning (`main` also records `BOOT`; the first `update`
  writes the first-frame time to `<config>/startup_ms.txt` for
  `scripts/check-gates.ps1`). **The daemon is on by
  default** (`daemon_enabled`: `RUSH_DAEMON=0/false/off` turns it off,
  `RUSH_DAEMON=1` forces it on; any `RUSH_DEMO*` flag keeps the visual harness
  in-process for deterministic shots unless forced). The connection is opened
  **before** any project/session work in `RushApp::new`, so both sides agree on
  state; if `rushd` is missing it falls back to in-process turns. On startup
  `reattach_daemon_turn` calls `agent_status` and, if a turn is still live,
  restores the chat from `status.input`, marks the UI busy and resumes polling
  from `0` — so **closing and reopening the window keeps an in-flight turn**.
  The GUI's `save_config` pushes the config to the daemon after any
  save, so provider/key edits reach running daemon turns. Provider **probes and
  model listing stay in-process**: the in-process `Core` is the config source and
  calls `reload_providers` on edits, so it is always fresh, and the daemon gets
  the same config via `set_config`. **MCP**: the daemon connects the configured
  servers at boot; a runtime MCP change pushes the config and restarts the daemon
  (`restart_daemon`) so its turns pick it up. Remaining in-process: the
  editor/LSP/session-UI state.
- **Review diff** has a **Side by side / Unified** toggle
  (`review_side_by_side`). Side-by-side uses
  `ide_core::diff::render_hunk_side_by_side` (left = removed, right = added,
  equal rows = context) rendered in two `ui.columns`. Writes go through
  `crates/ide-gui/src/review_apply.rs` (`apply_many`): every file is
  **preflighted** against its captured content (`ReviewFile::captured`) so a file
  edited on disk since review blocks the write with a named conflict, and files
  already written are **rolled back** if a later write fails. The **Apply all**
  button applies every reviewed file as one operation; per-hunk toggles use the
  same path. The **Side by side / Unified**, **Revert all**, **Apply all** and
  **Keep all** controls live in a **footer pinned to the bottom** of the Review
  panel (`TopBottomPanel::bottom("review-actions")`), so the diff list fills the
  height above them. Diff lines are highlighted by **background** (a green/red
  tint over the whole line for accepted adds/removes) with the text left in the
  normal foreground colour — the line is coloured, not the glyphs (`diff_line`).
- **All tab strips are drag-reorderable.** Chat tabs (`open_chats` order), editor
  file tabs (`files`, with `active_file` following the moved tab) and extras tool
  tabs (`extra_tabs`, with `active_extra` following) share one drag state
  (`RushApp::tab_drag: Option<(TabStrip, usize)>`, `TabStrip::Chat/File/Tool`).
  Tabs use `Sense::click_and_drag`; while dragging, the tab under the pointer is
  outlined in accent and the cursor is `Grabbing`; the reorder is applied **on
  release** (a live reorder would oscillate as the dragged tab lands back under
  the pointer). `reorder_tabs` moves an item and fixes up the active index.
- **Editor file tabs** (`file_tab`): one tab per open file in a wrapped strip
  above the editor. A tab is a raised card (accent underline when active) holding
  the file name (with a `●` when dirty) and a **✕ right next to it**, browser
  style; clicking the body switches, the ✕ closes (same pattern as `chat_tab`).
- **Custom editor (the default)**: `crates/ide-gui/src/editor.rs` is a custom
  multi-cursor editor that renders the same highlighter galley with internal
  scrolling, its own line-number/diagnostic gutter (numbers use the **same
  monospace size as the code** and are vertically centred on each laid-out galley
  row, so they never drift or sit high down long files; there is no caret-line
  band),
  multiple carets/selections,
  and edits at every caret. **Open files are stored in a rope-backed
  `ide_editor::TextBuffer`** (`OpenFile.buffer`); the editor edits it via
  `TextBuffer::insert/remove/replace` (char indices), and motions use
  `char_to_line`/`line_to_char`/`line_len`/`char_at` so navigation does not
  materialise the whole text. The highlighter,
  minimap, find and LSP sync read `buffer.text()`. **Large files** (> `LARGE_FILE_CHARS`,
  2M chars) drop rich highlighting (plain text) and the minimap, since both scan
  the whole buffer every frame; the header shows `· large file (plain)`. The
  editor does **viewport-only layout**: it highlights and lays out just the
  visible line range (`scroll.y`/row height), cached by text revision + range, so
  typing/scroll are cheap (**p95 ~2 ms** at 10k lines; the same case was ~70 ms
  with whole-buffer layout). Caret/selection map through a `base_char` offset and
  caret reveal uses line math. Measured/gated via `RUSH_DEMO_TYPING` +
  `scripts/check-gates.ps1`; `RUSH_DEMO_GOTO=<line>` jumps the caret for visual
  checks. There is no `TextEdit` fallback (the `RUSH_TEXT_EDIT` path was removed
  in v1.0). Pointer input
  places the caret on click, **anchors a selection on drag** (double-click selects
  the word, **triple-click selects the line**), IME commits insert text, and the
  minimap is click-to-scroll. A **draggable scrollbar** appears on the right edge
  when the buffer overflows (track click jumps, thumb drag scrolls), and the
  **matching bracket** next to the caret is highlighted. Enter
  **auto-indents** (line indent, +4 after `{`/`(`/`[`/`:`); typing `(`/`[`/`{`/`"`
  with no selection **auto-closes** the pair and sits the caret between. Keys:
  typing/enter/tab, backspace/delete, arrows/home/end, word
  motions (Ctrl), shift-selection, Ctrl+A, Ctrl+Alt+Down/Up add cursors, Esc
  collapses, **Ctrl+C/X/V** copy/cut/paste, **Ctrl+Z** undo and **Ctrl+Y /
  Ctrl+Shift+Z** redo. Undo is edit-group based (one group per multi-caret edit,
  with consecutive typing coalesced) in `EditorState`. Per-file state in
  `editor_states: HashMap<path_key, EditorState>`.
- **Editor gutter (egui `TextEdit` path only)**: `paint_editor_gutter` adds a
  left margin to the `TextEdit`
  and paints line numbers from `output.galley.rows` (a row is numbered only when
  it starts a logical line, so wrapped lines number once), an error/warning dot
  from `diagnostics`, and a faint current-line highlight. All in the scroll
  content's coordinate space, so it scrolls with the text. The custom editor
  draws its own gutter (line numbers + problem dots) instead.
- **Multi-cursor core (`ide-editor::MultiCursor`)**: primary `Selection` plus
  secondaries; `insert`/`backspace`/`delete` apply at every caret (high-to-low,
  dedup/overlap-safe) and recompute carets; `add_below`/`add_above`/`remove_last`
  manage cursors. Tested. Not yet wired to a widget.
- **Editor minimap**: `draw_minimap` renders a scaled overview in a ~70px strip
  beside the `TextEdit` (inside a `horizontal_top` with the scroll area). One
  bar per line (width ∝ line length), a viewport box from
  `ScrollAreaOutput.state.offset` / `inner_rect` / `content_size` — drawn **only
  when the document overflows** the editor, so a short file no longer fills the
  strip with a full-height box — and
  error/warning lines tinted from `diagnostics`. `RUSH_DEMO_MINIMAP` seeds a file
  + diagnostics. Read-only (no click-to-scroll yet).
- **LSP (`ide-lsp` + `ide-gui/lsp.rs`)**: `framing.rs` does `Content-Length`
  encode/read; `client.rs` spawns a server, awaits `initialize` (15s timeout),
  reads the server's `textDocumentSync` into a `SyncKind`, sends `initialized`,
  syncs a document (`didOpen`/`didChange`/`didClose`) — **incremental when the
  server wants it** (`did_change_incremental` with a `range`), full otherwise —
  streams `publishDiagnostics`, and issues `hover`/`definition`/
  `completion` requests. The GUI keeps the last-synced text per file
  (`lsp_synced`) and diffs it into a single range change (`diff_change`:
  common prefix/suffix, char→UTF-16 positions); the manager picks the wire form
  from the client's `SyncKind`. Server-initiated requests are answered with `null`.
  The GUI's `LspManager` runs its servers on a background thread driving a
  current-thread runtime (20 ms tick so reader events flow while idle), **one
  server per (workspace root, language)**, keyed in
  a map and started **lazily** when a file under that root first opens; requests
  route to the server that owns the file (longest root prefix, `owning_root`).
  `ensure_lsp` (re)starts the manager when the root set changes (the project
  root plus any `extra_roots`, via `workspace_roots`). It tracks every
  open document (`documents`) and each server's stderr, and on a crash
  (`LspEvent::Exited`) **auto-restarts that server** (300 ms backoff) and re-opens
  its documents. Files sync on
  open, debounced edits (`lsp_dirty_at`), save and close. Servers come from
  `Config::lsp_servers` (defaults: rust-analyzer, typescript-language-server,
  pyright-langserver, gopls), editable in **Settings → Languages** (enable / edit
  / add / remove + reload). Diagnostics land in `diagnostics` (keyed by
  `path_key`) and show as the **Problems** tools tab plus per-file counts in the
  editor toolbar. `RUSH_DEMO_PROBLEMS` seeds the pane. Navigation keys: **F12**
  go-to-definition, **Ctrl+F12** type definition, **Ctrl+Shift+F12** implementation,
  **Shift+F12** find references (a floating list), **Ctrl+T** workspace symbols
  (a search list; results carry their file), **Ctrl+.** code actions (quick fix;
  applies the workspace edits), **Ctrl+Space** completion
  (floating list anchored to `editor_rect`, inserts at the cursor, restores the
  caret via `pending_caret`), **Ctrl+Alt+H** hover (inline card, Esc dismisses),
  **Ctrl+Shift+Space** signature help (inline card), **F2** rename (dialog →
  `textDocument/rename`, applies the `WorkspaceEdit` across open buffers and
  files on disk via `apply_text_edits`), **Shift+Alt+F** format
  (`textDocument/formatting` → `TextEdit[]`). A document-symbol **Outline** tab
  lists symbols with click-to-jump. The client advertises `window.workDoneProgress`
  and turns the server's **`$/progress`** notifications into a muted hint in the
  editor header (`lsp_progress`, e.g. `Indexing 42%`; cleared on `end` or a new
  status). It also advertises `completionItem.resolveSupport`, so a completion
  row whose server deferred its docs (items carrying `data`) gets a
  **`completionItem/resolve`** on first hover that fills in `documentation` /
  `detail`. `ide-lsp` ships a `fake-lsp` bin and an
  end-to-end integration test that exercises initialize, diagnostics, hover,
  definition, type/implementation definition, references, workspace symbols,
  code actions, completion (+ resolve), signature help, symbols, formatting and
  rename through a real child process.
- **MCP tool discovery**: `connect_with_discovery` splits a server's tools —
  at most `MCP_DISCOVERY_THRESHOLD` (12) tools are injected directly; a larger
  server goes behind `search_mcp_tools` / `describe_mcp_tool` / `call_mcp_tool`
  over an in-memory `McpDiscovery` catalog (no files; rebuilt on reconnect).
  `Core::install_mcp` registers whichever applies; the meta-tools are `Allow`
  except `call_mcp_tool` (default `Ask`). `connect_servers` keeps the flat
  behaviour (threshold = `usize::MAX`) for other callers. The threshold is
  justified by an offline token estimate (`cargo run -p ide-agent --example
  m9_estimate`): tool schemas are ~69% of input at 4 tools and ~95% at 64, and
  discovery removes 39–87% of total input, so large catalogs go behind
  discovery.
- **Tool policy is mode-aware at the call boundary.** `ToolRegistry::permission`
  defaults to **`Ask`** (not `Allow`), so any tool without an explicit policy —
  notably newly connected MCP tools — is treated as mutating. `ToolContext.mode:
  PermissionMode` (Plan / Ask / Auto) is resolved inside `ToolRegistry::call`:
  **Plan** runs only `Allow` tools (read_file, list_dir, todo_write), **Ask**
  prompts for `Ask` tools via the approval gate, **Auto** applies everything but
  `Deny`. `Agent::with_mode` sets it; the GUI maps its autonomy mode in
  `start_turn`. This closed the hole where Plan could run mutating MCP tools
  because `Allow` tools never consulted the gate. The approval dialog's
  **"Always allow this tool"** appends the tool to `Config::allowed_tools`
  (persisted, pushed to the daemon); `Core::agent` marks those `Allow`, so they
  never prompt again. The dialog's **"Always allow here"** instead records
  `<tool>:<path-prefix>` in `Config::allowed_paths`; `Core::agent` parses these
  into `ToolContext::allowed_paths`, and `ToolRegistry::call` skips the prompt
  for an `Ask` tool when the call's `path` argument falls under the prefix
  (boundary-matched, slash-normalised; the sub-agent inherits the list).
  **`Config::tool_permissions`** (name → `allow`/`ask`/`deny`,
  set by the onboarding tool list) is applied after that and wins, so a tool can
  be forced back to Ask or Deny.
- **Stop cancels mid-tool.** `Agent::with_cancel` sets an `Arc<AtomicBool>`; the
  loop checks it between steps, and each tool runs under
  `call_tool_cancellable` (`tokio::select!` racing the tool against
  `cancel_watch`, which polls every ~40 ms). So Stop (Esc / the composer stop →
  in-process flag, or daemon `agent_stop` → `TurnManager::stop` → the same flag)
  aborts a slow file write, an MCP/network call, or a **pending approval**, not
  just the gap between steps. A cancelled tool returns `ToolError::Cancelled`,
  which ends the turn as "stopped by user" (tested in `agent.rs`).
- **Retry / failover UX.** `AgentEvent::Restart` (provider rotation) sets
  `retrying`, and the live block shows `Retrying · <reason>` (amber) in place of
  "thinking…" while the turn is still running. When a turn ends in error,
  `retry_available` is set and the composer tray draws a **Retry chip**
  (`retry_chip`: `↻ Retry · <reason>`, height 24, same slot as the plan strip);
  clicking it calls `retry_turn`, which pops the failed user message and re-runs
  `start_turn` with it. Both flags clear at turn start and on a clean finish.
  `RUSH_DEMO_RETRY` seeds the chip.
- **Path sandbox + agent revert.** Every file tool resolves its path through
  `safe_path` (`ide-agent::tools`), which lexically confines it to `ctx.root`
  (rejecting `..`/absolute escapes) and refuses `.git/` and `.env*`
  **case-insensitively** (so `.GIT/hooks/pre-commit` can't slip past on Windows).
  It then
  canonicalises the deepest **existing** ancestor so a symlink or Windows
  junction inside the workspace cannot point outside it (the non-existent tail
  of a new file is appended after the check). The `ChangeLedger` records each
  file's pre-turn content; **Review → Revert all**
  (or the palette's "Revert agent changes") restores every edited file to that
  base (deleting files the agent created) and reloads open buffers.
- **Messages can carry images**: `ContentBlock::Image { media_type, data }` maps
  to Anthropic `image`/`source.base64` and OpenAI `image_url` data URLs. Images
  ride in the same user `Message` as text; `message_tokens` charges a fixed ~1k
  per image instead of counting base64 bytes, and the archive/transcript writers
  render them as `[image]` / `*image*`.
- **Token usage + cost**: the agent emits `AgentEvent::Usage(TokenUsage)` per
  request (was dropped); the GUI accumulates it into `turn_usage` and, at turn
  end, folds the turn's estimated cost into `session_cost` (per chat). The agent
  header shows a **context ring** (`draw_context_ring`) — the accent arc fills
  with `context_used / Config::context_tokens` (amber past 85%) — beside a
  compact `used · $cost` label (`context_used` is the latest request's input
  tokens; `last_usage` is the fallback). **Hovering the ring or the label** opens
  a floating **context panel** (`context_panel`) — dropping under the indicator
  and filling the chat column — that splits the context by
  `last_estimate` (`RequestEstimate` → System prompt / Conversation / Tool
  schemas) with a fill bar, and lists the cost. Prices come from the model metadata
  (`ModelMeta::prompt_price` / `completion_price`, parsed from OpenRouter's
  `/pricing`, exact `provider/model` then normalized-name match) with a small
  built-in family table (`estimated_price`) as a last resort; the tooltip labels
  it an estimate. `RequestEstimate::of` logs a rough system/conversation/tool-schema
  split at debug — the baseline for deciding whether discovery (M9 step 5) is
  worth it. Oversized tool results are capped (`MAX_TOOL_RESULT_CHARS`, 24k) in
  `request_messages` **only** — the saved history keeps the full text, so the
  transcript is never truncated. `budgeted_messages` then drops the oldest turns
  (only at a `Role::User` boundary, so a `ToolUse`/`ToolResult` pair is never
  split) until the request fits `DEFAULT_INPUT_BUDGET_TOKENS` (48k, overridable with
  `Agent::with_input_budget`), prepending an "earlier conversation omitted" note.
  Again the saved history is untouched. **The budget is derived from the model's
  context window** (`Config::context_tokens` → per-model override → provider
  `context_tokens` → per-kind default; Anthropic 200k, others 128k) minus a reply
  reserve via `Config::usable_input_tokens`. `UiPrefs::input_budget_tokens` is now
  **Auto (0)** by default and caps it when positive; Settings → General shows the
  model's context and the effective budget. See `docs/CONTEXT.md` for the folding +
  prompt-cache plan.
- **Context folding + archive** (`ide-agent::archive`, `Agent::request_view`):
  above **92%** of the usable budget (`FoldConfig.trigger_pct`, 80–95 in
  Settings) the request view keeps the system prompt, tool schemas and the last
  **5** interaction groups (more if they fit the **10%** target) and replaces
  older groups with a compact, append-only archive block. The saved history is
  never modified; `search_archive(query)` / `read_archive(id)` read the
  originals from the agent's `Archive` (`ToolContext.archive`). A 97% hard cap
  falls back to drop-oldest, and a provider context-length error folds to the
  newest group and retries the step once. `FoldParams` carries the same policy
  to `rushd` in `agent_start`.
- **Symbol index** (`ide-agent::symbols`): `search_symbols(query, path, kind,
  limit)` and `read_symbol(path:line)` over per-project, dependency-free
  scanners for **Rust, TypeScript/JavaScript, Python and Go** — comments and
  strings are blanked, then declarations are found with brace matching (dedents
  for Python): Rust `fn`/`struct`/`enum`/`trait`/`impl`; TS/JS
  `function`/`class`/`interface`/`type`/`enum`/arrow consts and class methods;
  Python `def`/`async def`/`class`; Go `func`, receiver methods,
  `type`/`struct`/`interface` and `const`/`var`. Line ranges and
  `Type::name` qualification are recorded. The index is built lazily on first
  search, skips `target`/`node_modules`/`.git`/…, re-stats changed files at most
  every 2 s, and refreshes a file immediately after
  `write_file`/`replace_in_file`. `read_symbol` always re-reads and re-scans the
  file, so it can never serve stale code. Off via `UiPrefs::symbol_index` (tools
  removed from the registry).
- **Skill invocation**: the system prompt lists skills and `read_skill(name)`
  returns the full `SKILL.md` instructions for one (`ToolContext.skills`,
  filled by `Core::agent` from the `SkillSet`). The catalog is no longer
  unreachable.
- **Connected MCP servers** are listed (name + optional
  `McpServerConfig::description`) in the system prompt as pointers to
  `search_mcp_tools` / `describe_mcp_tool` / `call_mcp_tool`; not every schema
  is injected.
- **Agent memory** (`ide-agent::memory`, see `docs/MEMORY.md`) is three plain
  Markdown stores: **preferences** (`<config>/memory/preferences.md`, injected,
  1k/20-item cap), the **project vault** (`<root>/.rush/memory/`, committed,
  `index.md` injected with a 1.5k cap) and the **app vault**
  (`<config>/memory/vault/`, never injected). Notes are `[[slug]]`-linked; a
  note's `hubs:` list is its declared membership, and each hub's `## Notes` TOC
  plus `index.md` are regenerated between `<!-- members -->` / `<!-- hubs -->`
  sentinels so authored prose is preserved. Tools: `remember`/`forget` (**Ask**,
  ledger-recorded so Review reverts them), `read_note`/`search_memory`
  (**Allow**). `Core::agent` sets `ToolContext.app_memory` and appends
  `memory::prompt_block(root, config_dir)` to the system prompt; `UiPrefs::memory`
  (default on) removes the tools and the block when off. The **Memory** tools tab
  (`memory_view.rs`, Ctrl+Alt+M) draws a deterministic, read-only **graph** of
  the project/app vault (there is no list view). Clicking a graph dot
  **selects** it and shows a **preview strip at the bottom** (title, description,
  body) instead of opening the file; only the **Index** button opens a file. The
  graph draws dots only — a label appears on the hovered/selected node — plus an
  **`index` node** at the centre linked to every hub. **Hubs are accent-tinted,
  leaves are muted**, and the selected/focused node goes full-text. It is
  **interactive and view-only**: nodes can be dragged, the wheel zooms, dragging
  empty space pans, double-click or the **Reset** button restores the
  deterministic layout; none of this touches the Markdown. Hovering a node
  highlights its edges and neighbours; hovering **empty space near an edge**
  shows a tooltip naming the two linked notes (`point_to_segment`). **Arrow keys**
  walk the selection to the nearest node in that direction when the graph has
  focus or the pointer is over it. The drag layout **persists** in
  `UiPrefs::memory_graph` (keyed `<scope>|<dir>:<slug>`), saved once per drag
  (`take_offsets_dirty`) and reloaded when the scope/project changes.
  A **new note pops in** — `refresh` records each slug's first-seen time and the
  node scales/fades in over `POP_SECS` (0.4 s), so notes the agent writes appear
  with a short animation. `RUSH_DEMO_MEMORY` seeds a temp vault (never the repo).
- **Agent setup onboarding**: a skippable **full-page wizard**
  (`agent_setup_page`, `UiPrefs::agent_setup_seen` / `agent_setup_step`): steps
  are ordered **Code map → Conversation memory → Tools & MCP** (tools always
  last; future capabilities insert before it). Each step is a two-panel split
  with an **embedded illustration** on the left
  (`crates/ide-gui/assets/onboarding/*.png`, decoded lazily in `onboarding.rs`
  and cached as textures; the old hand-drawn vector diagrams remain as a
  decode fallback) and the explanation, switch/actions and
  **Back · Skip · Next/Done** on the right. The Tools step has **no navigation
  buttons**: one switch reveals the inline tool list and each tool gets an
  Allow/Ask/Deny dropdown (persisted in `Config::tool_permissions`). Three
  small clickable **dots** (no labels) sit centered at the bottom; the active
  one lengthens with a short animation. Step progress is saved, so leaving and
  reopening resumes where you left off (the Home button closes the wizard).
  Re-openable from Settings → General or the palette. `RUSH_DEMO_AGENT_SETUP`
  shows it (`RUSH_SETUP_STEP=0|1|2`, `RUSH_SETUP_TOOLS=1` opens the list).
- **Windows MCP stdio commands**: `ide-mcp` resolves a bare command on `PATH`
  (`.exe` preferred, then `.cmd`/`.bat`) and runs batch shims through `cmd /C`,
  so `npx` works without an explicit extension.
- **Icons** are hand-authored on the 24×24 grid in `icons.rs`. `Gear` and `Help`
  were redrawn (clean cog, ring + curved "?"); `FolderPlus` is the new-project
  glyph, shown as an icon button in the Home projects header.
- **Accessibility (v0.7)**: `icons::icon_button` registers a screen-reader label
  (`Icon::accessible_label`, a plain-language name distinct from the kebab-case
  `Icon::name`) and draws a **visible accent focus ring** with
  `response.has_focus()`. Because `Sense::click()` includes `FOCUSABLE`, these
  controls are reachable by **Tab**; the theme's selection/hover strokes are the
  accent colour. **High contrast** and **text scaling** live in Settings →
  Appearance (`UiPrefs::high_contrast` / `text_scale`): `theme::apply` installs
  fonts once, `theme::apply_prefs(ctx, high_contrast, text_scale)` rebuilds the
  visuals (pure-black surfaces + thicker strokes when high contrast) and calls
  `ctx.set_zoom_factor(text_scale)`. Headless tests (in `app.rs`) drive Tab/Shift+Tab
  focus order, assert icon buttons and text inputs are reachable, and that
  **Escape releases focus** (no trap). A single foreground pass
  (`paint_focus_ring` at the end of `update`) draws an accent ring around whatever
  widget has keyboard focus, so even custom-painted controls (tabs, file/session
  rows, composer labels) show focus. **The code editor is excluded** (its
  `EditorOut::focus_id` is in the skip list; the caret shows focus) so the large
  editor area does not get an orange border. The walkthrough is documented in
  `docs/ACCESSIBILITY.md`.
- **Help is a two-column reference, never stamped with a version.** The Help
  dialog (`help_window`) opens from Home's **Help** row (and `RUSH_DEMO_HELP`).
  It draws a one-line orientation plus grouped **`help_section`** blocks —
  Getting around · Agent · Panels & tools · Code navigation · Editing · Tips —
  and every rebindable key is read live through `binding(..)` + **`pretty_keys`**
  (so a rebound `save` shows the user's spec, not a hardcoded `Ctrl+S`). There is
  **no version/licence line** (the About pane owns the version). The content sits
  in an **explicitly-sized** `allocate_ui_with_layout` region: the modal's
  centre-anchored `Area` reports only the first frame's height, so a bare
  `ScrollArea::max_height` collapses to ~256px and clips the second column — pass
  the region size instead.
- **Desktop control (Windows, agent tools only, see `docs/DESKTOP.md`)**: new
  crate `ide-desktop` (UIA reader, screenshot, background clicker, overlay) plus
  three `ide-agent` tools: `desktop_windows` (list visible top-level windows),
  `desktop_read` (`program` optional — process name / title / class / `0x<HWND>`
  / omitted = everything; returns UIA controls with refs `e1…`, role, name,
  bounds, patterns, edit values, **and** a screenshot) and `desktop_click`
  (`ref`, `name`+optional `role`, or `x`+`y`; optional `program` and
  `foreground: true`). **Background-first**: clicks try UIA patterns
  (`Invoke`/`Toggle`/`Select`/`Expand`/legacy default), then posted
  `WM_*BUTTON*` messages to the child hwnd at the point; neither moves the real
  cursor or steals focus, so the user keeps working. `foreground: true` is the
  opt-in `SendInput` fallback. The overlay draws an **amber border** around the
  target window or **whole virtual screen** for "everything" (clamped to screen
  for maximized windows), the **agent's own cursor** arrow (it eases from its
  last position to each click target over ~280 ms; a first read places it on
  the target) + expanding click ring, and **no button boxes**. A top-center clickable **pill** shows the
  global kill switch **`Ctrl+Alt+Shift+D`** ("Desktop control ON … to disable")
  **only while the agent is actively using desktop control** (live overlay
  target/cursor/flash); it is hidden otherwise. Clicking it or the hotkey
  disarms, briefly shows "OFF", then hides; hotkey re-arms. Desktop control
  starts **armed**; all three tools are `Allow` while armed (no per-click
  prompts; `tool_permissions` can still override), and every call refuses while
  disarmed. The overlay/hotkey is initialized in `rushd`
  (`ide-server/src/main.rs`) in daemon mode, or in the GUI when in-process — the
  `RUSH_DEMO*` screenshot harness skips it. The system prompt tells the agent to
  prefer background/CLI methods, use the desktop tools **only when the user asks
  or clearly implies it**, prefer a specific `program` over the whole desktop,
  and stop when disabled. Screenshots are appended by the agent loop as a
  **transient** `Role::User` text+image message after the tool result (never
  saved in history; `ide_desktop::take_pending_image`). `docs/DESKTOP.md` is the
  full writeup.
- **Home dashboard** (`home_dashboard`): the search bar sits **above** the
  columns, aligned with the sessions list (placeholder `Search sessions in
  <folder>`). Left rail = **Projects** (header label + `FolderPlus` button, then
  rows with a name-tinted **letter avatar**; the active project is a filled
  pill) and **Settings / Help** beneath. Right region = **Today** header with a
  bordered **New session** icon button (`ghost_button`), then session rows that
  carry the active project's letter avatar. Badges via `letter_badge` /
  `first_letter`. The search filters by **title and message text**
  (`message_search_text`). `RUSH_DEMO_HOME` seeds demo projects + sessions.
  Sessions are read from an in-process cache (`project_sessions`); `refresh_sessions`
  pulls the daemon's (or disk's) view after writes, so the per-frame UI never
  does IPC. **Selecting a project is async**: `select_project` spawns a worker
  calling `ide_app::load_sessions_snapshot` (opens SQLite off the UI thread) and
  Home shows a **"Loading sessions…"** spinner while
  `project_loading` is set; `poll_project_load` applies the result. `refresh_git`
  is also background (`git_refresh_rx` / `poll_git`, stale roots dropped) — never
  run SQLite or `git` subprocesses on the UI thread during a project click.
- **Session store is SQLite** (`crates/ide-app/src/session_db.rs`): a
  `<sessions_root>/sessions.db` with `sessions(id, project_id, title, updated_ms,
  message_count, data)` (one row per session, `data` = the full `Session` JSON for
  loss-free load) and an **FTS5** table `messages_fts(session_id, text)`.
  `upsert` writes one row and indexes only the **new** messages (append-only
  growth); `search(project, query)` matches titles (LIKE) + message text (FTS
  prefix terms), exposed as `Core::search_sessions` (Home uses it). **Lazy load**:
  `load_sessions` returns **metadata-only** rows (`SessionDb::load_meta` — no
  message bodies); `Core::open_session` (and the daemon `session` method) reads the
  full `data` when a chat opens and caches it. WAL mode +
  synchronous=NORMAL; the connection is wrapped in a `std::sync::Mutex` because
  `rusqlite::Connection` is `Send` but not `Sync` (the daemon shares `Core`
  across async tasks). SQLite is the **only** session store; the old JSONL/JSON
  logs and migration path were removed in v1.0. Both daemon and GUI use this Core.
- **Structured log viewer**: `ide-gui/src/logbuf.rs` tees `tracing` output (stdout
  preserved) into a bounded ring buffer (`LogBuffer`, 500 lines); the palette's
  "Show logs" opens `logs_window` listing it. `RUSH_DEMO_LOGS` seeds the modal.
- **Command palette file mode**: a non-empty query also lists project files whose
  name contains it (`find_files`, ignores `IGNORED_DIRS`/hidden, capped at 40);
  selecting one opens it. Commands still match too.
- **Headless UI snapshot tests** (`ide-gui/src/app/tests.rs`): a `modal_at`
  render off a default `egui::Context` is run for a few passes, the painted text is
  extracted from the `Shape::Text` galleys (`painted_text`) and asserted for
  content **and determinism** (two renders equal); icons are asserted to paint as
  vector shapes with no missing-glyph boxes. No GPU required.
- **New project**: `new_project()` opens the native folder dialog (`rfd`) on a
  worker thread (the result is polled), then `new_project_modal` names the
  project (defaults to the folder name; renamable via `Config::set_project_name`)
  and opens it.
- **Settings is a full-window two-pane page** (`settings_page`), rendered in the
  main area with a left nav (General · Appearance · Controls · Extensions ·
  Skills · About) and a `Back to app` row. **General-only**: no providers,
  models or API keys — those live in the model picker's Integrations manager.
  Preferences persist in `Config.ui` (`UiPrefs`). MCP servers and skills are
  their own nav sections. The old `settings_window` modal and its `add_account`
  UI are gone; the advanced provider fields (base URL / default model /
  rotation / Test connection) moved into the Integrations connect view.
  **Settings → Controls** has a small **keybinding editor**: `save`/`close`/
  `palette`/`find`/`send`/`terminal` are rebindable, stored in
  `UiPrefs::keybindings` (action → spec like `ctrl+shift+s`) and routed through
  `binding`/`key_spec_matches`; other shortcuts stay fixed. The nav has a
  **search box** (`settings_search` over `SETTINGS_INDEX`) that filters entries by
  label/keyword and jumps to the section. The palette can **Export/Import config**
  (JSON; import applies via `Core::apply_config` + re-applies prefs).
  **Settings → About** shows the version and an **update check**: a `owner/name`
  repository field (persisted in `UiPrefs::update_repo`, **defaults to the project
  repo** so it works out of the box; empty disables it) plus a **Check for
  updates** button (also a palette command) that fetches the GitHub
  `releases/latest` tag on the GUI runtime, compares it with `CARGO_PKG_VERSION`
  (`parse_version`/`is_newer_version`) and reports newer/current.
- **Side panel slides**: `panel_anim` (0..1) eases the extras panel's width in
  and out (~150 ms, ease-out); `panel_open_width` tracks the user's resize.
  `reduce_motion` (Settings → Appearance) snaps instead. The toggle only shows
  once the panel has fully closed.
- **Uniform spacing**: global `item_spacing = (8, 8)`; tool strip uses `(6, 6)`.
- Sidebar tab kinds also reachable only from the command palette (`Ctrl+P`):
  "Project files", "Search in files", "Source control", "Skills & MCP".
- Per-chat state lives in `ChatWorkspace` (`extra_tabs`, `active_extra`, files,
  cursor, search, terminal scroll) + `terminals: HashMap<SessionId, Terminal>`;
  swapped on chat switch.

## 6. Open questions (awaiting the user)

- Nothing outstanding right now — the tray-width question was resolved: the
  panel spans the **entire main background area** (a single surface card), not
  just the composer column.

## 7. Ideas / what's next

- **Path to 1.0** — see `docs/V1_ROADMAP.md` (the authoritative plan from v0.1 to
  1.0: editor perf, LSP maturity, agent trust/review, sessions/settings, daemon
  + platform hardening, accessibility, stabilization). Keep it current.
  User-facing setup lives in `docs/GETTING_STARTED.md`; keep `README.md` accurate.
- **Agent drives the extras tabs without stealing focus** — flash/pulse the tab
  rather than switching to it.
- **Per-file Editor tabs** (one tab per open file) instead of the single Editor
  tab with file pills.
- Add **Files / Git / Search** rows to the blank-tab options page if the user
  wants more than the four.
- v0.2 roadmap gaps (not started): **LSP client**, **custom rope editor widget**
  (multi-cursor, inline diagnostics, minimap), **`rushd` socket transport** so
  the GUI can run out-of-process and reattach, **installer**.
- Token budget / context compaction, subagents (see `docs/ROADMAP.md`).
  Structured plans (todo list) are **done** — see the `todo_write` tool and the
  Plan card above.

## 8. Rejected (do not re-propose)

- **Brand mark / logo / "Rush" text in the chrome** — pulled out. No branding at
  all.
- **Right-side text buttons** (`Ctrl+P`, Save, Settings) in the top bar — removed;
  the palette and hover affordances cover them.
- **A footer / status bar** — gone.
- **Movable windows** — Settings/Review/Approval/Help/git-diff/palette are
  centered, non-movable modals over a scrim.
- **The `+` as a dropdown menu in a box** — rejected. The `+` opens a **blank
  tab**, and the blank tab's canvas is the options page.
- **Files as the default tab** for a new chat — rejected.
- **Copyable text on clickable controls** — rejected globally; only the agent
  conversation keeps selectable text.
- **"New tab" / "Choose what this tab should show" heading** on the blank tab —
  removed; it shows only the four options.
- **Welcome heading + subtitle + quick-action chips** — removed; the welcome
  shows only the composer.
- **2px icon strokes** — thinned to 1.5.
- **Hairline separators** around the top bar / composer / tools panel and the
  divider by home — removed.
- **Visible autonomy-mode chip ("Ask") in the composer** — removed; the mode still
  exists internally and cycles with `Shift+Tab`.
- **Boxed model / effort / scope chips in the composer** — replaced with
  borderless text (chips/pills looked like clutter in the action row).
- **Transparent window + drawn rounded background** — tried and rejected: on this
  Vulkan/wgpu setup the "transparent" corners composite as **black**, not the
  desktop (even though the surface reports `PreMultiplied`). Use DWM corner
  rounding instead; don't reintroduce `with_transparent(true)` for this.
- **Code signing — removed entirely.** There is no `scripts/sign.ps1`, no
  `-Sign` flag, and no `RUSH_SIGN_*` env vars. A trusted Authenticode signature
  needs a purchased certificate, which this project does not buy, and a
  self-signed cert doesn't clear SmartScreen either. Releases are unsigned
  **portable zip + SHA-256 checksums** (optionally wrapped in the free NSIS
  installer). Don't reintroduce signing or propose buying a cert / signing
  service.

## 9. Gotchas

- egui 0.31: `CornerRadius::same(u8)`, `Margin::same(i8)`, `Frame::NONE`,
  `StrokeKind::Inside`, `Area::new(id).order(Order::Foreground).pivot(..).fixed_pos(..)`
  (**`Area` defaults to `movable: true` — call `.movable(false)`**),
  `show_separator_line(false)` to kill panel hairlines.
- Icon texture key is `(icon as u8, px)`; `MIN_CANVAS = 128`; `GLYPH = 18.0`.
- Windows/PowerShell: `cargo` writes progress to stderr, which yields a spurious
  non-zero exit code — pipe to a file and `Select-String` instead of trusting
  `$LASTEXITCODE`. `git push` also prints to stderr → spurious exit 1.
- Kill the running `rush` exe before rebuilding (file lock).
- **Stale release binaries**: `cargo build --release -p ide-gui` has repeatedly
  linked a stale `ide-core` release rlib (config changes silently absent from the
  running app). When an `ide-core` change must reach `rush.exe`, force it: delete
  `target/release/deps/*ide_core*` (and `*ide_app*`) before the build, then
  confirm the log prints `Compiling ide-core`. **The daemon is separate:**
  `cargo build -p ide-gui` does **not** rebuild `rushd.exe` (the `ide-server`
  package). A stale daemon re-serialises the config with an older `Config` via
  `set_config`, silently dropping new fields — rebuild the **workspace**
  (`cargo build --release --workspace`, or `-p ide-gui -p ide-server`) and delete
  `target/release/deps/*ide_server*` too when config/DTO fields change.
- **GPU backend memory (this host, AMD RX 7900)**: wgpu's **Vulkan** backend is
  driver-bound (a bare eframe window is ~361 MB; GL idles ~117 MB but **renders
  black**, DX12 is unavailable). The idle figure **fluctuates with machine /
  driver state on the same build** — a 2026-12 re-measure gave 306–345 MB across
  launches where an earlier session read 285. The §3 **idle budget is 500 MB**
  (raised from 300 when the feature set grew), so this now passes with room;
  don't chase a 300 MB number. It is **not** driven by app code (HEAD shows the
  same swing). Keep egui's bundled emoji fonts dropped (`theme::install_fonts`
  removes NotoEmoji + emoji-icon; that cut ~343 → ~285 MB historically) and
  re-check on other GPUs. `WGPU_BACKEND` can still force a backend (`gl` idles
  ~121 MB here).
- **Don't trust a single `check-gates.ps1` memory number** on this host: the
  Vulkan working set moves tens of MB between runs, and `cargo build --release`
  is a **no-op** when nothing changed (the first measurement of a session can be
  a stale exe). Take a few samples before calling a memory regression.
- **Cold startup is wgpu/Vulkan-bound, not app code.** A typical cold launch is
  ~350–370 ms; `RushApp::new` is only ~50–70 ms of that (theme 0, thin core
  ~12 ms, daemon spawn + pipe connect ~40 ms, LSP manager ~1 ms) — the other
  **~285–295 ms is process load + eframe/wgpu device & surface creation** before
  `new` runs. Under load it spikes to ~1.1 s. `startup_ms.txt` measures from
  `BOOT` (top of `main`) to the first frame, so capturing stdout
  (`Start-Process … -RedirectStandardOutput`) shows the phase split:
  `startup: theme/core/lsp/new done` + `first frame`. Don't chase the daemon for
  cold-start wins.
- **Never spawn a console program from the GUI without `CREATE_NO_WINDOW`**:
  `rush.exe` is a windows-subsystem exe with no console, so a bare
  `Command::new("git")`/`powershell` opens a cmd window that flashes over the
  app. `ide-vcs` builds every git command through `git_command` (which sets the
  flag), and the GUI uses `background_command` for the same reason.
- **Desktop control gotchas**: `ide-desktop` uses the `windows` 0.58 crate and
  calls `SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)` so UIA bounding
  rects (physical px) match Win32 overlay coordinates. The overlay is two
  color-key layered windows (`WS_EX_LAYERED` + `LWA_COLORKEY`, pure black =
  transparent) on a dedicated thread; `COLORREF` is `0x00BBGGRR`, so amber
  `RGB(240,160,64)` is `0x0040A0F0`. Do not `SetWindowPos(..., 0,0,0,0, ...)`
  the pill without `SWP_NOSIZE` (it collapses to 0×0). `PrintWindow` is a raw
  `user32` extern. Agent tool calls run in `rushd` in daemon mode, so rebuild
  the **workspace** (`rushd.exe`) after touching `ide-desktop` / `ide-agent`
  tool code.
- Config: `%APPDATA%\rushide\rush-ide\config\config.json`; `RUSH_CONFIG_DIR`
  overrides it.
- Icons/panels are the most detail-sensitive spots — **always verify with a zoom
  crop**, not just a full screenshot.
- Window corner rounding is DWM (`dwmapi.dll`, attribute 33), not egui. The
  screenshot harness uses `PrintWindow`, which shows **square** corners; verify
  rounding with a real screen grab (`CopyFromScreen`) plus a margin, and compare
  the corner pixel to the desktop just outside the window.
- `Area` is movable by default and panels paint a separator hairline by default —
  both need explicit opt-outs (see above).

## 10. Live provider testing

- **`agent-test/` is the gitignored scratch area.** Put credentials (`.env`),
  generated configs, logs and throwaway scripts there. Nothing in it is committed,
  so leave test artifacts in place instead of deleting them.
- `agent-test/.env` holds `OPENROUTER_API_KEY` (a free, no-credit key). Load it into
  the environment for tests; never write keys into `config.json` (use
  `api_key_env` so the secret stays in the env).
- `cargo run -p ide-app --example live_probe` lists OpenRouter models and streams
  one completion through the real `Core` → agent → provider path.
  `agent-test/run-live-probe.ps1 [-Model <id>]` loads `.env` and runs it.
- Free models verified streaming: `liquid/lfm-3-1.7b:free`,
  `particle-ai/particle-1:free`, `recursive/flint-v1.1:free`.
  `scaledown/toolcall:free` exercises the tool-call path.
- Free models share an upstream pool and often return **429**. With a single
  account the pool cools down and the turn fails with "no healthy accounts
  available" — that is the rotation working, not a bug.
- **OpenAI** (`TEST_PROVIDER=openai`, `OPENAI_API_KEY` in `.env`) is verified live
  with `gpt-6-luna` and `gpt-4o-mini`. Newer GPT‑6/o-series models diverge from
  the classic Chat Completions wire; the client already handles the documented
  400s: swap `max_tokens` → `max_completion_tokens`, and send
  `reasoning_effort: "none"` when function tools are present (otherwise GPT‑6
  models refuse tools on `/v1/chat/completions`). Models like GPT‑6 Astra / 6.1 /
  6.2 reject `none` entirely and need the **Responses API** — not implemented yet.
- The committed `live_probe` example is dev tooling; keep it compiling with
  `cargo test --workspace` (which builds examples).
