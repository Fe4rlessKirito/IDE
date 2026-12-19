# Changelog

## Unreleased

### Added

- **Desktop control (Windows)** — the agent gets `desktop_windows`,
  `desktop_read` and `desktop_click`. It can target a program by process name,
  window title, class or `0x<HWND>` (omit for the whole desktop), read every
  control with **UI Automation** (refs, role, name, bounds, patterns, values)
  **plus a screenshot** that reaches the model as a transient image, and click
  through UIA patterns or posted window messages **in the background** so the
  user's own cursor and keyboard stay free. A foreground `SendInput` fallback is
  opt-in (`foreground: true`). The overlay draws an amber border around the
  target window (or whole desktop), the agent's own cursor and a click ring, and
  a top-of-screen pill shows the global kill switch **Ctrl+Alt+Shift+D** (the
  pill itself is clickable). Desktop control starts armed, its tools are `Allow`
  while armed (no per-click prompts; `tool_permissions` can still deny them),
  and the system prompt tells the agent to prefer background/CLI methods, only
  use the tools when the user asks or implies it, and prefer per-program
  targets. See `docs/DESKTOP.md`. `RUSH_DEMO*` harness skips the overlay.
- **Per-root language servers (multi-root)** — a workspace now runs one language
  server per **root and language**, started lazily when a file under that root
  first opens, with requests routed to the server whose root owns the file. A
  monorepo whose `tsconfig.json` and `Cargo.toml` live in different folders (or a
  second folder added to the explorer) now gets correct diagnostics and
  navigation from the right server instead of feeding everything to the project
  root. Editing the workspace-root set restarts the manager.
- **Language-server progress + lazy completion docs** — the client now advertises
  `window.workDoneProgress` and renders the server's `$/progress` text (e.g.
  `Indexing 42%`) in the editor header while it works; and it advertises
  `completionItem.resolveSupport`, resolving a completion row's documentation /
  detail on hover (`completionItem/resolve`) instead of forcing every item to
  carry full docs up front.
- **`@file` / `@symbol` mentions in the composer** — typing `@` opens a popup of
  matching project files and symbols (files first, then symbols from the code
  map). Arrow keys move, **Enter/Tab** insert, **Esc** closes; selecting inserts
  `@path` or `@path#Symbol` with a trailing space. The system prompt tells the
  agent that a leading `@` names an exact file/symbol to inspect with
  `read_file` / `search_symbols` / `read_symbol`, so you get precise context
  without attaching a whole file. `RUSH_DEMO_MENTION` seeds the popup.

### Added

- **Browser tab is a full-bleed WebView2 page with a slim hotbar** — Back /
  Forward / Reload buttons and a rounded address bar (globe + live URL, Enter
  to navigate) sit centred above the page with equal side margins. A **global
  hairline now runs under the side panel's tab strip** (every tools tab, not
  just Browser), and a second divider separates the hotbar from the page. The
  page itself has no tabs or extra chrome and fills the panel edge to edge;
  opening the tab auto-loads Google. The native view's bounds are only pushed
  when the rect actually changes, so it no longer flashes on mouse movement.
- **The tools tab strip is aligned** — tabs flow left-to-right from the panel
  edge (the horizontal centring is gone), the `+` sits right after the last
  tab (scrolling with it) instead of being pinned on the right, and the tabs,
  the `+` and the panel toggle are vertically centred on one line with equal
  gaps above/below the strip.
- **The right panel no longer force-opens when a file opens** — clicking a
  file/agent tool target only reveals it in the Explorer if the tools panel is
  already open; the panel stays closed otherwise.
- **Side panels no longer grow on their own** — the left chat and right tools
  panels keep a fixed width (only an explicit edge drag changes it). egui was
  feeding the content rect's width (which a long path/diff/toolbar could make
  wider than the panel) back into the panel's width, so the panel expanded on
  every repaint — including repaints triggered by moving the mouse. Hover or
  repainting can no longer resize a panel.
- **Visible moving agent cursor** — desktop control now eases the agent's drawn
  cursor from its last position to each click target (and places it on the
  target on a read), so you can watch where it is pointing while it works.
- **Read-only text previews in the right panel** — clicking a readable non-code
  file (Markdown, logs, config, data, diffs, …) in agent chat opens a wrapped,
  selectable **Reader** tab in the right side panel instead of the editor; code
  files and files the agent edited still open in the centre editor. Clicking a
  successful edit tool's target also opens an **EditDiff** tab showing that
  call's changed lines (old/new for `replace_in_file`; before-state from the
  change ledger for `write_file`). Explorer clicks still always open the editor.
- **Composer attachments are large scrollable previews** — each attachment is a
  **256×256** tile in a horizontal gallery strip (drag or scroll sideways when
  there are more than fit). Image tiles show the aspect-correct thumbnail and
  click to the full-screen zoom/pan preview; text tiles show an icon plus a
  short contents snippet and click to open the file in the right-panel Reader.
  Text names appear only on hover in an immediate floating label; hover also
  lifts the tile and reveals a large-hit ✕.
- **Desktop-control pill only appears while in use** — it is hidden at rest and
  shows only while the agent has a live desktop target/cursor/click highlight
  (or briefly after disarming); the global kill-switch hotkey still works while
  it is hidden.
- **A file-type icon for nearly every file** — 42 new hand-drawn 24×24 glyphs
  cover Java, Kotlin, C#, PHP, Swift, Lua, Perl, R, Scala, Dart, Elixir, Erlang,
  Haskell, Clojure, F#, Zig, assembly, Julia, Solidity, GraphQL, Protobuf,
  Terraform, Nix, Groovy, Vue, Svelte, Astro, notebooks, Docker, Make, Git, env
  files, databases, archives, PDF, audio, video, fonts, diffs, LaTeX, keys and
  binaries, alongside the existing set. `Icon::for_file` also resolves
  extensionless standards (`Dockerfile`, `Makefile`, `.gitignore`, `.env`,
  `go.mod`, lock files, `LICENSE`, …); only truly unknown extensions keep the
  plain page.

### Fixed

- **`RUSH_DEMO_FILES` opens the split app module again** — the demo pointed at
  `app.rs`, which no longer exists after the module split, so the explorer stayed
  empty; it now opens `app/mod.rs`.
- **Open chat tabs are global, not per-project** — the top strip was built from
  the active project's sessions, so switching Home to a project without those
  chats (e.g. Lumen) made every tab vanish while the chats were still open.
  The strip now resolves `open_chats` across all projects' caches, stays put when
  you change projects, and clicking a tab from another project follows it (the
  project context/git/budget switch too). Closing another project's tab picks the
  next neighbour correctly.
- **No more cmd window flash on project clicks** — `ide-vcs` spawned `git`
  without `CREATE_NO_WINDOW`; from the GUI-subsystem `rush.exe` that creates a
  console window for each `git status`/`remote` call. All git commands now use
  `CREATE_NO_WINDOW`.
- **Selecting a project on Home no longer freezes the app** — clicking a
  project ran `load_sessions` (SQLite/legacy migration) and `refresh_git`
  (three `git` subprocesses) synchronously on the UI thread, so the whole window
  stopped responding while the lazy load ran. Project session metadata now loads
  on a worker thread via `ide_app::load_sessions_snapshot` (shown as a
  "Loading sessions…" spinner until it lands), and `refresh_git` runs in the
  background with stale-root results dropped. The UI thread no longer touches
  SQLite or spawns `git` on a project switch.
- **Home no longer fills with duplicate/demo projects** — repeated
  `RUSH_DEMO_FULL` runs added a new PID-named temp workspace under the display
  name "Aurora" every launch, and `sanitize_projects` only dropped temp names
  starting with `rush-`, so the Projects rail could show a dozen "Aurora" rows.
  Boot now removes any temp-rooted scratch/demo project that is gone or under a
  `rush-demo` root, plus the demo's fake `C:/demo/…` rows; the demo uses a stable
  `%TEMP%\rush-demo-full` root so repeat runs reuse one project. Project paths are
  also deduped case/separator-insensitively on Windows (`C:\Repo` = `c:/repo` =
  `C:\Repo\`), so opening the same folder a different way no longer creates a
  second entry.

### Removed

- **Dead public helpers** — deleted unused APIs found by a workspace-wide
  reference scan: `Core::{provider_runtime, add_account, remove_account,
  install_tools}`; `FoldConfig::with_percentages`; `McpToolAdapter::tool_name`;
  `TextBuffer::{save_as, set_path, can_undo, can_redo, insert_char}`;
  `Cursor::{move_line_start, move_line_end}`; `MultiCursor::set_primary`;
  `crash::write_dump`; `AccountPool::{set_strategy, soonest_available_in}`;
  `TurnManager::cancel_flag`; `Pty::is_alive`; `Style::is_plain`. No call sites
  existed in the workspace. `logbuf::len/is_empty` are test-only now. Also removed
  `RushApp::status` and its 64 write sites (the footer was gone; the only reader
  was the About update-check line, which now reports via the standard bottom-left
  success/error pill). `AgentMode::label` and `review_totals` fell out with it.
- **The egui `TextEdit` editor fallback** — `RUSH_TEXT_EDIT=1` and the
  `custom_editor` switch are gone; the custom rope-backed multi-cursor editor is
  the only editor. `paint_editor_gutter`/the fallback branch were deleted.
- **The JSONL/JSON session store and migration path** — SQLite
  (`sessions/sessions.db`) is the only session store. `replay_log`,
  `rewrite_log`, `log_line_count`, `from_config_with_root_jsonl`,
  `read_legacy_sessions`, `retire_legacy_files` and the legacy tests were
  removed. The one remaining `.json` on this machine was imported before removal
  (a `.pre-jsonl-removal.bak` copy is kept).

### Changed

- **Composer `+` with no open file** now opens a file picker to attach a text
  file as context instead of showing an "open a file" error pill.
- **Composer image chips are hover-first** — the thumbnail is shown alone until
  hover, when an animated border/background lift reveals a large-hit ✕ remove
  control (no filename); clicking the thumbnail opens the preview. The thumbnail
  fits inside its square chip without changing the image's aspect ratio. The preview
  starts small (42% size) and eases out to full size over 280 ms, supports
  **wheel zoom (0.5×–8×) around the pointer**, **drag to pan**, and
  **double-click to reset**; the ✕/Copy controls stay pinned to the screen, and
  a click anywhere outside the image/controls (or Esc/the ✕) closes it.
- **No orange focus ring around the code editor** — the custom editor reports its
  widget id through `EditorOut::focus_id`, and the app's foreground focus-ring
  pass skips it (the caret shows focus instead). Other keyboard-focusable
  controls keep their accessible focus ring.
- **Shared row-hover helper** — `app::widgets::row_hover` now owns the animated
  background/border/cursor used by Home project rows, Home session rows, the
  settings nav and Home actions, removing four near-identical hover blocks.
  `background_command` is reused for the daemon spawn/taskkill paths instead of
  duplicating `CREATE_NO_WINDOW` setup in `boot.rs`.
- **Home project rows have a soft hover effect** — hover now animates (140 ms)
  from the page background to `PANEL_ALT` with a faint border and a pointing-hand
  cursor, so the row is clearly interactive instead of the old near-invisible
  `PANEL` fill.
- **The GUI monolith is split into modules** — `crates/ide-gui/src/app.rs`
  (17.2k lines) is now `crates/ide-gui/src/app/`: `mod.rs` holds the shared state
  types, and `boot`, `update`, `agent`, `projects`, `sessions`, `files`, `lsp`,
  `git`, `review`, `home`, `chat`, `composer`, `panels`, `extras`, `settings`,
  `setup`, `modals`, `integrations`, `palette`, `demo`, `toast`, `format`,
  `keys`, `text`, `images`, `fs`, `terminal_style`, `transcript`, `widgets` and
  `tests` own the implementation. No behavior change; max file is ~1.2k lines.
  `docs/ARCHITECTURE.md` documents the map and “where to add X”. The same pass
  split `ide-agent/tools` into files/search/task/memory modules,
  `ide-agent/symbols` per language, `ide-agent/memory` into
  parse/vault/search/prompt, `ide-core/config` into lsp/models/project, and the
  custom editor into state/view.
- **Tab strips can be reordered by dragging** — chat tabs (top strip), editor
  file tabs, and the extras tool tabs all support drag-to-reorder. Grab a tab and
  drop it on another slot; the tab under the pointer gets an accent outline while
  you drag (cursor `Grabbing`). Reordering keeps the active chat/file/tool
  selected when it moves.
- **Chat-panel toggle moved into the Agent header** — the top bar no longer
  carries a chat icon. While a file is open the Agent header shows a new
  **`ChatPanel` icon** (a hand-drawn left-sidebar glyph with a collapse chevron,
  not the chat bubble) where the "Agent" label used to be; hiding the panel
  leaves a slim collapsed rail on the left with the same toggle to reopen it, so
  the editor's file tabs are never covered. `RUSH_DEMO_CHAT_CLOSED` and
  `shot-chat-closed.png` cover the collapsed state.
- **Help is a real reference now, with no version string** — the Help dialog was
  a seven-line list stamped `MIT licensed · v0.1`. It is now a two-column
  reference grouped into **Getting around · Agent · Panels & tools · Code
  navigation · Editing · Tips**, mirroring the **live** (possibly rebound)
  keybindings rather than a hardcoded subset, with a one-line orientation and
  tips for `@` mentions and attachments. The version/licence line is gone.
  `RUSH_DEMO_HELP` opens it (shot in the `home` group).
- **Release gates raised to match the grown feature set** — `check-gates.ps1`
  now budgets **500 ms warm startup** (was 300), **500 MB idle memory** (was
  300) and **1.5 s cold startup** (was 1.2). The editor gates (typing/scroll p95
  < 16 ms) are unchanged. Cold start is wgpu/Vulkan-bound (~350–370 ms typical,
  spiking to ~1.1 s under load; `RushApp::new` itself is only ~50–70 ms), and the
  old 300 MB figure was being met with no headroom on this host's Vulkan driver
  (idle wandered 285–345 MB run to run), so the budgets now reflect reality
  instead of flapping.
- **Plan moved above the composer** — the task plan is now a **collapsed strip
  above the composer** (`Plan 2/4 · <running step>` on a soft pill) instead of a
  card at the top of the transcript. Because it lives in the composer tray, the
  transcript's bottom padding grows with it, so recent history stays reachable.
  Clicking the strip opens a **floating popup** with the full step list (like the
  model picker).
- **Collapsible headers with the caret after the text** — `Thought …` and
  `Used N  Read, Edit` now draw the disclosure triangle **immediately after the
  label text** (egui's default is a leading icon) via `collapsible_row`.
- **One footer per turn** — the `model · time · tok/s` line is no longer printed
  under every tool-loop step; it appears **only on the turn's final assistant
  message**, so the intermediate "working" steps stay clean.
- **Tool-row file targets open in the editor** — clicking the path in a
  `read_file` / `write_file` / `replace_in_file` row opens that file in the
  editor (resolved against the active project); it stays muted until hover.
- **Context ring + cost in the agent header** — the old `1.2k in · 318 out`
  line is replaced by a **context ring** that fills with how full the model's
  context window is (amber past 85%), beside a compact `used · $cost` label.
  Cost is estimated from the conversation's input/output tokens and the model's
  prices (OpenRouter's catalogue, matched by exact `provider/model` then
  normalized name, with a small built-in family table as a fallback).
- **Context hover panel** — hovering the ring (or the `used · $cost` label)
  opens a floating panel that splits the context into **System prompt /
  Conversation / Tool schemas** with a fill bar, and shows the cost estimate and
  per-million rates. It stays open while the pointer is over it. The panel drops
  **under the indicator, filling the chat column**.
- **Retry after a failed turn** — while the provider rotates mid-turn the live
  block shows `Retrying · <reason>` (amber) instead of "thinking…"; when a turn
  ends in error the composer shows a **Retry chip** (`↻ Retry · <reason>`) that
  re-runs the last user message with one click. `RUSH_DEMO_RETRY` seeds it.
- **Editor tabs close like a browser** — the ✕ now sits **right next to the file
  name** inside the tab (previously it was a separate button off to the side),
  and clicking the tab body switches while the ✕ closes.
- **Editor line numbers match the code** — the gutter numbers are painted at the
  **same monospace size** as the code and vertically centred on each row, so they
  no longer sit high or drift relative to the text.
- **New graph notes pop in** — when the agent writes a memory note, its graph dot
  scales and fades in over ~0.4 s.
- **Memory graph polish** — **hubs are accent-tinted and leaves muted** so the
  structure reads at a glance; the dragged layout **persists** across restarts
  (`UiPrefs::memory_graph`, saved once per drag); hovering empty space **near an
  edge** names the two notes it links; and **arrow keys** walk the selection to
  the nearest node in that direction.
- **Chat transcript redesigned** — no more per-message cards: turns **float** on
  the panel. The `You`/`Assistant` labels and dots are gone; a **user turn is
  right-aligned with a soft highlight**, an assistant turn is plain and
  left-aligned. An assistant turn now shows a collapsible **`Thought <t>s`**
  reasoning block, the Markdown, a single **`Used N  Read, Edit`** collapsible
  grouping that step's tool calls (per-row icon/verb/target, `+A -R` for file
  edits, result on hover), and a **`model · time · tok/s`** footer. The live
  block shows a **live tokens/sec** estimate under the streaming text. The
  `idle` pill in the agent header is gone (only `working` shows mid-turn).
- **Diff lines are highlighted, not coloured** — accepted adds/removes now paint
  a full-width green/red **background** with the text left in the normal colour
  (unified and side-by-side both).
- **Per-message metadata** — `ide_core::Message` gains an optional
  `MessageMeta { model, reasoning, elapsed_ms, output_tokens }` (serde-default,
  so old sessions still load). The agent records the model, step duration, output
  tokens and reasoning on each assistant message, which is what drives the
  footer and the `Thought` block, and it persists in the session store.

### Fixed

- **Hardening pass — four crashes / corruptions found and fixed:**
  - **LSP `percent_decode` panicked on a malformed URI** — a `file://` URI with a
    `%` followed by a multi-byte char (e.g. `%aé`) sliced the string mid-character
    and panicked the language-server thread. Decoding now works on bytes.
  - **LSP `Content-Length` was trusted** — a bogus enormous header (e.g.
    `18446744073709551615`) made the client allocate gigabytes and abort. Framing
    now rejects anything over a 64 MiB cap.
  - **`apply_text_edits` treated the LSP UTF-16 column as a char index** — on a
    line containing an astral char (emoji, some CJK), applying a completion /
    format / rename edit landed one position early and corrupted the buffer.
    Positions are now decoded from UTF-16 units.
  - **Path sandbox was case-sensitive for `.git` / `.env`** — on Windows'
    case-insensitive filesystem, `.GIT/hooks/pre-commit` or `.ENV` slipped past
    the deny list; the check is now case-insensitive.
  Round-trip and fuzz tests cover all four (LSP edit apply/round-trip, framing,
  URI decode, path sandbox), plus new random-input fuzz tests for the VT terminal
  emulator, the diff engine, the highlighter, the symbol scanners and the memory
  parser.
- **Tool-row `+A -R` counts are honest** — a row now shows line counts only when
  the edit **succeeded** (a failed or denied write claims nothing), and
  `replace_in_file` multiplies by the occurrence count it reported, so an
  `all: true` replace over several matches adds up instead of counting one block.
- **Demo tool-row links pointed at a file the demo project didn't have** — the
  `RUSH_DEMO_FULL` transcript's `Read`/`Edited` rows referenced
  `crates/ide-gui/src/theme.rs`, so clicking them reported `can't open …`. The
  seeded project now includes `src/theme.rs` and the transcript points at it, so
  the click opens the file in the editor.
- **Editor line numbers drifted down long files** — the custom editor's gutter
  placed numbers at `row * line_height`, which slowly diverges from the galley's
  real row height after ~50 lines (each number drifting toward the gap between
  two rows). The gutter now reads each laid-out row's actual top (`Row::min_y`),
  so the numbers stay locked to their text, and the faint caret-line band was
  removed.
- **Composer spilled out of the chat panel at small widths** — the model label
  is now truncated to the room left after the effort label and send button, and
  the agent chat panel has a real minimum width (`CHAT_PANEL_MIN_WIDTH`, 320 px)
  instead of shrinking to 260 and pushing the send button off the tray.
- **Minimap painted the whole strip as "visible" for a short file** — the
  viewport box is drawn only when the document actually overflows the editor;
  a file that fits no longer fills the minimap with a full-height box.
- **Integrations silently lost keys on a blank config** — a config whose
  `providers` list was empty (e.g. one persisted as `Config::default()` by an
  older build) gave the Integrations flow nothing to connect to, so a pasted key
  could be dropped. `Config::load` now **backfills** the provider shells and the
  default skills dir when they are empty (persisting the repair), and
  `connect_integration` reports an unknown provider instead of silently
  discarding the key. A stale `rushd.exe` (only the GUI was being rebuilt) was
  re-serialising the config with an older `Config` and dropping newer fields; use
  a `--workspace` release build to keep the daemon in sync (documented in
  `AGENTS.md`).

### Added

- **Memory tab: graph-only with in-place preview** — the Memory tools tab is now
  the **graph** alone (the list view and its List/Graph toggle are gone).
  Clicking a graph node opens a **preview strip at the bottom** (title,
  description and the note body) instead of jumping to the editor and stealing
  focus; only the explicit **Index** button opens a file. The graph also gains an
  **`index` node** at its centre (linked to every hub) and no longer paints note
  titles on top of the dots — a label appears only on the hovered or selected
  node, keeping the graph readable.
- **The Memory graph is interactive** — nodes can be **dragged** (purely visual:
  positions live in the panel, never written to the notes), the wheel **zooms**,
  dragging empty space **pans**, and double-click (or the **Reset** button that
  appears once the view moves) restores the deterministic layout. Hovering a node
  grows it, highlights its edges to related notes, and labels its neighbours; the
  rest dims so connections stand out. Background click clears the preview.
- **Review actions moved to a footer** — *Side by side / Unified*, *Revert all*,
  *Apply all* and *Keep all* now sit in a bar pinned to the bottom of the Review
  panel, so the diff list gets the full height above them.
- **`RUSH_DEMO_FULL`: one-flag full UI tour** — seeds a real fake project on disk
  (Aurora: `Cargo.toml`, `src/agent.rs`, `src/tools.rs`, docs), a project memory
  vault, Home projects + a named session, a rich transcript (plan + tool cards),
  an open file in the editor and the Review tools panel — so every surface can be
  shown at once. Writes only to temp/config dirs.
- **Editor polish** — the custom editor now highlights the **matching bracket**
  next to the caret, selects the whole line on **triple-click** (double-click
  still selects a word), and draws a **draggable vertical scrollbar** on the
  right edge when the buffer overflows (click the track to jump, drag the thumb
  to scroll). All three are covered by unit tests.
- **Shortcut conflict warnings** — Settings → Controls now reports when a
  rebindable action shares a key with another (modifier order and case are
  normalised), e.g. "ctrl+s is bound to more than one action: save, close".
- **Provider request timeouts** — the OpenAI-compatible and Anthropic HTTP
  clients now fail fast on a dead endpoint: a 30 s connect timeout plus a 120 s
  **idle** read timeout (per-read, so a long stream that keeps sending stays
  alive). A stalled provider no longer hangs a turn forever; the timeout is
  retryable, so account rotation still kicks in.
- **Context-budget panel** — the agent now reports each request's rough
  composition (system prompt / conversation / tool schemas) as an `Estimate`
  event; the palette's **Context budget** opens a modal showing that split
  against the effective input budget, so you can see what is filling the context
  window. `RUSH_DEMO_CONTEXT` seeds it for screenshots.
- **Export logs** — the logs modal (palette → "Show logs") has an **Export logs**
  button that writes the current buffer to `<config>/logs/rush-logs-<ts>.log`, so
  a user can attach it to a bug report. Sharing stays opt-in.
- **Stop cancels mid-tool** — pressing Stop (Esc / the composer stop) now aborts
  the **tool currently running**, not just between steps: each tool executes
  under a select that races it against the cancel flag, so a slow file write, an
  MCP/network call, or a pending approval is dropped promptly. Works for both
  in-process and daemon (`agent_stop`) turns.
- **Per-path approvals** — the approval dialog's **"Always allow here"** records
  `<tool>:<path>` (the file's folder) in `Config::allowed_paths`, so a tool like
  `write_file` stops prompting for that directory while still asking elsewhere.
  Prefixes are slash-normalised and matched at a path boundary (`src` covers
  `src/main.rs`, not `src2`). Parsed into `ToolContext::allowed_paths`; the
  sub-agent inherits them.
- **Atomic multi-file apply + conflict detection** — the review now writes
  through `review_apply::apply_many`: it **preflights** every file (if one
  changed on disk since the review captured it, nothing is written and the
  conflict is named) and **rolls back** files it already wrote if a later write
  fails. A new **Apply all** button applies every reviewed file as one operation;
  per-hunk toggles use the same path so an external edit is detected instead of
  clobbered. Covered by five unit tests (clean apply, conflict abort, missing
  file, new file, rollback).

### Fixed

- **Dialogs no longer vanish on a stray click** — `modal_at` ignores backdrop
  clicks (only the X, a dialog button, or Esc dismisses), so a click anywhere
  else in the app leaves the dialog open.
- **Drag the window with a dialog open** — dragging the dimmed backdrop starts a
  window drag (`ViewportCommand::StartDrag`); the backdrop covers the
  borderless title bar, so this keeps the window movable while a modal is up.
- **No more daemon console window** - `rushd.exe` is a console-subsystem binary;
  the GUI now spawns it (and the `taskkill` used by daemon restarts) with
  `CREATE_NO_WINDOW`, so it runs quietly in the background instead of showing a
  terminal window.
- **Onboarding tool dropdowns stay clickable** - the Tools card's hover lift is
  a hover-only interaction, so it never consumes clicks meant for an Allow / Ask
  / Deny dropdown; the header still toggles the list.
- **Expanded tools card no longer highlights** - while the tool list is open the
  whole-card hover lift is disabled, leaving the list itself as the surface.

### Tooling

- **`rush-demo.bat`** — one double-clickable launcher at the repo root that runs
  the release build with the demo flags and a throwaway config dir
  (`RUSH_CONFIG_DIR=%TEMP%\rush-demo-config`). No argument gives the full tour
  (`RUSH_DEMO_FULL=1`); a single argument selects one demo, e.g.
  `rush-demo.bat memory` → `RUSH_DEMO_MEMORY=1`. It falls back to the debug build
  if the release one is missing and says how to build when neither exists.
- **Selective screenshots** - `scripts/look-shot.ps1` now takes `-List` (names and
  group aliases) and `-Only <name|group>[,...]` (e.g. `-Only images,composer`), so
  a visual check no longer has to capture all 24 shots. It also waits for the
  window to exist instead of sleeping a fixed 7 s, making each shot ~4 s faster,
  and parks the pointer outside the window so nothing is captured hovered.
- **CI green again on Rust 1.100 + pinned toolchain** — `rust-toolchain.toml`
  pins **1.100.0** (clippy + rustfmt) and the workflow installs the same tag, so
  a new upstream stable can't break `main` by itself. Fixed the 1.100 findings:
  `Stroke::new(…, …)` float literals are explicitly `f32`, `review_revert_file`
  uses `slice::fill`, and the unused `anyhow` workspace dep plus `thiserror`
  (ide-editor) / `tracing` (ide-lsp, ide-terminal) deps and the placeholder
  workspace `repository` field are gone.
- **Visual-check captures moved to `testing-images/`** — `look-shot.ps1`,
  `icon-shot.ps1` and `icon-zoom.ps1` now write/read there instead of the repo
  root, and `.gitignore` covers `testing-images/*.png` (the README stays
  committed). The stale root `shot*.png` / `crop-*.png` files were removed.

### Added

- **Agent memory ("second brain")** — durable, curated Markdown notes the agent
  writes and reads, in three stores: **preferences** (`<config>/memory/preferences.md`,
  injected in full), a **project vault** (`<root>/.rush/memory/`, committed,
  `index.md` injected with a size cap) and an **app vault**
  (`<config>/memory/vault/`, never injected, reached with `search_memory`). Notes
  are linked Obsidian-style with `[[slug]]`; hubs are just notes that members list
  in `hubs:`, and each hub's `## Notes` TOC plus `index.md` are regenerated
  between sentinel comments while authored prose is preserved. Four tools:
  `remember`/`forget` (**Ask**, and recorded in the change ledger so Review can
  revert them), `read_note`/`search_memory` (**Allow**). A **Memory** tools tab
  (Ctrl+Alt+M) lists the project or app vault and draws a deterministic read-only
  graph of hubs, members and `[[refs]]`. `UiPrefs::memory` (on by default) removes
  the tools and skips the prompt block when off.
- **Diff shows agent changes live + GitHub** - the Diff tab now rebuilds from the
  change ledger as the agent edits (before the turn's review modal), shows the
  current branch/remote and a **GitHub** button. The first GitHub action asks
  permission once; when allowed, Rush uses the signed-in **`gh`** CLI
  (`gh api user` for identity, `gh repo view --web`) and the repo's git remote.
  There is also a **Settings → General → Use my GitHub login** switch. Without
  permission the button just opens the public web page.
- **Browser tab works** - a URL bar (with scheme auto-detection), local dev-server
  shortcuts (`localhost:3000/5173/8080/8000`), a GitHub link and a Recent list.
  Pages open in the default browser.
- **Terminal fixes** - launching no longer freezes the UI (removed the blocking
  `powershell -Command exit` probe), output polls at ~20 fps so prompts appear
  without moving the mouse, and the terminal area now owns keyboard focus on
  click (auto-focus when opened) so typing works and shows a `click to type` hint.
- **Ctrl+Alt+E opens Explorer** (joining Diff/Browser/Terminal), and the blank
  tab shows the shortcut.
- **Per-file-type icons** - the explorer (and review list) picks a hand-drawn
  24x24 glyph by extension: JSON, YAML, Python, HTML, CSS, JS, TS, Rust,
  Markdown, shell, config, C/C++, SQL, XML, lock, log, text, CSV, Go, Ruby and
  images, with the plain page as fallback.
- **Four tools on the blank tab** - the options page now lists **Diff, Browser,
  Terminal, Explorer** only. The Review tab is titled **Diff** and the Files tab
  is titled **Explorer** (folder icon); Problems and Outline remain in the
  palette.
- **Explorer opens a real folder picker** - **Open folder…** launches the native
  Windows folder dialog and switches the project to the chosen folder instead of
  showing an inline text path with Open/Cancel.
- **Image attachments in the composer** - the composer's new image button (or
  pasting a bitmap while the field is focused) attaches a PNG/JPEG with a
  thumbnail chip and a close button. Clicking the thumbnail opens an animated
  full-screen preview (Esc or the backdrop closes it) with a **Copy image**
  action; sent images also render as clickable thumbnails in the transcript.
  Text and images can share one message, and an attached image travels
  as an `image` content block to Anthropic (`source.base64`) or OpenAI
  (`image_url` data URL). Image tokens get a small fixed estimate so base64 does
  not blow the input budget, and queued messages keep their images.
  `RUSH_DEMO_IMAGE` / `RUSH_DEMO_IMAGE_PREVIEW` / `RUSH_DEMO_IMAGE_SENT`
  capture the UI.
- **Success messages share the bottom-left pill** - connect, save, config
  export/import and revert now confirm with a sage-coloured check pill in the
  same bottom-left spot as errors (errors stay red/danger). The composer no
  longer draws an accent focus outline around its text field.
- **Manage models groups by provider first** - the outer group is the connected
  integration ("OpenCode", "Anthropic", ...) with the model vendor as a small
  label inside, so an aggregator's models stay under that provider.
- **Test projects are cleaned up** - `Config::sanitize_projects()` drops
  `rushd-project-...` names and temp `rush-...` entries at boot, so headless
  test runs no longer reappear on Home.
- **Model metadata** - opening Manage models (or connecting a provider) fetches
  OpenRouter's public catalogue for context windows, input/output modalities,
  `tools`/`reasoning` support and max output, cached in `Config::model_meta`.
  Direct providers match by normalized model name for modalities/capabilities,
  while context windows use exact `provider/model` data or family estimates
  (Claude 200k, Gemini 1M, Grok 131k, most others 128k). Manage-models rows show
  `context · in … · out … · tools · reasoning` with a detailed tooltip.
- **Larger dialogs + animated switches** - modal widths are scaled 12% (capped
  to the screen) and the integrations/model lists have a minimum height; model
  visibility toggles animate the track and knob.
- **Key-only integrations + vendor-grouped models** - the Integrations list is
  back to the simple searchable catalog (Connected / Popular / Services).
  Connecting a known service asks only for the **API key** (masked input, stored
  locally in `config.json`; existing env-var accounts keep working) — no base
  URL, model or rotation fields. Rush then fetches that provider's models and
  opens **Manage models**, which groups every connected provider's models **by
  model vendor** (Anthropic, OpenAI, xAI, Google, …) with a per-model visibility
  toggle. Models served through an aggregator (`anthropic/claude…` on
  OpenRouter) land in the vendor group, with a small provider tag when several
  integrations supply it.
- **Context folding + searchable archive** — the agent no longer drops old
  turns. Before each request it groups the transcript by user turn; above
  **92%** of the input budget (configurable) older groups are replaced by a
  compact archive block, keeping the system prompt, tools and the newest
  **5** groups verbatim (extra recent groups are kept while they fit the
  **10%** target). The full transcript is untouched and the model can pull
  details back with **`search_archive(query)`** / **`read_archive(id)`**. A
  provider context-length error folds to the floor and retries once.
  Settings → General exposes the toggle, trigger, target and kept-turn count.
- **Multi-language symbol index** — **`search_symbols(query, path?, kind?, limit?)`**
  returns `path:line`, kind and qualified name; **`read_symbol(id)`** returns
  that definition's current source (always re-read from disk, never stale).
  Dependency-free scanners cover **Rust, TypeScript/JavaScript, Python and Go**
  (functions, methods, classes, structs, interfaces, traits, constants, types);
  the index is per project root, lazily built, skips `target`/`node_modules`
  and friends, refreshes changed files on a throttled mtime check and
  immediately after an agent **`write_file`** / **`replace_in_file`**. On by
  default (`UiPrefs::symbol_index`).
- **`read_skill(name)`** — the system prompt lists skills; this tool loads a
  skill's full `SKILL.md` instructions on demand (no more catalog you cannot
  invoke).
- **Connected MCP servers in the system prompt** — each enabled server's name
  and optional one-line `description` are listed, pointing the model at
  `search_mcp_tools` / `describe_mcp_tool` / `call_mcp_tool` instead of
  injecting every schema. Reconnect refreshes the list.
- **Onboarding "Agent setup"** is a **three-page wizard**, ordered **Code map →
  Memory → Tools & MCP** (tools always last). Each page is a two-panel split
  with an **embedded illustration** on the left
  (`crates/ide-gui/assets/onboarding/{code-map,tools,memory}.png`, decoded with
  the `image` crate and cached as egui textures; hand-drawn vector diagrams
  remain as a decode fallback) and its explanation on the right. Steps use one
  consistent **switch** control; the Tools step's switch reveals the inline tool
  list with an **Allow / Ask / Deny** dropdown per tool (persisted in
  `Config::tool_permissions`, applied after `allowed_tools`). No Manage or
  Permissions buttons jump to other screens. Three small clickable dots replace
  the labelled pills; switches and cards animate on hover/toggle, and **step
  progress is saved** so leaving and reopening resumes. Re-openable from
  Settings → General and the palette; `RUSH_DEMO_AGENT_SETUP` (+
  `RUSH_SETUP_STEP`, `RUSH_SETUP_TOOLS`) captures it.

### Security / hardening

- **Symlink-safe sandbox** — `safe_path` now canonicalises the deepest existing
  ancestor of every path, so a symlink or Windows junction inside the workspace
  can no longer reach outside it (the lexical `..` check stays).
- **Windows MCP stdio commands** — a bare command is resolved on `PATH` for
  `.exe` / `.cmd` / `.bat`, and batch shims (e.g. `npx`) run through `cmd /C`,
  matching how Windows resolves them.

## 1.0.0 — 2026-12-07

- **v1.0.0 released** — published on GitHub
  (`Fe4rlessKirito/IDE/releases/tag/v1.0.0`); a real v0.1.0 install was upgraded to
  1.0.0 through `scripts/update.ps1` (checksum verified, binary hash matches).

### Tooling

- **`scripts/release.ps1`** — one command to bump the `[workspace.package]` version
  (`-Bump patch|minor|major` or `-Version x.y.z`), build, package, commit/tag/push,
  and publish the GitHub release with the zip + SHA-256 (`-NoGit`/`-NoPublish`/
  `-DryRun`/`-Force`). `package.ps1` now reads the version from the
  `[workspace.package]` section.

### Added

- **Context windows + auto budget** — `ProviderConfig::context_tokens` and a
  per-`provider/model` `Config::model_context` override resolve a model's context
  window (Anthropic 200k, others 128k default). The agent's input budget is now
  derived from it (`context − reply reserve`, minus 5% for estimate error); the
  **Input budget** setting defaults to **Auto** and can cap it, and Settings →
  General shows the model's window and the effective budget. `docs/CONTEXT.md`
  documents the folding + prompt-cache design (prefix-stable order, append-only
  growth, rare folds, Anthropic cache breakpoints).
- **Home session pagination + default update repo** — Home renders at most **50**
  session rows per page with a **"Show N more"** control (reset when the search
  changes), so huge histories don't build thousands of rows per frame. The in-app
  update check now defaults `UiPrefs::update_repo` to `Fe4rlessKirito/IDE` (the
  published release), so **Settings → About → Check for updates** works out of the
  box; the GitHub `releases/latest` API now returns `v1.0.0`.
- **SQLite session store (indexed, FTS5)** — sessions now live in
  `<sessions_root>/sessions.db` (one row per session + an FTS5 message index; WAL).
  Saving writes one row and indexes only **new** messages (no more rewriting the
  whole session per turn), and `Core::search_sessions` does indexed full-text
  search (title + message text) that Home uses instead of scanning every message.
  A legacy `.jsonl`/`.json` store is migrated on first load. **Lazy load**:
  opening a project fetches only session **metadata** (`SessionDb::load_meta`); the
  full message history is read with `Core::open_session` (and the daemon `session`
  method) when a chat is opened, then cached. `rusqlite` (bundled)
  is the one new native dep; the connection is wrapped in a `Mutex` because it's
  `Send` but not `Sync`.
- **v0.1.0 release published + updater verified on GitHub** — `v0.1.0` is live at
  `github.com/Fe4rlessKirito/IDE/releases/tag/v0.1.0`; `update.ps1 -Repo
  Fe4rlessKirito/IDE -Version 0.1.0` downloaded it, verified the SHA-256, and
  replaced `rush.exe`/`rushd.exe` (the replacement's hash matches the release).
  `package.ps1` now zips the `rush-ide-<version>/` folder (the old flat zip broke
  updates); `scripts/update-selftest.ps1` re-runs the flow offline.
- **Bundled sample project + "Open sample project"** — `examples/sample-project/`
  is a tiny Rust crate (excluded from the workspace build) with one intentional
  bug and TODOs to try the agent on; the palette's **Open sample project** opens
  it. `open_project_at(path, exact)` lets a nested folder be its own project
  rather than snapping to a containing project (the old heuristic broke opening
  the sample inside the repo).
- **Viewport-only editor layout** — `editor.rs` now highlights and lays out only
  the **visible line range** (computed from `scroll.y` and row height, cached by
  text revision + range). Caret/selection map through a `base_char` offset, caret
  reveal uses line math, and the highlight+layout is cached so repaint/scroll is
  cheap. At 10k lines: **typing p95 70 ms → 1.66 ms**, **scroll p95 ~2 ms** — both
  under the 16 ms §3 gate. The `RUSH_DEMO_TYPING` harness + `check-gates.ps1` gate
  it.
- **Editor galley cache + per-frame latency gate** — `EditorState` caches the
  visible-range highlight+layout (`CachedGalley`), invalidated on text/language/zoom
  change.
- **Release-gate harness** — `scripts/check-gates.ps1` launches the release app,
  reads the first-frame startup time the GUI now writes to `<config>/startup_ms.txt`
  (timed from process entry via `BOOT`), samples the idle working set, and fails
  past the §3 budgets (`-ColdMs 1200 -WarmMs 300 -IdleMb 300`). Measured here:
  cold **620 ms** ✅, warm **283 ms** ✅ (a fast single-shot daemon connect,
  `CoreClient::connect_once`, removed a ~1 s startup stall), idle memory
  **343 MB** ❌. The idle working set is the Vulkan driver — a **bare eframe window**
  (`ide-gui/examples/minimal.rs`) idles at **361 MB**, more than the full app, so
  the app contributes ~0; GL idles at 117 MB but renders black and DX12 is
  unavailable here; `desired_maximum_frame_latency = 1` (via the `egui-wgpu`
  workspace dep) trims ~17 MB. The memory gate needs a lighter driver (the GPU
  matrix) to re-measure.
- **Recent-projects ordering + per-file scroll restore** — Home's Projects rail
  now orders by most-recently-opened (`sort_recent`). Each open file's editor
  scroll offset is remembered (`UiPrefs::file_scroll`, keyed by path) and restored
  when the file is next opened; the offset is flushed on file close and on
  quit/close.
- **Project ignore rules** — `ProjectSettings::ignore` (in
  `<root>/.rush/settings.json`) hides names from the explorer, the palette's file
  search and find-in-files, on top of the built-in list. Exact names match
  case-insensitively; a `*`-prefixed rule is a suffix match (`*.log`, `*~`). The
  palette's **Ignore the active file** / **Ignore the active file's folder**
  append a rule and persist it.
- **Restore open files on launch** — `UiPrefs::open_files` / `active_file` record
  the editor's open files (and the active one) whenever that set changes; on the
  next launch Rush reopens them (existing text files, capped at 20) and re-focuses
  the active file. Skipped in the `RUSH_DEMO*` harness. Verified end-to-end: two
  launches with a shared config dir keep the file open.
- **Provider reads over the pipe (thin client)** — the daemon gains `models`
  (list a provider's models), `probe` (test connectivity **server-side**, so the
  API key never leaves the daemon) and `account_status` (per-account health),
  handled by `Daemon::dispatch_async`; `rushd` now holds the daemon behind a
  `tokio::sync::Mutex` so handlers can await. The GUI's model fetch and Test
  connection prefer the daemon and fall back to the in-process provider client. An
  end-to-end pipe test drives all three through a real named pipe.
- **Universal keyboard focus ring** — a single foreground pass
  (`paint_focus_ring` at the end of `update`) draws an accent ring around whatever
  control has keyboard focus, so even custom-painted controls (tabs, file/session
  rows, composer labels) are visible while navigating by keyboard. A headless test
  asserts the ring paints only when something is focused.
- **`docs/ACCESSIBILITY.md`** — the keyboard-only walkthrough for Home, editing,
  Settings and dialogs, the accessibility guarantees, and the automated coverage.
- **High-contrast theme + text scaling** — Settings → Appearance gains a **High
  contrast** toggle (pure-black surfaces, brighter borders/text, thicker focus
  strokes) and a **Text size** slider (0.8×–1.6×) that zooms the whole UI. Both
  persist in `UiPrefs` (`high_contrast`, `text_scale`) and re-apply live via
  `theme::apply_prefs`.
- **Keyboard-only focus tests** — headless tests assert Tab reaches buttons and
  text inputs and that **Escape releases focus** (no trap).
- **Stability soak harness** — `scripts/soak.ps1` loops until a time budget
  (default 30 min) runs out, each iteration running the perf-gated editor bench
  and a headless GUI launch under a rotating `RUSH_DEMO*` flag, and fails if the
  GUI exits early or any crash dump is written. `-Minutes` sets the budget.
- **In-app update check** — Settings → About (and the palette command **Check for
  updates**) queries the GitHub `releases/latest` API for the configured
  `owner/name` repository and reports "Update available: vX (you have vY)" or "Up
  to date"; the repository is stored in `UiPrefs::update_repo` (empty = disabled).
- **Accessibility pass** — every icon-only control is now **Tab-focusable**, draws
  a **visible accent focus ring** while focused, and is announced to screen readers
  with a friendly label (`Icon::accessible_label`). Headless tests drive Tab and
  Shift+Tab focus order across controls and assert icon buttons are
  keyboard-focusable.
- **Daemon transport hardening** — the pipe server now accepts **async handlers**
  (`serve`/`serve_one` take `FnMut(Request) -> Future`), and the transport is
  **fuzzed**: 500 randomised requests (unicode method names, 8 KB nested params)
  stream over a real named pipe with every response asserted to echo its request
  id in order, plus a malformed-line test proving a bad request is rejected
  without poisoning a later connection.
- **Headless UI snapshot tests** — `ide-gui` renders a modal off a default egui
  context, extracts the painted text from the `Shape::Text` galleys, and asserts
  the content and that two renders are identical; icons are asserted to paint as
  vector shapes with no missing-glyph boxes.
- **Structured log viewer** — tracing output is teed into a bounded in-memory
  ring (`ide-gui/src/logbuf.rs`) and the palette's **Show logs** opens a modal
  listing the recent lines; stdout is unchanged.
- **Per-project settings + multi-root** — a `<root>/.rush/settings.json`
  (`ide_core::config::ProjectSettings`) can override the default autonomy mode and
  input-token budget for one project and list **extra workspace roots**. The
  explorer renders extra roots alongside the project, and the palette's **Add
  folder to workspace** persists one. The budget is also carried to the daemon's
  turns.
- **Searchable Settings + config import/export** — the Settings nav has a search
  box that filters a settings index by label/keyword and jumps to the section; the
  palette can **Export config** / **Import config** (JSON), applying an imported
  config via `Core::apply_config` and re-applying UI prefs.
- **Onboarding when no provider is connected** — an empty chat with no usable
  provider key shows a "Connect a model provider" call to action that opens the
  Integrations connect view (instead of starter prompts that would fail).
- **Platform hardening (v0.6)** — panics now write a local dump under
  `<config>/crashes/crash-<ts>.log` (nothing is uploaded); the daemon's named
  pipe is created with `reject_remote_clients(true)` so only this machine can
  connect; and `scripts/update.ps1` downloads an unsigned release, **verifies its
  SHA-256**, and replaces `rush.exe`/`rushd.exe` (`-DryRun` verifies only).
- **Keybinding editor** — Settings → Controls lets you rebind Save, Close,
  Command palette, Find, Send and Toggle terminal; specs (like `ctrl+shift+s`)
  persist in `UiPrefs::keybindings` and are matched via `parse_key_spec`. Other
  shortcuts are listed read-only below.
- **Export a session** — the command palette's **Export session (markdown)** /
  **(JSON)** writes the active transcript (live `chat`, not just the saved copy)
  through a native save dialog; Markdown gives a title, per-role headings and
  fenced tool calls/results.
- **Session search finds message text** — Home's search now matches a session's
  title *or* the text of its messages, not just the title.
- **Scoped "always allow" approvals** — the approval dialog can mark a tool as
  always-allowed; the tool name persists in `Config::allowed_tools` and is sent
  to the daemon, so `Core::agent` treats it as `Allow` and it never prompts
  again (instead of the old blunt "switch the whole session to Auto").
- **Agent path sandbox + revert** — file tools refuse any path that escapes the
  workspace root or targets `.git/`/`.env*` (`safe_path`); **Review → Revert all**
  (or the palette's "Revert agent changes") restores every file the agent edited
  this turn to its pre-turn content via the `ChangeLedger`, deleting files it
  created, and reloads the open buffers.
- **LSP robustness** — completion items now carry the server's `detail` and
  documentation (shown inline / on hover); the server's **stderr is surfaced** as
  log status; and a crashed server **auto-restarts** (300 ms backoff) with every
  open document re-opened. The `fake-lsp` e2e test asserts completion detail/doc.
- **LSP navigation pack** — go to **type definition** (Ctrl+F12) and
  **implementation** (Ctrl+Shift+F12); **find references** (Shift+F12) in a
  floating list; **workspace symbols** (Ctrl+T, a searchable list whose results
  open the right file); and **code actions / quick fix** (Ctrl+.) that applies the
  server's workspace edits. All are in the command palette too. The `fake-lsp`
  e2e test now covers every one of these.
- **Editing polish** — Enter **auto-indents** (the line's indent, plus one level
  after `{`/`(`/`[`/`:`); typing `(`/`[`/`{`/`"` with no selection **auto-closes**
  the pair with the caret between; and files/folders **dropped on the window**
  open (a folder switches project).
- **Crash-safe backups + recovery** — dirty buffers are mirrored every ~2 s to
  `<config>/backups/`, and on the next launch Rush offers a **Restore / Discard**
  dialog for anything that was unsaved when it exited (e.g. after a crash or
  force-quit). Backups are removed on save, close, or a deliberate discard.
  Verified end-to-end: dirty a file, kill the process, relaunch → the recovery
  dialog lists it.
- **Large-file mode** — files over ~2M characters (the constant
  `LARGE_FILE_CHARS`) render as plain text with no minimap, because rich
  highlighting and the minimap both scan the whole buffer every frame; the
  breadcrumb shows `· large file (plain)`. Verified with a 2.05M-char synthetic
  file (`RUSH_DEMO_LARGE`).
- **Attach the active file to a message** — the composer's `+` adds the current
  file's contents as context (a removable chip above the field); send folds it
  into the user turn inside an `<attachment name="…">` block, capped at 24k
  chars, so the agent sees the file without a manual copy-paste. File-only for
  now (selection and a file picker come in v0.2). `RUSH_DEMO_ATTACH` seeds it.
- **In-file find/replace** — **Ctrl+F** opens a find bar (and **Ctrl+H** adds a
  replace row). Case-insensitive, non-overlapping matches are highlighted in the
  editor and counted (`3/49`); **Enter**/**F3** go to the next match,
  **Shift+Enter**/**Shift+F3** to the previous, **Esc** closes. **Replace** /
  **All** edit the active buffer (marking it dirty and re-syncing the language
  server). `RUSH_DEMO_FIND` seeds it for the screenshot harness.
- **Unsaved-changes protection** — closing a dirty file (Ctrl+W, the tab ✕) now
  asks **Save / Discard / Cancel** instead of silently dropping edits, and
  quitting with unsaved files shows a **Save all / Discard all / Cancel** prompt
  (`CancelClose` intercepts the window's close request). The `RUSH_DEMO_UNSAVED`
  flag seeds the dialog for the screenshot harness.
- **New project** — a clear **New project** row on Home opens the native folder
  dialog (create + name the folder there), then a small dialog adds it as a
  project named after the folder, with an optional rename. Adds the `rfd`
  dependency for native file dialogs.
- **Task plans** — the agent can call a new `todo_write` tool to keep a
  structured plan (pending / in_progress / completed, with a present-tense
  `active_form`). The plan renders as a checklist card above the conversation,
  with a done/total count; completed steps are struck through, the running step
  is accented. Per chat, and rebuilt from history when a session is resumed.
- **Sub-agents** — the `task` tool lets the agent delegate a self-contained
  subtask to a focused sub-agent with its own context and bounded steps. The
  sub-agent shares the workspace root, approval gate and change ledger, but gets
  no `task` tool of its own, so it cannot recurse. Its final report is returned
  as the tool result.
- **LSP foundation** — new `ide-lsp` crate: a minimal stdio JSON-RPC client
  (`Content-Length` framing, request/response id correlation, replies to
  server-initiated requests), the `initialize`/`initialized` handshake,
  `didOpen`/`didChange`/`didClose` full-document sync, and a `publishDiagnostics`
  stream typed as `Diagnostic`/`Severity`.
- **LSP integration** — the editor now launches a language server for the active
  project (defaults for Rust, TypeScript, Python and Go; configurable via
  `Config::lsp_servers`), keeping one server alive on a background thread and
  switching by file language. Open files are synced on open, debounced edits,
  save and close. A new **Problems** tools tab lists diagnostics by file with
  click-to-jump, and the editor toolbar shows per-file error/warning counts.
- **LSP navigation** — hover, go-to-definition and completion requests
  (`textDocument/hover|definition|completion`) with matching client capabilities.
  Editor shortcuts: **F12** definition, **Ctrl+Space** completion (a floating
  list that inserts at the cursor), **Ctrl+Alt+H** hover (an inline card).
  **Settings → Languages** lets you enable/edit/add/remove language servers and
  reload them.
- **Packaging & installer** — `scripts/package.ps1` writes a per-file
  `SHA256SUMS.txt` and a zip `.sha256`, and builds an NSIS installer from
  `installer/rush.nsi` when `makensis.exe` is on `PATH`. Binaries ship unsigned
  (code signing was removed). Docs in `docs/PACKAGING.md`.
- **`rushd` daemon protocol + agent turn streaming** — new `ide_server::proto`
  layer on the named-pipe transport: `dispatch` runs typed methods against a
  `Core` (`ping`, `config`, `providers`, `skills`, `tool_count`, `projects`,
  `open_project`, `sessions`, `create_session`, `session`, `save_session`,
  `save_messages`; failures come back as `Response::error`). A `Daemon` owns the
  `Core` plus a `turns::TurnManager` and adds the turn protocol — `agent_start`
  spawns the agent run on the runtime (with the requested mode) and returns
  immediately, `agent_poll` returns the buffered `AgentEvent`s, the final
  history and a `done` flag, and `agent_stop` cancels. `AgentEvent` is now
  serializable. The `rushd` binary boots one `Daemon` behind a mutex and serves
  each client on its own task, so several connections can be open at once; the
  transport gained a `serve` loop and end-of-stream reporting. Covered by unit
  tests plus end-to-end `CoreClient`↔`Daemon` pipe tests, including turn-control
  polling.
- **Approvals over the daemon pipe** — Ask-mode tools approve round-trips: the
  turn manager owns the agent's approval channel, `agent_poll` surfaces a
  blocked tool as `approval: { tool, path, preview }`, and a new `agent_approve`
  request answers it (the GUI shows the usual approval dialog and sends the
  decision back). Stopping a turn also denies a pending approval so the tool
  unblocks. Covered by a turn-manager approval test.
- **Reattach to a running turn** — the daemon journals every event of a turn and
  `agent_poll` takes a cursor (`since`), so a client that connects late replays
  the whole turn from `0`. New `agent_status` returns `{ active, project_id,
  session_id, input }`, and on startup the GUI attaches to a still-running turn:
  it restores the chat (including the just-sent user message), marks the UI busy
  and resumes streaming. Closing and reopening the window mid-turn now keeps the
  turn running instead of losing it. `agent_start` refuses a second turn while
  one is live. Verified end-to-end by starting a hung turn, killing the GUI and
  relaunching it against the same daemon.
- **Daemon on by default** — agent turns run in `rushd` out of the box: the GUI
  connects/starts it **before** any project/session work (so both sides agree on
  state) and falls back to in-process if `rushd` is missing. `RUSH_DAEMON=0`
  forces in-process; the `RUSH_DEMO*` visual harness stays in-process for
  deterministic shots. Runtime MCP changes push the config and restart the daemon
  so its turns see them; provider probes and model listing stay in-process (that
  `Core` is the config source and is always fresh).
- **Daemon-backed agent turns + session persistence in the GUI** (opt-in via
  `RUSH_DAEMON`) — when set, the GUI runs each turn in the `rushd` daemon over
  the named pipe (`start_turn_daemon` drives `CoreClient` on a background thread
  and forwards events to the same `UiMsg` channel as the in-process path), and
  surfaces an error if the daemon is unreachable. It also keeps a persistent
  `daemon_client` connection so session listing, creation and message saves go
  through the daemon too (`project_sessions`/`new_session`/`persist_messages`,
  falling back to the in-process `Core`). If the pipe is not already served the
  GUI starts `rushd` itself (`connect_or_spawn_daemon`), so `RUSH_DAEMON=1` works
  without starting the daemon by hand. Config edits are pushed to the daemon
  (`set_config`, which rebuilds its providers), so key/provider changes reach
  running daemon turns; provider probes and live MCP connects still use the
  in-process `Core`.
- **Side-by-side diff** — the Review view can toggle between unified and
  two-column diff (`render_hunk_side_by_side`), with removed lines on the left
  and added on the right; context appears on both sides.
- **Custom editor undo/redo + clipboard** — the opt-in multi-cursor editor now
  has **Ctrl+Z** undo and **Ctrl+Y / Ctrl+Shift+Z** redo, with **Ctrl+C/X/V**
  copy/cut/paste. Undo is edit-group based: one multi-caret edit is one undo
  step, consecutive typing is coalesced, and the history is capped.
- **The custom multi-cursor editor is now the default** — the app's own editor
  surface (syntax-highlighted galley, internal scrolling, line-number/diagnostic
  gutter, multiple carets) replaces the egui `TextEdit` for the main editor;
  `RUSH_TEXT_EDIT=1` falls back. Pointer input now anchors a selection on drag
  (previously the caret collapsed every frame), double-click selects the word,
  IME commits insert text, the current line gets a faint highlight band, and the
  minimap is click-to-scroll.
- **Custom multi-cursor editor** (opt-in via `RUSH_CUSTOM_EDITOR`) — a custom
  editor surface that renders the syntax-highlighted galley with its own
  scrolling and a line-number/diagnostic gutter, plus multiple carets and
  selections. Typing, enter/tab, backspace/delete, arrows/home/end, word
  motions, shift-selection, Ctrl+A and **Ctrl+Alt+Down/Up** (add cursor) all
  apply at every caret. (Was opt-in; now the default — see above.)
- **Editor gutter** — line numbers in a left margin, aligned via the text
  galley's rows (wrapped lines are numbered once), with a coloured dot on lines
  that have an LSP error/warning and a subtle highlight on the cursor's line.
- **Multi-cursor engine** (`ide-editor::MultiCursor`) — a rope-backed model that
  edits at several carets/selections at once (insert, backspace, delete,
  add/remove cursors), with edits applied high-to-low and carets recomputed.
  Unit-tested; wiring it into a custom widget is the next step.
- **Editor minimap** — a scaled overview of the file in a strip beside the code:
  one bar per line, a viewport box showing what is scrolled into view, and
  error/warning lines tinted red/amber from the LSP diagnostics.
- **LSP editing** — signature help (`Ctrl+Shift+Space`, inline card), a document
  **Outline** tab listing symbols with click-to-jump, **format document**
  (`Shift+Alt+F`, applies the server's `TextEdit`s) and **rename symbol**
  (`F2`, a small dialog that applies a `WorkspaceEdit` across open buffers and
  files on disk).
- **LSP end-to-end test** — a tiny fake language-server binary is spawned as a
  real child process by an integration test that drives the client through
  `initialize`, diagnostics, hover, definition, completion, signature help,
  document symbols, formatting, rename and shutdown.
- **MCP tool discovery** — MCP servers with more than 12 tools are now hidden
  behind three meta-tools (`search_mcp_tools`, `describe_mcp_tool`,
  `call_mcp_tool`) backed by an in-memory catalog captured at connect time, so
  their full schemas are no longer sent on every request. Small servers keep
  direct injection (better tool use, one fewer round trip). `call_mcp_tool`
  validates required arguments and returns the current schema on a mismatch.
- **Token usage readout** — the agent now captures provider usage (input/output
  plus cache read/write) per turn instead of discarding it, and shows a compact
  `1.2k in · 318 out` line in the agent header. Each request also logs a rough
  size estimate split into system / conversation / tool-schema tokens, as the
  baseline for the context-economy work.

### Fixed

- **Tool permissions** — tool calls now resolve an explicit autonomy mode
  (`PermissionMode`: **Plan / Ask / Auto**) at the call boundary, and tools
  without an explicit policy — including freshly connected **MCP tools** —
  default to **Ask** instead of **Allow**. Plan mode can no longer run a mutating
  MCP tool (previously `Allow` tools skipped the approval gate entirely);
  read-only built-ins and `todo_write` stay `Allow`; sub-agents inherit the
  caller's mode. Adds tests for Plan-denies / Ask-prompts / Auto-applies and the
  unclassified-tool case.
- **Chat tabs** — the top strip now tracks **open chats** (`open_chats`), so
  every tab switches on click and carries an **✕** to close it. Switching is
  fixed for chats that share a title (tab ids are per session, not per title).
  Closing a tab keeps the chat on Home; closing the active tab moves to a
  neighbour; closing the last one returns Home.
- **Newer OpenAI models** — the OpenAI-compatible client now adapts to the
  GPT‑6 / o-series parameter rules: on the documented 400s it retries with
  `max_completion_tokens` instead of `max_tokens`, and adds
  `reasoning_effort: "none"` so function tools work on Chat Completions. Verified
  live against `gpt-6-luna` and `gpt-4o-mini`.

### Changed

- **CI enforces clippy** — `.github/workflows/ci.yml` now installs the clippy
  component and runs `cargo clippy --workspace --all-targets -- -D warnings`
  before the build. The workspace is clippy-clean (0 warnings).
- **Idle memory brought under the §3 gate** — dropping egui's bundled **emoji
  fonts** (NotoEmoji + emoji-icon, several MB of face data + atlas) cut the idle
  working set from **343 MB to 285 MB** (budget 300 MB). `scripts/check-gates.ps1`
  now reports **GATES OK** (startup 532/259 ms, memory 285 MB, typing p95 3.1 ms,
  scroll p95 2.8 ms). Rare emoji fall back to the UI face; normal text/icons are
  unaffected (verified by screenshot).
- **GUI boots a thin core in daemon mode** — `Core::boot_thin` builds config +
  skills but **no provider runtimes**; the daemon owns providers (turns, models,
  probe, account status). The GUI builds providers (`reload_providers`) only if
  the daemon turns out to be unavailable and it must run in-process. The onboarding
  key check reads config/env (`Core::provider_has_key`), not the provider pool.
- **Daemon is the sole provider owner in daemon mode** — the GUI's model listing
  and Test connection no longer fall back to an in-process provider client when
  the daemon is enabled; they go only over the pipe (`models`/`probe`). The
  in-process provider client is used only with `RUSH_DAEMON=0` / the demo harness.
- **Session store is now an append-only log** — each project writes
  `sessions/<project>.jsonl` (one `Session` per line); the list is rebuilt by
  replaying the log (last write per id wins), a legacy `.json` array is migrated
  on first load, and the log is compacted once it outgrows the live session count.
- **Command palette file mode** — a non-empty query now also lists project files
  matching by name (ignoring `target`/hidden dirs, capped) and opens the selected
  file, alongside the command matches.
- **Incremental LSP document sync** — the client now reads the server's
  `textDocumentSync` kind and, for servers that support it (rust-analyzer,
  pyright, gopls, tsserver), sends **range-based `didChange`** instead of the
  whole document on every debounced edit. The GUI keeps the last-synced text per
  file and diffs it into one range replacement (common prefix/suffix, with
  char→UTF-16 positions); servers that only do full sync still get the whole
  document. Covered by a `SyncKind` unit test, a `diff_change`/`position_in`
  unit test, and the fake-server e2e test.
- **Rope-backed editor storage** — open files are now stored in
  `ide_editor::TextBuffer` (a `ropey` rope) instead of a `String`. The custom
  editor inserts/removes/replaces by char index through the rope, motions use the
  rope's line/char APIs (no whole-text scan per keypress), and the
  highlighter, minimap, find/replace and LSP sync read `buffer.text()`. (The
  egui `TextEdit` fallback materialises a string for the frame and writes it
  back.) This lands the last "own rope editor core" roadmap item.
- **Code signing removed** — the supported distribution is the **unsigned
  portable zip + SHA-256 checksums** (`scripts/package.ps1`), verified end to end
  (the extracted app runs and auto-starts its bundled `rushd.exe`). Trusted
  signing needs a purchased certificate and a self-signed cert doesn't clear
  SmartScreen, so `scripts/sign.ps1` and the `-Sign` flag were **deleted**; the
  free NSIS installer still builds when `makensis` is present.
- **Editor-first layout** — opening a file gives a **three-pane workspace**:
  the **agent chat on the left**, the **editor in the centre**, and the **file
  explorer (a real folder tree) on the right**. The explorer tree expands and
  collapses folders, highlights the active file, and reveals a file's ancestors
  when it is opened. A **chat-panel toggle** in the top bar (shown while a file
  is open) collapses/expands the left chat panel; with no file open the chat is
  the centre surface. The right panel keeps its multi-purpose tabs (explorer,
  search, git, terminal, browser, problems, outline). The blank tab's "Open
  file" option is now "**Explorer**", and the `SidebarTab::Editor` tools tab is
  gone.
- **Context** — oversized tool results are capped (~24k chars) in the
  request view only; the saved history and transcript keep the full text. This
  stops one large file read or MCP dump from dominating a turn.
- **Input budget** — the agent assembles each request within a token budget
  (selectable in **Settings → General**: 16k–128k, default 48k, persisted as
  `UiPrefs::input_budget_tokens`); when history exceeds it, the oldest turns
  are dropped at a user boundary (never splitting a tool call/result) and a short
  "earlier conversation omitted" note is prepended. The saved conversation is
  untouched, so long sessions keep working without losing the transcript.
- **Home** — reworked to match the reference layout: the search bar sits above
  the columns (placeholder `Search sessions in <folder>`), a projects rail on the
  left with a **folder-plus** in its header for creating a project, and the
  session list on the right. Projects and sessions now show a **letter avatar**
  tinted by name; the selected project is highlighted; **New session** is a
  bordered icon button.
- **Settings** — now a full-window, two-pane page (left nav · content) with
  **General, Appearance, Controls, Extensions, Skills, About**. It is
  general-only: providers, models and API keys no longer live here (they are in
  the model picker's Integrations manager). MCP servers and skills moved to
  their own nav sections. Preferences persist in `Config.ui`: reopen last
  project, show the side panel, default autonomy mode, reduce motion. The old
  provider-editing dialog is gone; base URL, default model, rotation and **Test
  connection** now live in the Integrations connect view.
- **Side panel** — opening and closing the tools panel slides it in and out
  (~150 ms ease), animating its width instead of snapping. **Reduce motion** in
  Settings → Appearance disables it.
- **Integrations manager** — the model picker's `+` opens a catalog of
  connectable services
  (Anthropic, OpenAI, OpenRouter, Google Gemini, GitHub Copilot, Ollama, Nvidia,
  Baseten, Together, Groq, DeepSeek, Fireworks, xAI, Mistral, Cerebras,
  Perplexity). Search filters the list; connecting one adds its provider + the
  API-key env var, then loads its models. No accounts — the key itself stays in
  the environment; only the variable name is stored.
- **Manage models** — the model picker's sliders button opens a manager that
  lists every model **grouped by provider** with a collapsible header and an
  on/off switch. Switches hide/show a model in the normal model selector
  (persisted as `hidden_models` in config). The list is fetched for every
  connected provider, so it shows more than the active provider's models.
- **Composer cleanup** — removed the scope label (`workspace` / file name) and the
  empty-state placeholder; the input, model selector and effort selector share one
  font and size (14px), and the model/effort text is the same muted style. The
  whole app prefers Segoe UI Variable on Windows 11 (falling back to Segoe UI).
  The action row is a fixed-height centred row, so the attach `+` lines up with
  the labels and send button instead of riding high.
- **Reasoning picker** — the effort selector is a borderless label (no icon or
  chevron) that opens a compact list (Low / Medium / High) with the current level
  checked; it stays anchored next to the composer control. The model picker now
  opens in the **middle of the window**. Both selectors sit close together and
  gain a soft background on hover (and while their menu is open), which replaces
  the chevrons as the affordance.
- **No "account" language** — the app requires no account. Provider credentials
  are labelled **API keys** everywhere (Settings, empty states, errors), and
  **Manage models** now opens Settings to add a key when a provider has none
  instead of showing an "add an account" error.
- **Tab strip stays put** — the side-panel tabs are a single horizontally
  scrolling row: many tabs no longer widen the panel, never wrap, and never run
  off-screen. The `+` and the panel toggle are pinned to the far right. Closing
  the last tab closes the panel, and a persistent toggle at the top-right (under
  the top bar) reopens it.
- **Chat-first layout** — the agent conversation is now the main surface (centre),
  the top strip is a tab per recent chat with a `+` for a new one, and the tools
  live in a **right-hand side panel with its own browser-style tabs**. Each tab
  has a name, an icon and its own ✕ to close; the box-less **`+` just opens a
  blank tab**, and that blank tab's canvas *is* the options page — Review ·
  Browser · Terminal · Open file, each with its shortcut. Choosing one turns the
  blank tab into that tool. This replaces the centred Files/Search/Git/Tools strip
  and the old right-docked conversation; a chat no longer starts on a Files tab.
- **Even spacing** — the global item spacing is now uniform horizontally and
  vertically, and the tool tab strip uses one consistent gap between controls.
- **Rounded, flat panels** — the top bar and the tools panel are now rounded
  cards sitting on the app background, and the composer drops its outline. All of
  the hairline separators around them are gone: the lines under the top bar, over
  the docked composer, along the tools panel, and the divider next to the home
  button. Surfaces stay flat fills — only the corners are rounded.
- **One main surface card** — the whole chat area is now a single rounded, flat
  card covering the entire background region (matching the top bar and tools
  panel). The transcript scrolls on it, and the composer sits on an opaque tray
  at the bottom so messages slide *behind* it instead of stopping above it
  (bottom padding lets the last message scroll clear). The same card + tray is
  used on the welcome screen.
- **Full-height tools panel** — the tools panel card runs the full height of the
  window instead of stopping after its content.
- **Rounded window** — the borderless window now has rounded corners on Windows
  11, applied through the DWM `DWMWA_WINDOW_CORNER_PREFERENCE` attribute (so the
  corners are smooth and the desktop shows through). A maximized or fullscreen
  window keeps square corners automatically.
- **Cleaner composer** — removed the autonomy-mode chip (the "Ask" control) from
  the composer action row; the model and effort selectors and the scope label are
  now borderless text (no filled boxes or outlines), and the send arrow was
  shrunk to a 15px glyph in a 28px circle so it no longer dominates the row.
- **Text is not selectable on controls** — labels inside clickable buttons and
  tabs no longer start a text selection (globally). The agent conversation is the
  one exception, where transcript text stays selectable to copy.
- The blank tab's canvas drops its "New tab" heading and subtitle; it is just the
  four options.
- **The tools panel belongs to each chat** — every conversation keeps its own
  open files, active tab, searches and terminal shell, swapped when you switch
  chats. It is hidden on Home, which has no side panel.
- New icons: a globe (Browser) and a panel (tools toggle).
- **Lighter icons** — the shared stroke dropped from a 2-unit to a 1.5-unit width
  on the 24px grid, so glyphs read thinner instead of chunky.
- **Simpler welcome** — the empty chat shows only the composer, docked near the
  bottom; the "What are we building?" heading, its subtitle and the four quick
  chips are gone.
- **UI overhaul** — stripped the top-bar brand cluster (logo, "R… Rush", "no
  account") and the right-hand text buttons (`Ctrl+P`, Save, Settings). The chrome
  is now a single drawn top bar (home · chat tabs · tools-panel toggle ·
  window controls). Home and the composer are centered.
- **Windows are dialogs now** — Settings, Review, Approval, Help, the git diff
  and the command palette render as centered, non-movable modals with a dimmed
  backdrop instead of draggable windows. Dropdowns (model picker) get a milder
  scrim.
- **Consistent icons** — every glyph is authored on a 24x24 grid with a uniform
  2px stroke (the Lucide/Feather convention), software-rasterized on a 128px
  canvas with analytic coverage and downsampled to the shared `icons::GLYPH`
  size (18px), so thin strokes and small details stay smooth; the results are
  cached as tinted textures. Added shared `primary_button` / `ghost_button`
  styles so buttons match across panels. A dev gallery (`RUSH_DEMO_ICONS`,
  `scripts/icon-shot.ps1`) lays every glyph out at 128px. Removed the last
  brand marks (the starburst glyph is gone).
- **Custom title bar** — the window is now borderless (no OS title bar) with a
  drawn title bar: home at the top-left, classic minimize / maximize / close at
  the top-right, and drag-anywhere to move it.
- **Status bar removed** — the bottom footer (cursor position, char/token count,
  model, mode) is gone; the review dialog auto-opens after a turn and can be
  reopened from the palette.
- **Error pill** — failures (open/save, git, provider, MCP, terminal and field
  validation) now surface as a dismissible pill in the bottom-left corner that
  fades after a few seconds, instead of vanishing with the removed footer.
- No accounts anywhere: the product only connects the user's providers, MCP
  servers and skills.

## 0.1.0

First usable release. A native Rust desktop IDE centered on a headless core.

### Added

- **Providers** — OpenAI-compatible and Anthropic clients with streaming tool
  calls; per-provider key pools with `sticky`, `round_robin`,
  `least_recently_used` and `weighted` rotation, cooldowns, and automatic
  failover on 429/5xx/timeout including mid-stream.
- **Agent** — think → tool → observe loop with `read_file`, `write_file`,
  `list_dir`, `replace_in_file`; path confinement; interactive approval gate.
- **MCP** — JSON-RPC clients over stdio and Streamable HTTP; tools namespaced as
  `server__tool` and merged into the agent's tool set.
- **Skills** — `SKILL.md` discovery with YAML frontmatter; catalog injected into
  the agent's system prompt.
- **Editor** — multi-file tabs, dirty markers, syntax highlighting (Rust, JSON,
  TOML, Markdown), rope buffer core with inverse-edit undo/redo.
- **Git** — branch, changed files, per-file diff, stage/unstage, commit.
- **Sessions** — per-project persistence, resumed on launch; recent project is
  reopened automatically.
- **Settings** — edit provider base URL / default model / rotation, test a
  provider's connectivity, edit env-var keys, add/remove MCP servers.
- **Command palette** (`Ctrl+P`).
- Markdown-rendered assistant messages.
- Agent-first chat surface: collapsible tool-call rows with human verbs,
  "Thought for Ns" reasoning disclosure, diff-first result summary, autonomy
  modes (Plan / Ask / Auto, `Shift+Tab`), tiered approval with "Always allow",
  `Esc` interrupt, queued messages, and a context/model/token status line.
  Design informed by the 2026 agent-UI pattern set (Cursor, Zed, Devin, Manus,
  OpenCode).
- **Reviewable edits** — every mutating tool records the file's pre-edit
  contents; after a turn the changes open in a **Review** window with a
  line-level diff and **Keep / Undo per hunk** (plus Keep file / Revert file /
  Keep all). Undo rewrites the file from its base deterministically, so hunks can
  be toggled in any order. Backed by a dependency-free Myers line diff in
  `ide-core`. A `N changed` button in the status bar reopens the review.
- **Integrated terminal** — a real PTY (`portable-pty`) running PowerShell/cmd
  (`$SHELL`/`$RUSH_SHELL` elsewhere) with a hand-written VT screen: SGR colours
  (16/256/true-color), cursor addressing/movement, erase, scrollback, and
  automatic replies to ConPTY's device-status queries. Toggle with
  `Ctrl+\`` or the toolbar icon; click to focus and type. New `ide-terminal`
  crate (9 screen tests + 1 live-PTY test).
- **Find in files** — a project-wide search over the project with a case toggle,
  skipping `.git`/`target`/`node_modules` and other heavy dirs (capped at 400
  hits). Results show `path:line  preview`; clicking one opens the file and
  jumps to the line (scroll offset + cursor placement).
- **Theme** — warm dark palette (near-black browns, terracotta accent), serif
  display face for headings, hand-drawn vector icon set (no icon font, no
  Unicode glyph fallbacks), rounded cards/pills, and a tuned scroll bar.
- **Home / conversation surface** — centered welcome with a serif "What are we
  building?", starter chips, and a centered composer (attach, model · effort
  picker, send/stop). With no file open the conversation fills the window; a
  file open docks it beside the editor.
- **Editor chrome** — breadcrumb path, dirty tab markers, and a live
  `Ln, Col` / language / char / token status bar.
- `rushd` headless daemon stub.

### Tooling

- `docs/GETTING_STARTED.md` — user-facing setup, keybindings, agent safety,
  LSP/MCP, troubleshooting; `README.md` refreshed to match the current app.
- `cargo test -p ide-editor` — includes a **property test** that runs 3,000 random
  insert/remove/replace edits and asserts the rope `TextBuffer` matches a plain
  `String` model exactly (data-integrity check for v1.0).
- `cargo run --release -p ide-editor --example editor_bench` — storage benchmark
  (rope `TextBuffer` vs a flat `String`); `--check` (or
  `scripts/check-perf.ps1`) enforces the perf budgets and exits non-zero.
- `.github/workflows/ci.yml` — windows-latest CI: build all targets, `cargo test
  --workspace`, then the perf gate.
- `docs/V1_ROADMAP.md` — the v0.1 → 1.0 plan: release gates, milestones
  (editor perf, LSP maturity, agent trust/review, sessions/settings, daemon &
  platform hardening, accessibility, stabilization), open decisions, and the 1.0
  acceptance checklist.
- `cargo test --workspace` — 60 tests.
- `cargo run -p ide-agent --example m9_estimate` — offline estimate of the
  input-token share spent on tool schemas (direct MCP injection vs discovery),
  using the real `RequestEstimate`.
- `scripts/package.ps1` — release build + zip under `dist/`.
- `scripts/look-shot.ps1` — `PrintWindow` screenshots of the running app
  (home, wide conversation, editor+agent, review, terminal, search) for visual
  checks.

### Known gaps

- Editor is egui's multiline widget with a highlighting layouter; the rope core
  is not yet rendered by a custom widget (no multi-cursor, no inline
  diagnostics).
- No LSP integration (diagnostics, completion, go-to-definition).
- `rushd` has no socket transport yet; the GUI runs the core in-process.
- No installer/signing; packaging is a zip.
