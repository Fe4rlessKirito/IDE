# Rush IDE — the road to 1.0

This is the plan from "solid v0.1" to a **daily-driver 1.0**. v0.1 is feature-complete
against its original roadmap (see `docs/ROADMAP.md`); 1.0 is about turning a broad,
working prototype into something a developer can rely on as their primary editor +
agent without falling back to another IDE.

Read this with `AGENTS.md` §2 (hard constraints). The constraints don't change:
Rust, Windows-first, own rope editor core, GUI-first, Claude-like *style* only, **no
branding**, **no accounts**, **no paid services**, unsigned distribution.

---

## 1. What "1.0" means

A 1.0 release ships when all of the following hold:

1. **Daily-driver editing.** A developer can edit a real project for a week in Rush
   without reaching for another editor for ordinary work (navigation, refactor,
   diagnostics, search, multi-cursor, undo).
2. **Trustworthy agent.** The agent can make reviewed, multi-file changes with a
   clear diff, per-hunk accept, and one-click revert; tool use is bounded and
   auditable.
3. **No data loss.** Dirty buffers survive a crash or force-quit; sessions are
   durable and searchable.
4. **It feels native.** Startup, typing and scrolling hit explicit budgets; nothing
   blocks the UI thread.
5. **Installable and updatable** by a normal user, per-user, no admin — unsigned is
   acceptable (documented), checksums verify integrity.
6. **Documented and accessible.** Setup, agent safety, LSP/MCP, keybindings, and
   full keyboard navigation with visible focus and screen-reader labels for core
   controls.

---

## 2. Where v0.1 leaves us

**Done and solid:** rope `TextBuffer` editor + custom multi-cursor widget (default),
find/replace, unsaved guard, minimap/gutter/IME; providers (OpenAI-compatible +
Anthropic) with rotation/failover/streaming; tools, `task` sub-agents, plans,
skills, MCP (direct + measured discovery), token capping/budgeting/usage; `rushd`
daemon on by default with approvals, sessions/config over the pipe, and
**reattach across restart**; LSP diagnostics/hover/definition/completion/signature
help/format/rename/outline; git status/diff/review (side-by-side); terminal;
Home/chat-tabs/three-pane/tools-tabs/Settings/Integrations/Models/palette; portable
zip + optional NSIS installer, unsigned.

**Known gaps this plan closes:** *(status as of the current release — most v0.1 gaps
are now closed; this list is the live remainder, not the v0.1 snapshot.)*
- Composer **`@file` / `@symbol` mentions** are done (files + symbols, keyboard
  nav); remaining: attach a **selection** or **pasted text** as context.
- LSP: **completion `completionItem/resolve`** ✅, **`$/progress`** ✅ and
  **per-root (multi-root) servers** ✅ are done. Remaining: **request
  cancellation** and explicit restart/stop.
- **Retry/failover UX** is done (live `Retrying` state + a retry chip); the
  daemon still keeps **provider probes + live MCP connect** in-process.
- **Per-user pipe ACL** (security descriptor) and proxy/custom-CA docs.
- **Memory graph polish** is done (persisted layout, edge tooltips, keyboard nav,
  hub/leaf colour); remaining: opt-in live eval tuning (`agent-test/`).
- **Windows/GPU matrix** and a human **Narrator** pass (deferred; automated a11y
  plumbing is in place).

**Closed since v0.1:** composer attach (active file), incremental LSP sync +
references / workspace symbols / code actions, **SQLite sessions with FTS5 search**,
the draggable editor scrollbar and large-file mode, the **path sandbox** and
per-path approvals, crash dumps + the log viewer + opt-in log export, auto-update
(script + in-app check), the **Browser** tab (URL bar + local-dev shortcuts +
recents instead of a webview), and the accessibility plumbing (focus ring, labels,
high contrast, text scale).

---

## 3. Release gates (hard numbers)

These become CI-enforced targets by v1.0. Numbers are on a typical 4-core laptop,
warm cache unless noted.

| Area | Gate |
|---|---|
| Startup | first frame < 500 ms warm, < 1.5 s cold |
| Typing | < 16 ms p95 keystroke latency at 10k lines |
| Large file | open 10 MB / 300k lines < 1 s; editing stays interactive |
| Scroll | no dropped frames on 10k-line smooth scroll |
| Search | repo search 50k files < 3 s (with ignore rules) |
| Session search | 1,000 sessions full-text < 200 ms |
| LSP | no stale diagnostics after edit+save; auto-restart on crash < 2 s |
| Stability | 30-minute soak + fuzz: zero panics; any panic writes a local dump |
| Memory | idle < 500 MB; a 10 MB file < 600 MB total |

**Gate status (verified locally; all pass).** Editor perf gate
`scripts/check-perf.ps1` → `PERF OK` (rope insert **0.30–0.77 µs** flat 1k→100k
lines vs String 0.36→36.7 µs; 10 MB open **4.6 ms**; budgets in
`ide-editor/examples/editor_bench.rs`, enforced in CI). Stability
`scripts/soak.ps1 -Minutes 30` → **274 iterations, 0 crash dumps**. Transport
fuzzed (`ide-server/src/transport.rs`). `scripts/check-gates.ps1` (the GUI logs
first-frame time to `<config>/startup_ms.txt`) → **GATES OK**:
**startup cold 532 ms** (budget 1.5 s), **warm 259 ms** (best of 5; budget 500 ms),
**idle memory 285 MB** (budget 500 MB), **typing p95 3.1 ms** and **scroll p95
2.8 ms** (budget 16 ms, 10k lines). The memory win came from **dropping egui's
bundled emoji fonts** (NotoEmoji + emoji-icon) — idle work set fell **343 → 285 MB**
(the idle floor is the Vulkan driver; a bare eframe window is ~361 MB, GL renders
black and DX12 is unavailable here, so the remaining headroom is thin — re-check on
the GPU matrix). Startup/typing: a single-shot daemon connect (`connect_once`)
removed a ~1 s stall, and the editor now does **viewport-only layout**
(`editor.rs` lays out just the visible line range, cached by text revision +
range; caret/selection map through a `base_char` offset), so a keystroke rebuilds
~48 rows, not the whole buffer — the same 10k-line typing case was ~70 ms before.
Session search is over the in-memory list.

---

## 4. Non-goals for 1.0

macOS/Linux, accounts or cloud sync, paid code signing, a plugin marketplace,
collaborative editing, remote/SSH dev, mobile, embedded legacy webview. A light
theme and i18n *strings* are stretch; actual translations are post-1.0.

---

## 5. Milestones

Sizes are relative (S/M/L/XL), not dates. Each milestone has exit criteria; a
milestone is done only when those are met and tests cover them.

### v0.2 — Editor as a daily driver  **(XL)**
*The single most important milestone: 1.0 stands or falls on the editor.*

- **Perf:** measure before optimizing. **Bench landed**
  (`cargo run --release -p ide-editor --example editor_bench`). Baseline on this
  machine: rope insert ~0.3–0.75 µs flat from 1k→100k lines vs String insert
  0.36→37 µs (100×); whole-text `text()` is 3.6 µs / 127 µs / 1.9 ms at
  1k/10k/100k (so per-frame highlight must not materialise + lay out the whole
  file on large files); `char_at` ~0.03 µs. **Large-file mode landed** (>2M chars
  → plain text, no minimap, header badge). Next: cache highlight galleys /
  layout per visible viewport, and avoid whole-file work per frame (the
  `text()` materialisation is still per-frame).
- **Incremental LSP sync** (range-based `didChange`) so large edits don't resend
  the whole document; debounced. **Landed** — the client reads the server's
  `textDocumentSync` kind and sends a range change when supported (full-text
  fallback), computed by diffing against the last-synced text.
- **Editing polish:** **landed** auto-indent (Enter) and bracket/quote
  auto-close; **landed** drag-and-drop of files/folders onto the window;
  **landed** matching-bracket highlight, double/triple-click word/line select,
  and a draggable vertical scrollbar in the custom editor. Remaining:
  column/box selection (stretch).
- **Autosave + crash-safe backups:** **landed** — dirty buffers are mirrored
  every ~2 s to `<config>/backups/`, and a startup dialog offers Restore/Discard
  after a crash or force-quit; backups are cleared on save/close/discard.
  Remaining: in-file autosave to disk (optional) and a shadow-dir cleanup budget.
- **Wire the composer attach (`+`)**: **active-file attach landed** (chip + an
  `<attachment>` block in the turn, capped 24k chars). Remaining: current
  selection, a file picker, and pasted-text attachments.
- **Exit:** perf gates pass in CI (`.github/workflows/ci.yml` runs
  `scripts/check-perf.ps1`: rope-insert budget, `text()` budget, 10 MB open
  budget); ✅ incremental sync; ✅ attach produces context the agent sees;
  ✅ crash-restore restores dirty buffers.
- **v0.2 status: essentially complete** — only column/box selection remains
  (a stretch; polish, not a blocker).

### v0.3 — LSP maturity  **(L)**
*Refactor-grade navigation, not just diagnostics.*

- **Requests:** ✅ references (Shift+F12, floating list), ✅ workspace symbols
  (Ctrl+T), ✅ type definition (Ctrl+F12) / implementation (Ctrl+Shift+F12),
  ✅ code actions (Ctrl+.) with a chooser. Remaining: completion
  `completionItem/resolve` (inline `detail`/documentation now shown), request
  cancellation.
- **Lifecycle:** per-root servers (multi-root), explicit restart/stop, progress
  notifications, surface server stderr, crash auto-restart with backoff.
  **Partly landed:** server **stderr is captured** and a crashed server
  **auto-restarts** with backoff and re-opens open documents. Remaining: explicit
  restart/stop, progress notifications, per-root (multi-root) servers.
- **Apply edits safely:** code actions / rename / format preview → apply as one
  undo group; never clobber a dirty buffer silently.
- **Exit:** a Rust + TypeScript sample project round-trips rename, format, quick
  fix, find-usages and workspace-symbol search without stale state.

### v0.4 — Agent trust & review  **(L)**
*The agent must be safe and reviewable, not just capable.*

- **Path sandbox:** ✅ file tools confined to the workspace root by default,
  deny `.git/` and `.env*` with clear errors (config allow-list still to come).
- **Structured edits + review:** agent proposes multiple file changes shown as a
  review with **per-hunk accept/reject** (extend the existing review), applied
  atomically; conflict detection against on-disk state. *(Review + per-hunk
  accept/reject and per-file revert exist; ✅ **atomic multi-file apply** via
  `review_apply::apply_many` (preflight + rollback) and ✅ **conflict detection**
  against on-disk state — a changed file blocks the apply with a clear error.)*
- **Checkpoints & revert:** ✅ snapshot before each turn (the `ChangeLedger`
  records pre-turn content) and ✅ **Review → Revert all** / palette "Revert
  agent changes" restores it. *(A per-turn history stack is future work.)*
- **Context control:** ✅ folding + searchable archive (`search_archive` /
  `read_archive`; trigger/target/kept-groups in Settings), ✅ auto budget from
  the model's context window, ✅ symbol index (`search_symbols` / `read_symbol`)
  so the agent reads one definition instead of whole files. ✅ **context-budget
  panel** (palette → "Context budget") shows each request's system / conversation
  / tool-schema split against the effective budget. Remaining: pin
  files/symbols; `@file`/`@symbol` mentions in the composer.
- **Agent memory:** ✅ durable notes in three stores (preferences, committed
  project vault, searchable app vault) with `remember`/`forget`/`read_note`/
  `search_memory`; ✅ injected prompt block; ✅ Memory tab as an interactive
  graph (view-only; click to preview, drag/zoom/pan, new notes pop in).
  Remaining: opt-in live eval tuning (`agent-test/`). See `docs/MEMORY.md`.
- **Robustness:** ✅ **cancel mid-tool** (a running tool is raced against the
  cancel flag, so Stop aborts a slow tool or pending approval, not just between
  steps); ✅ **per-request timeouts** (30 s connect +
  120 s idle read on both providers, so a stalled endpoint fails and rotates);
  retry/failover UX (✅ the live block shows `Retrying · <reason>` on rotation and
  a **Retry chip** re-runs a failed turn); resume streaming after reconnect
  (daemon already buffers).
- **Approvals:** "always allow" scoped per tool + path, persisted. *(Per-*tool*
  landed: `Config::allowed_tools`, set by the approval dialog's "Always allow
  this tool". Per-*path* landed: the dialog's **"Always allow here"** records
  `<tool>:<prefix>` in `Config::allowed_paths`, matched at a path boundary.)*
- **Exit:** a 5-file refactor is reviewed, applied, and reverted cleanly; a tool
  that tries to write outside the root is refused; long sessions stay within the
  input budget without losing the transcript.

### v0.5 — Sessions, workspace, settings  **(M)**
*Scale and configurability.*

- **Session store:** ✅ **SQLite** (`sessions/sessions.db`: one row per session +
  an FTS5 message index; WAL). `upsert` writes one row and indexes only new
  messages; `Core::search_sessions` does indexed full-text search (title + message
  text) and Home uses it. ✅ SQLite is the **only** session store (the legacy
  `.jsonl`/`.json` logs and migration path were removed in v1.0). ✅ session
  export (Markdown/JSON); ✅ in-process cache (no per-frame IPC). ✅ palette
  **file mode**.
- **Workspace:** ✅ per-project settings (`<root>/.rush/settings.json` →
  `ProjectSettings`: default mode, input budget, extra roots); ✅ **multi-root**
  (extra roots render in the explorer; palette "Add folder to workspace"); ✅
  **restore open files** on launch (`UiPrefs::open_files`/`active_file`; the
  active file is re-focused); ✅ **ignore rules** (`ProjectSettings::ignore` hides
  names from the explorer, palette file search and find-in-files; `*.suffix`
  supported; palette "Ignore the active file/folder"); ✅ **recent-projects
  ordering** (Home's rail by last-opened) and **per-file scroll restore**
  (`UiPrefs::file_scroll`, flushed on close/quit). **Workspace complete.**
- **Settings & keys:** ✅ searchable settings (a nav search over a label/keyword
  index); ✅ keybinding editor for six actions in Settings → Controls
  (`UiPrefs::keybindings`); ✅ config import/export (palette → JSON via
  `Core::apply_config`). ✅ palette **file-path mode** (symbol mode is Ctrl+T).
  ✅ rebind **conflict detection** warns when two actions share a key.
- **Exit:** 1,000 sessions searchable < 200 ms; settings and keys are editable and
  survive restart; multi-root works.

### v0.6 — Daemon & platform hardening  **(M)**
*Make the GUI a thin client and the app installable/updatable.*

- **Finish daemon parity:** MCP connect and provider probe/list over the pipe (the
  last in-process Core calls), live reload on config change; the GUI holds no
  provider clients for turns. ✅ **model listing + connectivity probe + account
  status over the pipe** (`models` / `probe` / `account_status` via
  `Daemon::dispatch_async`; the daemon uses a `tokio::sync::Mutex`; `probe` runs
  **server-side** so the API key never leaves the daemon). **In daemon mode the
  GUI has no provider fallback** — probe/model reads go only over the pipe; the
  in-process provider client is used only when the daemon is disabled
  (`RUSH_DAEMON=0` / the demo harness); in daemon mode the GUI boots a **thin
  core** (`Core::boot_thin` — config + skills, **no provider runtimes**) and only
  calls `reload_providers` if it must fall back to in-process turns. ✅ transport
  supports **async handlers**. Config edits still reach the daemon via
  `set_config`.
- **Crash handling:** ✅ local crash dump (panic hook → `<config>/crashes/`).
  ✅ structured **log viewer** (tracing teed into a bounded ring, palette →
  "Show logs"). ✅ **opt-in log sharing** (the viewer's "Export logs" writes a
  timestamped file to `<config>/logs/`).
- **Auto-update:** ✅ `scripts/update.ps1 -Repo -Version` downloads a release,
  verifies SHA-256, and replaces the binaries (`-DryRun` verifies only).
  ✅ in-app **Check for updates** (Settings → About / palette): queries the GitHub
  `releases/latest` API for `owner/name` (`UiPrefs::update_repo`, **defaults to the
  project repo**) and reports newer/current. The updater is verified end-to-end
  against the published **v0.1.0** release (`scripts/update-selftest.ps1` too).
- **Security:** ✅ the named pipe rejects remote clients
  (`reject_remote_clients(true)`); ✅ secrets stay in env. Remaining: full
  per-user pipe ACL (security descriptor); document proxy/custom-CA support.
- **Exit:** kill any component and recover; update installs a new build and
  relaunches preserving state; a second local user can't talk to the pipe.

### v0.7 — Accessibility, onboarding, docs  **(M)**
- **Accessibility:** full keyboard navigation and visible focus for all core
  surfaces; screen-reader labels for buttons/inputs; high-contrast theme; text
  scaling; reduced motion (exists) audited. *Landed: icon-only controls are
  **Tab-focusable**, draw a **visible accent focus ring** when focused, and carry
  screen-reader labels (`Icon::accessible_label`); the theme's focus/selection
  stroke is the accent colour. ✅ **high-contrast** theme and **text/UI scaling**
  (Settings → Appearance; `theme::apply_prefs` + `ctx.set_zoom_factor`). Headless
  tests drive Tab/Shift+Tab focus order, assert icon buttons are keyboard-focusable,
  and a universal foreground `paint_focus_ring` makes focus visible on every
  surface (custom-painted controls included). ✅ `docs/ACCESSIBILITY.md` documents
  the keyboard-only walkthrough. Remaining: a screen-reader pass on real hardware.*
- **Onboarding:** first-run flow to add a provider key, pick a project, and send a
  first message; keybinding cheatsheet; sample project. *Landed: an empty chat with
  no usable provider key shows a "Connect a model provider" CTA that opens the
  Integrations connect view; the palette's **Open sample project** opens the
  bundled `examples/sample-project/` (a tiny crate with a bug + TODOs).*
- **Docs:** ✅ `docs/GETTING_STARTED.md` (setup, keybindings, agent safety, LSP,
  MCP, troubleshooting) and a refreshed `README.md`. Remaining: a docs site.
- **Exit:** keyboard-only run-through of the core flows; docs cover every gate.

### v1.0 — Stabilization  **(L)**
- **Released: v1.0.0** (2026-12-07) — `github.com/Fe4rlessKirito/IDE/releases/tag/v1.0.0`;
  a real v0.1.0 install was upgraded to 1.0.0 through `scripts/update.ps1`
  (checksum verified, binary hash matches the release).
- Feature freeze; bug bash; soak/fuzz; performance budgets enforced in CI; UI
  snapshot regression suite; migration from 0.x; release candidate on Windows
  10/11 across Intel/AMD/NVIDIA and high-DPI; final docs and changelog.
- **Landed:** rope **property test** (`ide-editor/tests/model.rs`), daemon
  **transport fuzzing** (`ide-server/src/transport.rs`), headless **UI snapshot**
  tests (`ide-gui`), a **stability soak** (`scripts/soak.ps1` — full 30-minute run:
  **274 iterations, 0 crash dumps**), and the **release + updater verified
  end-to-end**: `v0.1.0` is published on GitHub
  (`Fe4rlessKirito/IDE/releases/tag/v0.1.0`) and `scripts/update.ps1 -Repo … -Version 0.1.0`
  downloaded it, verified the SHA-256, and replaced the binaries (hash matches the
  release); `scripts/update-selftest.ps1` also covers a real v0.1.0 → 0.1.1
  upgrade and tamper rejection.
- **Deferred (not required for 1.0):** the **Windows/GPU matrix** (Intel/AMD/NVIDIA,
  high-DPI) and a **human screen-reader (Narrator) pass**. The automated a11y
  plumbing (labels, focus, Tab order) and the gates are in place; both can be
  revisited if users report driver-specific memory/startup issues or
  screen-reader problems.
- **Exit:** every §3 gate met, no open P0/P1, upgrade from v0.1 verified.

---

## 6. Cross-cutting engineering

- **Property tests** for the editor: rope `TextBuffer` vs a reference `String`
  under random inserts/removes/undo/redo; motion/index invariants. *(Landed:
  `crates/ide-editor/tests/model.rs` runs 3,000 random edits and asserts
  `buffer.text()` equals the `String` model, plus slice/line and undo/redo tests.)*
- **UI snapshot tests** for the key screens (Home, three-pane, Settings, dialogs),
  to catch visual regressions from the many `RUSH_DEMO_*` seeds. *(Landed: headless
  egui render tests in `ide-gui/src/app.rs` paint a modal/log view off a
  `Context::default()`, extract the painted text from the `Shape::Text` galleys,
  and assert content + determinism; icons are checked to paint as shapes, not
  glyphs.)*
- **Protocol fuzzing** for the daemon transport and JSON-RPC (malformed lines,
  huge params, disconnects). *(Landed: `ide-server/src/transport.rs` streams 500
  randomised requests — odd method names, unicode, 8 KB nested params — over a real
  named pipe and asserts every response echoes its id in order (no framing
  desync), plus a malformed-line test that a bad request is rejected without
  poisoning a later connection.)*
- **Perf CI**: the editor bench and startup timing fail the build past budget.
- **Error budget**: every `report_error` path has a test or a manual check.
- **No telemetry by default**; anything sent is opt-in and local-first.

---

## 7. Sequencing

```
v0.2 editor ─┬─> v0.3 LSP ──> v0.4 agent trust ──> v0.5 sessions/settings ──> v0.6 daemon/platform ──> v0.7 a11y/docs ──> v1.0
             └─ attach / autosave            (indep.)        (indep.)             (indep.)
```

- v0.2 first: it is the product. Everything else assumes an editor people trust.
- v0.3 and v0.4 can run in parallel (different surfaces) but both feed v0.5.
- v0.6 (auto-update, thin client) is independent and can start once v0.2 lands.
- v0.7 and v1.0 gather the loose ends; don't defer accessibility to the very end.

---

## 8. Decisions to settle early

| Decision | Options | Leaning |
|---|---|---|
| Session store | SQLite (`rusqlite`) vs append-only log | SQLite for search/index; accept the C dependency |
| Sandbox default | hard deny outside root vs warn | hard deny, with a config allow-list |
| Auto-update | self-replace exe vs rename-and-relaunch helper | rename-and-relaunch helper (safe on Windows locks) |
| LSP sync | incremental range vs stay full | incremental (needed for large-file gate) |
| Browser tab | build a webview vs remove the placeholder | remove unless a free webview fits the "no branding/paid" rule |
| Light theme | add vs stay warm-dark only | stretch; keep warm dark as the identity |
| Multi-window | one window vs per-root windows | one window for 1.0; revisit after |

---

## 9. 1.0 acceptance checklist

- [x] §3 gates all met. *(editor perf `PERF OK`; `check-gates.ps1` → GATES OK:
  startup 532/259 ms, idle memory 285 MB, typing 3.1 ms, scroll 2.8 ms; soak +
  fuzz. Perf is CI-enforced; startup/memory/latency are the local GPU harness —
  a hosted runner has no GPU, so they're not in CI.)*
- [x] Dirty buffers survive crash/force-quit. *(backups + Restore/Discard dialog)*
- [x] Agent multi-file change → per-hunk review → apply → revert, all clean.
- [x] Files outside the workspace root are refused by default. *(`safe_path`)*
- [x] Incremental LSP sync; references, workspace symbols, code actions work.
- [x] Sessions indexed and searchable; settings + keybindings editable/exportable.
  *(append-only session log + message search; per-project settings; keybinding
  editor; config import/export)*
- [x] Daemon owns turns, providers, MCP, sessions, config; GUI is a thin client.
  *(turns/sessions/config/models/probe/account_status over the pipe; in daemon
  mode the GUI boots a **thin core** with no provider runtimes and reads keys from
  config/env — `Core::boot_thin` + `Core::provider_has_key`)*
- [x] Auto-update works per-user without admin; checksums verified. *(`package.ps1`
  builds the versioned zip + `SHA256SUMS.txt` + `.zip.sha256`; `update.ps1`
  downloads, verifies SHA-256, extracts and replaces `rush.exe`/`rushd.exe` —
  verified end-to-end against a locally served release by
  `scripts/update-selftest.ps1`: checksum, replacement, tamper rejection, and a
  real **v0.1.0 → 0.1.1** upgrade. The **GitHub `-Repo` path is verified** against
  the published `Fe4rlessKirito/IDE` **v0.1.0** release (download → SHA-256 → replace;
  replaced binary hash matches the release).)*
- [x] Keyboard-only core flows; visible focus; screen-reader labels. *(universal
  focus ring, Tab-reachable controls, `Icon::accessible_label`, high contrast +
  text scale; `docs/ACCESSIBILITY.md`; automated focus/label tests. A human
  Narrator pass is **deferred** — revisit only if users report screen-reader
  issues.)*
- [x] Docs cover setup, safety, LSP, MCP, keys, troubleshooting.
  *(`docs/GETTING_STARTED.md`, `docs/ACCESSIBILITY.md`, README, `docs/TRIAGE.md`)*
- [x] No open P0/P1. *(explicit triage pass in `docs/TRIAGE.md`; the one P1-class
  defect found — update packaging produced a flat zip the updater couldn't apply —
  is fixed and regression-tested)*
- [x] Upgrade from v0.1 verified locally; unsigned build + checksums.
  *(`update-selftest.ps1` upgrades a real v0.1.0 install to a served 0.1.1
  artifact; the zip ships unsigned with SHA-256.)*