# Migration: Indexed Working-State SystemDelta Recomputation

Status: **proposal** — not yet implemented.
Companion to: `docs/PRINCIPLES.md`, `docs/ROADMAP.md`.

## Why

The current `SystemDelta` pipeline recomputes a whole delta from git state (read blobs → parse
before/after with tree-sitter → extract → diff → enrich with whole-repo context → cluster) and then
tries to make that acceptable with layered caches:

- `DeltaParseCache` (dirty-file before/after `ParsedFile` cache, both per-call and persisted per repo
  in `RepoIndexCache`)
- SQLite `delta_cache` keyed `(repo_key, base_sha, head_sha)`, storing whole serialized deltas
- a single-entry in-memory `DeltaCache` in the server
- invalidation rules layered on top (`invalidate_worktree_deltas`, `delta_needs_enrichment` skip,
  `exclude`-set enrichment, server file-watcher suppression around agent hooks)

The mess isn't any one cache — it's that **the unit of caching is the whole recomputed snapshot**,
so every change degrades into invalidation bookkeeping. `SystemDelta` bundles two things with
different lifetimes:

- **What changed** (nodes/edges/clusters) — inherently differential, should be O(changed).
- **Context** (unchanged callers, type-ref impact) — needs whole-repo knowledge, changes rarely.

### Observed baseline

Throwaway instrumentation in a release build on a clone of this repo plus 50 synthetic TypeScript
files (10 functions each) showed:

- Warm persistent-cache edit loop: parsing a small changed file is ~0.05 ms; previously parsed dirty
  files are reused. The dominant per-turn costs are `git diff`/content reads (~6–13 ms) and
  recomputing node diffs for **all dirty files since HEAD** (~4 ms at 10 dirty files, ~18 ms at 50),
  even when only one file changed this turn.
- Each edit currently parses the touched file twice after warmup: once for the delta engine and once
  again in `sync_paths` for the context index.
- A no-op turn already parses zero files, but still spends ~6–33 ms running git and recomputing the
  dirty delta.
- Cold `topos diff` in a fresh CLI process spends ~16 ms in one-time tree-sitter query compilation,
  skewing cold parse timing; persistent warm processes do not pay this per edit.

These numbers motivate the design below: remove git from the agent operation hot path, fold only the
files changed by the operation, and unify context extraction with delta parsing.

## Scope

Topos supports two `SystemDelta` operations:

1. **Operation delta** — net pre-tool → post-tool state for one agent mutation tool call. Returned
   synchronously in tool output to help an agent understand the impact of its change.
   - Applies to agent edit/write/patch-style mutation tools that touch supported files.
   - Does **not** apply to the `shell` tool; shell mutations are handled only by the normal file
     watcher path (same as human edits).
2. **Worktree delta** — all uncommitted supported-file changes vs `HEAD`, for UI/human review.

### Invariant

At least one side of every comparison is guaranteed to be a complete Topos-indexed working
snapshot. We do **not** support arbitrary comparisons between two unrelated git states.

### Non-goals for this migration

- Comparing two arbitrary commits (`base..head` ranges). May be revisited later as a secondary CLI
  feature.
- Snapshot history, `acked_version`, stale-ack handling, or multi-consumer version synchronization.
  The UI is allowed to lag slightly behind agent operations; desktop + web simultaneous sync is not
  a production use case.
- Per-operation deltas for shell/arbitrary external mutations.
- Fancy analysis (RepoIndex, symbol extraction, SystemDelta, enrichment) for unsupported files.
- Durable source/content blob storage in SQLite. See “Persistent state”.

---

## Supported-file boundary

Define one central classification used by manifests, watchers, `RepoIndex`, delta computation,
enrichment, and APIs:

```text
supported(path) = LanguageId::from_path(path).is_some()
                  AND not gitignored
                  AND not .topoignore'd
```

Implications:

- Manifests, symbol extraction, context index, RepoIndex, SystemDelta, and fancy watcher-driven
  state updates are bounded to supported files.
- Unsupported files remain available through standard/non-fancy features (normal file read/edit/
  write, generic git diff, generic UI file views, shell, etc.).
- Fancy features requested directly on unsupported/ignored paths must fail gracefully with a clear
  “unsupported file” error rather than returning partial or misleading structural results.
- A supported-language file with a syntax/parse error is still **supported**, but its fancy analysis
  degrades: it contributes raw/unmapped diff data rather than symbol nodes, matching current
  `unmapped_hunks` behavior for parse errors and top-level hunks. Unsupported/ignored files are no
  longer dragged into SystemDelta merely for diff conservation.
- UI “uncommitted changes vs HEAD” is now scoped to supported files. Generic git views may still
  show unsupported-file changes separately.
- CLI commands that operate on unsupported paths or unsupported commit-range comparisons should
  return explicit errors instead of falling back to a half-working answer.

---

## Core model

```text
WorkingSnapshot = {
  manifest: path -> ContentHash,        // complete over supported files
  context:  complete RepoIndex state,   // extracted symbols/imports/calls/type refs
  generation: internal monotonic id,    // consistency/debugging only, not a client API
}

HeadCandidate = {
  head_oid: git commit id (or unborn),
  changed supported paths + before sources materialized lazily from git
}
```

`ContentHash` is a 32-byte hash of raw file bytes (e.g. SHA-256 or BLAKE3; choose and add the
dependency deliberately). It is separate from git blob object IDs, which may be SHA-1 or SHA-256
and include git's object header.

### Completeness levels

There are three distinct readiness levels:

1. **Manifest complete** — every supported path in the working tree has a current content hash.
2. **Changed-path state complete** — the before/after source and extracted state for files being
   diffed are available (or parse-error classified).
3. **Context index complete** — whole-repo symbol/import/call/type-ref context is built for the
   current working snapshot.

**Block all fancy Topos features until all three are complete.** Do not serve a partial manifest, a
known-unenriched delta, or boundary warnings from a half-warmed context index. During cold warmup,
fancy endpoints either wait or report explicit “index not ready”; standard edit tools still work.

### Operation delta semantics

- One agent mutation tool call is **one atomic operation/version**.
- The delta is the **net structural difference** between the working snapshot immediately before the
  tool call and the working snapshot immediately after it. Multiple file writes within the call
  collapse into one net delta; a write-then-revert inside the call results in no structural change.
- Before-side source/tree for touched files is captured at the tool boundary (or reused from the
  in-memory parsed state for the previous snapshot). After the tool writes, touched supported files
  are hashed, parsed once, and the updated extraction feeds both delta folding and the context index.
- Inputs are the pre/post manifests for touched supported paths plus the context index from the
  **after** state. Unchanged files are identical on both sides, so after-state context is valid; all
  changed paths are excluded from unchanged-caller enrichment.
- If the tool touches unsupported files only, return the normal tool result with no fancy delta
  block. If it mixes supported and unsupported files, the fancy delta covers only the supported
  subset.
- A tool failure/partial write still applies actual disk changes versus the captured pre-state; do
  not publish a half-updated manifest. Publish one atomic state update before returning.

### Worktree delta semantics

- Compare the indexed working snapshot against `HEAD`. The working side is the indexed snapshot;
  HEAD is a candidate materialized lazily from git for changed supported paths only.
- Enumerate changed supported paths (tracked diff, deletions, untracked non-ignored files, git rename
  info where available), materialize before source from git for changed paths, and reuse the
  current disk/state after source.
- Cache the latest worktree delta keyed by `(repo, head_oid, working_generation)`. Invalidate on any
  working snapshot update or HEAD change.
- The SSE/file-watcher contract remains “something changed, refetch the current UI delta”; the UI
  may lag slightly behind agent operations and needs no per-client version/ack protocol.

---

## Persistent state

### Keep

- `indexed_files` — already the incrementally refreshed whole-repo extracted context index
  (`IndexedFile`: symbols/imports/calls/type_refs; no source/tree needed for enrichment).
- File stamps / metadata probe used to detect working-tree changes.
- `cached_repos` metadata, extended with working-manifest/HEAD identity state as needed.
- Schema version(s), consolidated or bumped to invalidate old manifest/context state cleanly.

### Add

- Working manifest persistence per repo: supported `rel_path -> ContentHash`, plus completeness marker
  and working generation. Small metadata; postcard payload in SQLite is appropriate here.
- HEAD identity (`head_oid` / symbolic ref) and cached HEAD-candidate metadata if useful. Treat a
  missing/unborn HEAD as an explicit empty base state.
- In-memory parsed-file/source cache keyed by path/content hash for active operation and current
  dirty files; throwaway, not durable.

### Remove

- `delta_cache` table and `load_delta`/`upsert_delta`/`invalidate_worktree_deltas`.
- `RepoIndexCache::{get_cached_delta, store_delta}`.
- Durable `state_entries` postcard(FileEntry) source/content blob table from the earlier brainstorm.

### Why no durable source blobs in SQLite

With the narrowed scope, durable source blobs are not required:

- Worktree deltas get before source from git for changed supported paths and after source from
  disk/state; unchanged paths need only persisted extraction already in `indexed_files`.
- Operation deltas are synchronous; pre-tool source can be captured in memory at the tool boundary
  and reparsed/parsed at most once per changed file.
- Persisting a serializable `FileEntry` cannot by itself replay tree-sitter based structural hunks;
  `ParsedFile` contains an unserializable `Tree`. Changed files must be parsed for both sides of an
  AST diff anyway. Keeping source blobs would add WAL amplification, DB bloat/vacuum/GC problems,
  and cross-process locking for little benefit.

If a later feature needs durable content history (undo, audit, cross-restart snapshot diff), use an
external filesystem content-addressed store (`blobs/<prefix>/<hash>` with atomic temp+rename) and keep
only references/metadata in SQLite, not bulk blobs in the index DB.

### Content hashing and change detection

- Content hash is the correctness boundary; mtime/length remains an optimization probe for avoiding
  unnecessary reads, with explicit re-hash for explicit tool/watcher paths because coarse timestamps
  can miss same-size edits.
- Initial manifest build hashes supported files once; persist the manifest so restart hydration does
  not require re-hashing the whole tree.
- Reconcile with existing `sync_paths`/refresh batching; do not maintain a second conflicting notion
  of file stamps/eligibility.

---

## Watchers and HEAD tracking

### Working-tree watcher

- Existing watcher path handles external/human/shell edits and updates the indexed working snapshot
  via the normal refresh path. Shell tool mutations get no operation delta.
- Apply watcher batches atomically to the manifest/context so UI readers never observe a partially
  applied multi-file edit.
- Watch only paths that can affect supported state; ignore unsupported/ignored paths for fancy state.
- Include a missed-event safety net (e.g. refresh on demand/periodic metadata scan) because inotify/
  notify overflow or coalescing can drop events; do not use watcher events as the only correctness
  mechanism for content hashes.

### Git metadata watcher

Commits, branch switches, resets, and rebases change HEAD without touching working files, and the
current watcher explicitly ignores `.git`. Add a git-metadata watcher covering:

- resolved git dir (`git rev-parse --git-dir`; `.git` may be a file for worktrees/submodules),
- `HEAD` and the current branch ref file,
- `.git/refs/**` and `.git/packed-refs`,
- detached HEAD changes.

Filter to ref metadata only; ignore `.git/index`, lock/temp files, and object churn. On change:
invalidate cached HEAD candidate/worktree delta, emit UI refresh, and update HEAD identity even when
the working tree is unchanged. Add a cheap ref-fingerprint check at request boundaries as a safety
net for missed events (avoid spawning `git rev-parse` on every request if direct ref-file reading is
sufficient).

---

## Implementation plan

### Step 0 — Inventory

Keep the existing call graph map but adjust deletions:

- Engine: `compute_delta[_unriched*|_with_index]` / `compute_delta_from_files*` all funnel through
  `compute_delta_from_files_with_roots_cached` (`engine.rs`).
- Git: `read_changed_files`, `resolve_delta_key`.
- Index/cache: `RepoIndexCache`, `CachedRepo`, `sync_paths`, `compute_delta_unriched_cached`.
- Store: `index_store::{load_delta, upsert_delta, invalidate_worktree_deltas, ...}`.
- Server: `handle_delta`, `spawn_index_warmup`, `handle_neighborhood` duplicate compute path,
  `spawn_repo_watcher`, `DeltaCache`, `DeltaSink`.
- Agent: `run_post_edit_hook[_with_paths]`, `session.rs` post-tool hook/sink, `tools/repo.rs`.
- Schema constants: `INDEX_SCHEMA_VERSION = 1`, `DELTA_CACHE_SCHEMA_VERSION = 1`; tables
  `cached_repos`, `indexed_files`, `delta_cache`.

### Step 1 — Supported-file boundary + working manifest

Create the central supported-file classifier and a `WorkingManifest` (supported path → content hash,
completeness flag, generation).

- Reuse existing ignore/package-root logic; ensure gitignore/topoignore/language filtering is
  identical for index, watcher, manifest, and delta.
- Persist manifest metadata in SQLite; add content-hash utility and needed dependency.
- Integrate manifest updates into refresh/sync/watcher paths and initial hydration.
- Tests: ignored/unsupported filtering, content-equality reuse, same-size edit rehash, complete vs
  partial warmup manifest, restart hydration without full rehash.

### Step 2 — Unified extraction + operation delta path

Unify parsing/extraction so a touched supported file is parsed once for both delta and context.

- Replace `DeltaParseCache`/ad-hoc parsed maps with an in-memory parsed state cache keyed by
  path/content hash (holds source + `ParsedFile` tree while active).
- Add an agent mutation tool contract: capture pre-state for targeted supported files before writing;
  after the tool finishes, update manifest + context extraction atomically for all touched supported
  files; then fold pre/post state for those paths.
- Reuse existing analysis functions over the folded before/after parsed files:
  `detect_extracted_functions`, `compute_edges`, `build_clusters`/classification,
  `make_raw_file_diff`/`find_uncovered_hunk` for parse-error/top-level hunks.
- `run_post_edit_hook` returns the operation delta (not a full HEAD-vs-worktree delta) and feeds the
  session tool result/boundary warnings. Shell mutations bypass this hook path.
- Enrichment always uses the complete after-state context index, excluding changed paths; no
  unenriched fallback while index is incomplete.
- Parse errors inside supported files produce unmapped/raw diff entries; unsupported files produce no
  fancy delta.
- Tests: net multi-file single operation, write-then-revert empty delta, parse error, mixed
  supported/unsupported touch, boundary warnings from operation delta, one parse per changed file,
  no git subprocess on operation hot path.

### Step 3 — HEAD candidate + worktree delta + watchers

- Add git metadata watcher and HEAD ref-fingerprint check; track `head_oid` / unborn HEAD.
- Implement worktree delta against the indexed working snapshot:
  - enumerate changed supported paths vs HEAD (including untracked/renamed/deleted as git reports),
  - materialize before sources for changed paths via existing git batch read,
  - fold against current working state, enrich with complete context, cache latest delta keyed by
    `(repo, head_oid, working_generation)`.
- Integrate working-tree watcher updates into manifest/context and UI refresh events; shell/external
  edits update UI delta without operation deltas.
- Keep `DeltaSink`/SSE as refresh notifications; no `acked_version`/envelope version protocol.
- Tests: UI delta for modify/add/delete/untracked/rename, ignored/unsupported excluded, HEAD commit
  without working change invalidates delta and emits refresh, branch switch/checkout detection,
  watcher burst atomicity, missed-event safety net.

### Step 4 — Remove old delta caches/invalidation and narrow CLI surface

Once new paths pass differential tests:

- Delete `delta_cache` table and `load_delta`/`upsert_delta`/`invalidate_worktree_deltas`.
- Delete `RepoIndexCache::{get_cached_delta, store_delta, compute_delta_unriched_cached}` and
  `DeltaParseCache`/`cached_parsed`.
- Delete `handle_delta`’s unenriched-then-enrich branch, persisted delta storage, and old
  `DeltaCache` key/invalidation logic (retain at most a latest worktree-delta cache keyed as above).
- Collapse `handle_neighborhood` duplicate delta recomputation onto the same indexed snapshot path.
- Remove `run_post_edit_hook` HEAD-delta recomputation; session sink is notification/UI refresh or
  receives operation delta separately.
- Bump/consolidate schema version; ensure `delete_repo`/`clear` purge manifest/context/HEAD state.
- Narrow CLI: `topos diff`/review flows support indexed working tree vs HEAD; requested arbitrary
  base/head commit ranges return a clear unsupported error until the secondary CLI feature exists.
- Update `delta_needs_enrichment`/old gates: completeness gating replaces them; cheap skip when no
  changed nodes exist is fine, but never serve unenriched deltas as complete.

### Step 5 — Lazy projections (future, separate from correctness)

Once correctness/parity is established:

- Make `NodeDelta.structural_hunks` and `text_diff` lazy/`Option`, materialized in neighborhood/
  file-lines/drill-down endpoints keyed by content hash instead of eagerly in every fold.
- Keep operation-delta output focused on impact/boundary information; avoid eagerly serializing
  large hunks unless requested.

---

## Risks and notes

- **Pre-image capture contract:** mutation tools must capture old source/hash for targeted files
  before writes (or reuse prior in-memory parsed state); doing this only after execution loses
  uncommitted pre-state. Shell/external edits intentionally bypass operation deltas.
- **Watcher races/missed events:** shell/external writes can race UI requests; use atomic batches,
  targeted re-hash/refresh barriers where needed, and a missed-event safety net. Content hash remains
  correctness boundary rather than trusting mtime alone.
- **HEAD/ref tracking:** gitdir can be a file for worktrees/submodules; packed refs and detached HEAD
  must be handled. Committing changes HEAD semantics with zero file diff — always invalidate on HEAD
  movement.
- **Supported classification consistency:** gitignore, global excludes, `.topoignore`, language
  support, and parse-error handling must agree across manifest, index, watcher, CLI, and UI. Changing
  SystemDelta to supported-only changes prior `unmapped_hunks` conservation expectations/golden tests;
  update docs/tests deliberately.
- **Cold-start completeness:** blocking fancy features until all three completeness levels are ready
  means first fancy request/operation may wait for warmup or receive explicit not-ready status. Do not
  hide partial readiness behind unenriched output.
- **File renames between worktree snapshots:** symbol-level cross-file similarity move detection
  already exists (`matcher.rs`), but git-less file-rename mapping used for module/import normalization
  is not derived from similarity. Agent edit tools don't rename paths; if a future tool does, supply
  rename hints or detect identical-hash paths. Worktree-vs-HEAD can use git rename data.
- **Atomicity/restarts/cross-process:** commit manifest + context + generation atomically per
  operation/batch; handle DB lock/busy and crash between disk write and state update. Re-hash on
  explicit paths avoids stale mtime edge cases; CLI/server sharing a cache DB should serialize writes
  (current mutex is per process).
- **No arbitrary commit ranges:** dropping `base..head` is a behavior change for existing CLI/review
  users; error clearly and defer a separate cold/secondary implementation.
- **Fidelity:** folding changes only *how* the diff is produced; tree-sitter syntax fidelity, parse
  degradation, and SCIP semantic upgrades (ROADMAP §4) remain separate concerns. Structural diff
  still needs source/tree for both sides of changed supported files.

## Exit criteria for the whole migration

1. Agent mutation tool operation delta is computed from pre/post working-state manifests with no git
   subprocess on the hot path; unchanged files are not rehashed/reparsed; each changed supported file
   is parsed once per operation.
2. No `SystemDelta` value round-trips through SQLite; no durable source blob table or delta cache;
   no invalidation of worktree deltas; no `acked_version`/snapshot-history protocol.
3. Worktree-vs-HEAD UI delta is correct for supported modify/add/delete/untracked/rename cases,
   excludes ignored/unsupported files, and refreshes on both working-tree and HEAD metadata changes
   without requiring file content changes.
4. No-op/no-change turn parses zero files; shell/external edits refresh UI delta via watcher; fancy
   features are blocked with explicit readiness state until manifest, changed-path state, and context
   index are complete.
5. Unsupported-file fancy operations fail gracefully; standard file/git tools still work.
6. Differential/golden tests against the legacy git-based pipeline pass unchanged for supported-file
   manifest rendering, structural hunks, `unmapped_hunks` (parse/top-level), fidelity, and boundary
   warnings across the scenarios in Step 2/3 tests.
7. `grep` for `delta_cache`, `DeltaParseCache`, `compute_delta_unriched`, `store_delta`,
   `get_cached_delta`, `invalidate_worktree_deltas`, `acked_version` returns nothing outside tests
   explicitly documenting removed legacy paths.
