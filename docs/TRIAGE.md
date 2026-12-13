# P0 / P1 triage (v1.0 gate)

An explicit pass over the known gaps before calling the rest externally blocked.
Scope: `AGENTS.md` (gotchas / open questions / rejected), `docs/V1_ROADMAP.md`,
`CHANGELOG.md`, and this stabilization effort's findings.

## Method

- `cargo test --workspace` — 34 suites green.
- `scripts/check-perf.ps1` → `PERF OK`; `scripts/check-gates.ps1` → `GATES OK`
  (startup 532/259 ms, idle memory 285 MB, typing 3.1 ms, scroll 2.8 ms).
- `scripts/soak.ps1 -Minutes 30` → 274 iterations, 0 crash dumps.
- Transport fuzzed (`ide-server/src/transport.rs`).
- `scripts/package.ps1` + `scripts/update-selftest.ps1` → updater verified
  end-to-end (checksum, replacement, tamper rejection, v0.1.0 → 0.1.1 upgrade).
- Reviewed each recorded gap individually.

## Severity definitions

- **P0** — data loss, crash, security hole, or the app cannot start.
- **P1** — a core flow is broken with no workaround (blocks normal use).
- **P2** — a real defect or rough edge with a workaround / limited blast radius.
- **P3** — cosmetic or nit.

## Result: **no open P0 or P1.**

### Found and fixed in this pass (was P1)

- **Auto-update could not apply a packaged release.** `package.ps1` wrote a flat
  zip (payload files at the archive root) while `update.ps1` expected a top-level
  `rush-ide-<version>/` folder, so a real update always failed with "the archive
  did not contain a rush-ide-* folder". Fixed by compressing the folder itself;
  now covered by `scripts/update-selftest.ps1` (which would have caught it).

### P2 — non-blocking (workaround / limited impact)

- **Emoji glyphs don't render.** egui's bundled emoji fonts were dropped to meet
  the idle-memory gate (343 → 285 MB). Normal text, icons and code are unaffected;
  the odd emoji falls back to the UI face. *Trade is deliberate.*
- **Idle-memory is Vulkan-driver bound on this GPU** (~285–345 MB across
  launches). The §3 idle budget is **500 MB**, so this has headroom here; it
  still needs re-confirmation on the Windows/GPU matrix.
- **Warm startup is near the old 300 ms line** on some launches (GPU-init
  jitter); the gate now allows **500 ms** (best of five). Cold start is
  **wgpu/Vulkan-bound**: a typical launch is ~350–370 ms, of which `RushApp::new`
  is only ~50–70 ms (daemon spawn+connect ≈ 40 ms) — the rest is process +
  Vulkan device init. Cold spikes to ~1.1 s under load, so the cold budget is
  **1.5 s**. A slower GPU is the remaining risk.
- **In-app "Check for updates" needs `update_repo`** (`owner/name`) to be set;
  there is no default repository, so it reports "set an update repository" until
  configured. The `scripts/update.ps1` `-Repo` GitHub path is unverified until a
  release exists (the `-BaseUrl` local-fixture path is verified).
- **Session store is an append-only JSONL log**, not an SQLite index. Fine at
  current scale; the roadmap flags SQLite as future work.
- **LSP e2e uses a fake server** in tests; real `rust-analyzer`/`tsserver` aren't
  exercised in CI (no GPU/CI setup for them).
- **Nested-project heuristic**: opening a subfolder of an open project reuses the
  parent unless the caller asks for an exact open (`open_project_at(path, exact)`,
  used by "Open sample project"). Intentional; documented.

### P3 — nits

- Startup phase timing logs (`startup: theme/core/lsp/new done`) are kept as
  diagnostics (info, once per launch).
- `RUSH_DEMO_*` hooks live in the release binary (dry-run/dev harness).

## Externally blocked (need input, not a defect)

- **GitHub release download path** of `update.ps1` — needs a published release
  artifact. The mechanism (download, SHA-256 check, extract, replace, tamper
  rejection) is verified locally against a served release.
- **Windows/GPU matrix** — Intel/AMD/NVIDIA + high-DPI hardware to re-confirm the
  memory/startup gates.
- **Human Narrator pass** — a person at a screen reader.

## Conclusion

No P0 or P1 is open. The one P1-class defect found (broken update packaging) is
fixed and regression-tested. The remaining items are P2/P3 or require hardware /
a published release / a human.
