# Agent memory (design + plan)

Status: **implemented (phases 1–4).** Phase 5 (eval tuning) is opt-in tooling.

Memory is three stores, deliberately different:

1. **Preferences** — small, app-wide, injected in full. *How you want to be
   treated.*
2. **Project vault** — per-repo, committed, hub graph, index injected.
   *Facts about this codebase.*
3. **App vault** — app-wide, not committed, large, **searchable**. *Everything
   worth recalling from past work across projects.*

All three are plain Markdown. Notes are linked Obsidian-style with `[[slug]]`,
so the agent navigates knowledge the way it navigates code: read the entry note,
follow links, open the one note it needs. The vaults add `search_memory` for
when the agent doesn't know where a thing lives.

Constraints respected: no accounts, no cloud, no paid service, no new
dependency, no database, committed and diffable.

---

## 1. What it is / is not

**Is:** durable, curated knowledge the agent writes down so it stops relearning
the same thing every session — preferences, project facts, and a growing,
searchable vault of past work.

**Is not:** a PKM app, and not a log. No tags taxonomy, no daily notes, no
templates, no rename-updates-all-links, no graph editing, no background
indexer, no embeddings. *What happened* stays in sessions (SQLite + FTS) and the
change ledger; memory holds what is worth recalling.

---

## 2. Storage

```
<config>/memory/
  preferences.md          # 1. injected in full, ~15 bullets max
  vault/                  # 3. searchable notes, grows forever
    index.md              #    generated hub list (browse)
    project-rush-ide.md
    learned.md
    ...

<root>/.rush/memory/      # 2. committed with the repo
  index.md
  build.md
  stale-rlibs.md
  ...
```

### 2.1 Preferences (app, injected)

A single file of bullets. No frontmatter, no links, no graph — these are
behavioural rules, not knowledge.

```markdown
# Preferences

- Prefer diffs over prose; don't add comments unless asked.
- Always run `cargo fmt --all` before building.
```

Injected in full (~1k chars). `remember(scope: "preference", text: "…")` appends
a bullet (deduped, capped at 20 — erroring rather than silently dropping);
`forget(scope: "preference", text: "…")` removes it and prints exactly what went.

### 2.2 Project vault (committed)

Flat folder, slug-named files. Hierarchy lives in frontmatter, not directories,
so links are always `[[slug]]` (matches Obsidian's basename linking and avoids
Windows path/case issues).

```markdown
---
title: Stale release rlibs
description: ide-core changes don't reach rush.exe without clearing deps
hubs: [build, gotchas]
---

`cargo build -p ide-gui` can link a stale `ide-core` rlib. Delete
`target/release/deps/*ide_core*` (and `*ide_app*`) first, then confirm the log
prints `Compiling ide-core`.

See also [[build]].
```

* `title` and `description` required. `description` is the TOC line, so one
  sentence.
* `hubs` is a list — a note may belong to any number of hubs. Empty **only**
  for a top-level hub.
* `[[slug]]` in the body is a reference edge: unlimited and unconstrained.
* No `kind: hub` flag. A hub is any note others list in `hubs:` (or that
  `index.md` lists). A top-level hub has `hubs: []`.

Hub notes get a generated section, everything outside the sentinels is authored
prose and never rewritten:

```markdown
## Notes
<!-- members:start -->
- [[stale-rlibs]] — ide-core changes don't reach rush.exe without clearing deps
<!-- members:end -->
```

`index.md` is generated except an optional prose header:

```markdown
# Project memory

<!-- hubs:start -->
- [[build]] — how this project builds, and the traps in it
- [[agent]] — the agent loop, approvals and tools
<!-- hubs:end -->
```

Regeneration is idempotent (twice produces byte-identical output).

### 2.3 App vault (not committed, searchable)

Same folder format, same hubs, same index — but **the index is not injected**.
It is meant to grow without bound, so it is reached by search:

```
<config>/memory/vault/
  index.md                    # generated; browsable, not injected
  project-rush-ide.md         # what this project is and where it got to
  decision-daemon-owned.md    # a decision worth recalling later
  learned-wgpu-vulkan.md      # cross-project gotcha
```

`read_note(.., scope: "app")` and `search_memory` reach it. It sits outside the
project root, so `read_file` cannot — that is the reason the dedicated read tool
exists. Notes are distilled at the end of meaningful work, not captured per turn.

---

## 3. Tools

Write tools register in `ToolRegistry::with_builtins()` as `Ask` and record the
pre-edit file in the `ChangeLedger`, so they show up in Review and revert with
the turn. Read tools are `Allow` (usable in Plan).

### `remember`

```jsonc
// project (default) or app vault note
{ "title": "…", "description": "…", "body": "…", "hubs": ["build"],
  "scope": "project" | "app" }

// preference bullet
{ "scope": "preference", "text": "Prefer diffs over prose." }
```

Checks, in order (note scopes):

1. `title`/`description` non-empty; `description` ≤ 160 chars; `body` ≤ 6k.
2. Slug = `slugify(title)`; collision with a **different** title → suffix
   `-2`, `-3`… and say so.
3. **Duplicate check (primary value):** same slug, or description/body
   similarity above a small token-overlap threshold → rewrite only when
   `replace: true`; otherwise return the existing note and write nothing. This
   turns careless re-recording into a refresh and is the main staleness signal.
4. Every hub must exist and be a hub; non-hub notes cannot list `index`.
   Unknown hub → **error listing the hubs** (no auto-created stubs).
5. Regenerate the touched hub sections and `index.md`.
6. Reachability assert: BFS from `index.md`; unreachable → refuse and report
   (bug guard; impossible by construction).

Output: one short block — path, hubs, and any warning (dup / rewrote / slug
suffixed). Preferences: appended or deduped, cap 20.

### `forget`

```jsonc
{ "title": "…", "scope": "project" | "app" }   // or { "slug": "…" }
{ "scope": "preference", "text": "…" }
```

1. Resolve; unknown → error listing current notes (or preferences).
2. A hub with members is refused unless `cascade: true`; name the members to
   reparent.
3. Delete, regenerate the affected hub sections and `index.md`.
4. Report notes whose bodies still contain `[[slug]]` — **not** rewritten.
   A dangling link is a wiki red link; the graph skips it.

### `read_note` (`Allow`)

```jsonc
{ "name": "stale-rlibs", "scope": "project" | "app" }
```

* Resolves slug (case-insensitive) or title; ambiguity → list matches.
* Returns frontmatter, body, then generated navigation: **members** if it is a
  hub, **backlinks** if others link to it. That is "where am I", which
  `read_file` cannot express.
* `read_note("index")` returns the **uncapped** index, so the prompt cap trims
  what the agent is told up front without hiding anything it can discover.
* Unknown → error listing the hubs plus nearest slugs.
* Not a search; see below.

### `search_memory` (`Allow`)

```jsonc
{ "query": "wgpu vulkan", "scope": "app" | "project" | "all" }
```

Case-insensitive scan of title, description and body; scored title > description
> body; returns up to 8 hits as `scope/slug — description` plus a short snippet.
Naive scan on purpose: notes are small and distilled, so a few thousand files is
a few milliseconds and there is **no index to go stale**. If the vault ever
outgrows it, add an FTS5 side index (`<config>/memory.db`, derived and
rebuildable) behind the same tool — not now.

---

## 4. Prompt integration

Single injection point, so the daemon gets it free: `Core::agent` builds the
memory view from `root` + `Config::dir()` and passes it to
`agent_system_prompt(skills, servers, memory)`.

Injected content:

* the guidance paragraph — where memory lives, read `index.md` before
  non-trivial work, follow links with `read_note`, record durable facts with
  `remember`, don't record what a grep could recover, don't record task state
  (the plan covers that);
* **preferences**, in full (≤1k chars);
* the **project index** hub list (≤1.5k chars / 15 hubs);
* one line saying a searchable app vault of past work exists and
  `search_memory` reaches it.

Leaves and the app vault index are **not** injected. Prompt cost is flat as
memory grows, which is the whole point of hubs + search.

Built once per `Core::agent` call (per turn), never per request or per step, so
a mid-turn write lands next turn.

---

## 5. UI

Phase 3:

* Palette: **Open memory** (`.rush/memory/index.md`), **Open app memory**
  (`<config>/memory/vault/index.md`), **Open preferences**.
* A **Memory** extras-panel tab (`SidebarTab::Memory`, Ctrl+Alt+M), added to the
  blank-tab options page: **Diff · Browser · Terminal · Explorer · Memory**.
* **Graph-only**, no list view: a scoped **Project / App** toggle and an **Index**
  button; clicking a node **selects** it and shows a preview strip at the bottom.
* Reads the folder on change / focus, never per frame (same rule as the
  explorer).

The graph:

* deterministic layout, no physics: ring per BFS depth along `hubs`, angular
  sector per top-level hub; membership edges thin, `[[ref]]` edges softer
  chords; unreachable notes dimmed; **hubs accent-tinted, leaves muted**, with an
  `index` node at the centre linked to every hub.
* **interactive but view-only**: drag nodes, wheel to zoom, drag empty space to
  pan, arrow keys to walk the selection, double-click/Reset to restore the
  deterministic layout; hover highlights neighbours and hovering near an edge
  names the notes it links. The dragged layout persists in `UiPrefs::memory_graph`
  (the Markdown is never rewritten).
* snapshot-testable because the layout is a pure function of the folder.

---

## 6. Edge cases

| Case | Behaviour |
|---|---|
| Slug collision / case-insensitive FS | `slugify` lowercases, `-` separates; suffix on collision |
| `[[` in a code fence | ignored by the link scanner |
| Cycles in `hubs` | harmless: each page lists direct members only; BFS uses a visited set |
| Multi-hub note | appears in both TOCs; drawn once, in the first hub's sector |
| Deleting a hub | refused unless `cascade` or members reparented |
| Extra workspace roots | memory belongs to the primary project root only |
| Cross-scope links | not supported: app and project notes are not linkable to each other. Each vault has its own index/graph; app notes name projects as plain text |
| App vault size | not injected; reached by `search_memory` / `read_note`. Naive scan is the documented ceiling |
| Memory disabled | `UiPrefs::memory` removes the four tools and the injection |
| Daemon mode | works: `agent_start` already carries `root`; the daemon shares the config dir |
| Review/Revert | writes are ledger-recorded, so they revert with the turn |
| Plan mode | write tools are `Ask`, so Plan cannot write memory; read tools still work |

---

## 7. Tests

* `ide-agent/src/memory.rs` units: frontmatter round-trip; slugify + collision;
  hub section replacement is idempotent; BFS reachability with a cycle; dangling
  links ignored; `hubs` parsing; preference append/dedupe/cap; search ranking
  and scope; prompt block contents and caps.
* Tool tests in `tools.rs`: remember creates and links; duplicate is reported and
  not written; forget refuses a hub with members; cascade works; unknown hub
  errors; `read_note` resolves and returns members/backlinks; `read_note("index")`
  is uncapped; app-vault reads work from outside the root; `search_memory` hits
  app and project separately and together; writes are ledger-recorded.
* `ide-app`: `agent_system_prompt` appends the memory block verbatim; the builtin
  registry exposes the four tools with the right permissions; `UiPrefs::memory`
  defaults on and round-trips.
* GUI (`memory_view.rs`): the list view paints hubs, members and descriptions
  headlessly; the app scope shows its own empty state; the graph is deterministic
  and paints hub labels; layout stays inside the rect and away from the hub.
* `crates/ide-agent/examples/memory_eval.rs` (via
  `agent-test/run-memory-eval.ps1`): offline contract eval — preferences injected,
  hub index injected, leaf detail not injected, app vault a pointer only, members
  navigable, search finds an app note, every note reachable, cascade reparents.
* Live prompt evals are **opt-in, not CI** (free models 429).

---

## 8. Phases

| Phase | Content | Size | Exit |
|---|---|---|---|
| 1 ✅ | `memory.rs` (parse/generate/link), project vault, preferences, `remember`/`forget`/`read_note`, registry, injection, tests | ~1.5 days | notes written and navigable; prompt shows preferences + index; `cargo test` green |
| 2 ✅ | App vault + `search_memory` + scope support | ~0.5–1 day | search finds a note written in a previous project |
| 3 ✅ | Palette commands + `SidebarTab::Memory` list view + demo seed + snapshot test | ~0.5 day | open/edit notes from the panel |
| 4 ✅ | Graph view (deterministic, read-only) | ~1 day | renders the membership graph; snapshot test |
| 5 ◐ | Prompt evals + tuning; docs, `AGENTS.md`, `CHANGELOG` | ~0.5–1 day | evals pass by hand (opt-in, not CI); docs updated |

Phase 1 delivers most of the value. The app vault is additive and can land after
you've used the project one for a week — which is the honest test of whether the
notes are worth searching.

---

## 9. Open decisions

1. **Flat folder, slug links** (not nested dirs). Agreed.
2. **Preferences are a separate file from the vault**, injected; the vault is
   searchable and never injected. Agreed.
3. **A dedicated `read_note`**, because it resolves by name, returns
   members/backlinks, and is the only reader for paths outside the sandbox.
   Agreed.
4. **`search_memory` by naive scan**, not FTS, until scale demands it.
5. **Generated hub TOCs + `index.md`**, authored prose. Recommended.
6. **Write tools `Ask` + ledger-recorded.** Recommended.
7. **Dangling `[[links]]` are reported, not rewritten.** Recommended.
8. **`description` required**, one sentence, because it is the TOC line.
9. **Unknown hub errors** rather than auto-creating a stub. Recommended —
   stubs look like structure without being structure.
