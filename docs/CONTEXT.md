# Context & token budgeting

How the agent spends a model's context window, and how we keep prompt caches
useful while folding old history.

## Budget derivation

- `Config::context_tokens(provider, model)` resolves the model's window:
  a `provider/model` override in `Config::model_context` → the provider's
  `ProviderConfig::context_tokens` → a per-kind default (Anthropic 200k, others
  128k, `DEFAULT_CONTEXT_TOKENS`).
- `Config::usable_input_tokens(provider, model, configured)` = context − reserve,
  where reserve = 4096 reply tokens + 5% (estimate error). `configured == 0` means
  **Auto** (use the whole usable window); a positive value caps it.
- Settings → General's **Input budget** now defaults to **Auto** and shows the
  model's context window and the effective input budget.

## Folding (implemented)

- Messages are grouped into **interaction groups** (one user request through its
  tool cycle) in `ide_agent::Archive`; a tool call is never split from its
  result.
- The system prompt, tool schemas and the plan stay outside the group list.
  The last **5** groups (plus any older groups that still fit the target) are
  sent verbatim.
- **Trigger** at **92%** of the usable budget (Settings → General; 80–95).
  **Hard cap** 97%: if folding to the floor still does not fit, the oldest kept
  group is dropped as a last resort. A provider context-length error folds to
  the newest group and retries the step once.
- Replaced groups become a compact archive block whose lines are append-only,
  and `search_archive` / `read_archive` read the originals from the in-memory
  archive (the saved session keeps the full transcript forever).
- Settings: `fold_context` (on), `fold_trigger_pct` (92), `fold_target_pct`
  (10), `keep_recent_groups` (5). The same values travel to `rushd` with
  `agent_start` as `FoldParams`.

## Keeping the prompt cache (the important part)

Providers cache a **prefix**. The rules we follow:
1. **Stable prefix order**: `[system prompt][tool schemas][archive block][kept
   groups…]`. The system prompt, tool schemas and archive block are rendered
   deterministically (no timestamps, no re-ordering, stable JSON), so they form a
   byte-identical prefix across turns.
2. **Append-only between folds**: turns only *append* new messages after the kept
   groups, so the previous request is a strict prefix of the next one → the
   provider reuses the whole cached prefix. This is the common case.
3. **Folding is rare**: at a 90–95% trigger a fold happens only every N turns, and
   costs one cache miss; after it, the new prefix is stable again. Do not fold
   early.
4. **Provider breakpoints**:
   - Anthropic: place `cache_control: ephemeral` at the end of `[system][tools]`
     (long-lived, never invalidated by folding) and a second breakpoint at the end
     of the last stable conversation segment. Folding only invalidates the
     conversation segment, not the system/tools block.
   - OpenAI: automatic prefix caching — nothing to configure; the append-only
     growth in (2) is what earns the hits.
5. **Measure it**: log `/usage` cache-read and cache-creation tokens per request
   (and OpenAI `cached_tokens`) so a folding change can be compared on hit rate,
   not just prompt size.
6. **Don't rewrite history in place** for small changes: edit-in-place updates
   (e.g., appending to an archive summary that sits *before* kept messages) break
   the prefix. Append new summary segments at the archive boundary instead where
   possible.

The unavoidable cost is one cache miss per fold; the design makes folds rare
(90–95%) and keeps system+tools cached independently so the miss is small.
