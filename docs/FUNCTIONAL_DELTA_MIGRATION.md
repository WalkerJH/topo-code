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
- A cold one-shot process (measured via the former `topos diff` command) spends ~16 ms in one-time
  tree-sitter query compilation; the persistent server process does not pay this per edit.

These numbers motivate the design below: remove git from the agent operation hot path, fold only the
files changed by the operation, and share context extraction with delta parsing.

## Scope

The deliverable is the **Topo Code** UI and its in-process agent harness, backed by a single
server-owned working snapshot. Topos supports two `SystemDelta` operations:

1. **Operation delta** — net pre-tool → post-tool state for one agent mutation tool call. Used
   internally to update the working snapshot and projected into compact impact information in tool
   output to help an agent understand the impact of its change.
   - Applies to agent edit/write/patch-style mutation tools that touch supported files.
   - Does **not** apply to the `shell` tool; shell mutations are handled only by the normal file
     watcher path (same as human edits).
2. **Worktree delta** — all uncommitted supported-file changes vs `HEAD`, for UI/human review.

### Invariant

At least one side of every comparison is guaranteed to be a complete Topos-indexed working
snapshot. We do **not** support arbitrary comparisons between two unrelated git states.

### Non-goals for this migration

- Comparing two arbitrary commits (`base..head` ranges). May be revisited later.
- Snapshot history, `acked_version`, stale-ack handling, or multi-consumer version synchronization.
  The UI is allowed to lag slightly behind agent operations; desktop + web simultaneous sync is not
  a production use case.
- Per-operation deltas for shell/arbitrary external mutations.
- Fancy analysis (RepoIndex, symbol extraction, SystemDelta, enrichment) for unsupported files.
- Durable source/content blob storage in SQLite. See “Persistent state”.
- A product CLI. Remove `crates/topos-cli` during this migration; re-add a thin CLI wrapper around
  mature core functionality later if useful.
- Public/external HTTP API compatibility. The server API is a private backend for the UI and may be
  simplified or reshaped freely.
- Cross-process shared index snapshots. The server process is the single owner/writer of the
  working snapshot, manifest/context DB, watchers, and agent runtime.

---

## Supported-file boundary

Define one central classification used by manifests, watchers, `RepoIndex`, delta computation,
enrichment, UI APIs, and agent tools:

```text
supported(path) = regular file
                  AND LanguageId::from_path(path).is_some()
                  AND size <= MAX_INDEX_FILE_BYTES
                  AND not gitignored
                  AND not .topoignore'd
```

Implications:

- Classification must come from one implementation with one ignore-rule precedence (`.gitignore`
  stack, git excludes, and `.topoignore` via the `ignore` crate) and must not depend on a `git`
  subprocess on hot paths. Replace the divergent checks currently in `list_repo_files`,
  `sync_paths`, search tools, and the server watcher.
- Manifests, symbol extraction, context index, RepoIndex, SystemDelta, and fancy watcher-driven
  state updates are bounded to supported files.
- Unsupported files remain available through standard/non-fancy features (normal file read/edit/
  write, shell, generic file views, etc.).
- Fancy features requested directly on unsupported/ignored paths must fail gracefully with a clear
  “unsupported file” error rather than returning partial or misleading structural results.
- A supported-language file with a syntax/decoding/parse error is still **supported**, but its fancy
  analysis degrades: it contributes raw/unmapped diff data rather than symbol nodes, matching current
  `unmapped_hunks` behavior for parse errors and top-level hunks. Unsupported/ignored files are no
  longer dragged into SystemDelta merely for diff conservation.
- UI “uncommitted changes vs HEAD” is scoped to supported files.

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

`ContentHash` is a 32-byte BLAKE3 hash of raw file bytes, added via the `blake3` crate. It is
separate from git blob object IDs, which may be SHA-1 or SHA-256 and include git's object header.

### Completeness and global readiness gate

The snapshot has three completeness concerns:

1. **Manifest complete** — every supported path in the working tree has a current, verified content
   hash.
2. **Context index complete** — whole-repo symbol/import/call/type-ref context is built for the
   current working snapshot.
3. **HEAD identity resolved** — current `head_oid` (or explicit unborn HEAD), updated via the git
   metadata watcher/ref fingerprint.

Changed-path source/state completeness is established per operation/request as part of computing
that operation/worktree delta; if it cannot be established, the request fails rather than returning
partial output.

**One global readiness gate governs the external-facing server surface:**

- Warmup starts at server startup or active-repo attach, independently of any fancy request.
- Until the snapshot is ready, **all** SystemDelta/fancy endpoints **and all agent interaction
  endpoints** are unavailable. There is no per-feature degraded behavior, partial manifest, known-
  unenriched delta, or boundary warning from a half-warmed context index.
- Not-ready responses use one uniform shape/status. Only infrastructure status/progress events
  remain available so the UI can display warmup progress and enable agent/delta controls once
  ready.
- Standard core tool implementations remain usable internally in unit tests, but are not exposed
  through the server/UI while the snapshot is not ready.
- Readiness on cold server start/restart includes verifying current content hashes (see “Content
  hashing and change detection”).

### Operation delta semantics

- One agent mutation tool call is **one atomic operation/version**.
- The delta is the **net structural difference** between the working snapshot immediately before the
  tool call and the working snapshot immediately after it. Multiple file writes within the call
  collapse into one net delta; a write-then-revert inside the call results in no structural change.
- Before-side source for touched files is captured at the tool boundary (or reused from the
  in-memory parsed/source cache if that exact content is already parsed). After the tool finishes,
  touched supported files are hashed, and the **after side is parsed once**, with that `ParsedFile`
  feeding both delta folding and the context index update. The before side is parsed for delta
  folding when no cached parsed state for its content hash exists; a newly touched clean file
  therefore expects up to two parses (before + after). Reassess a serializable compact AST-summary
  cache later only if measurements show parsing matters.
- Inputs are the pre/post manifests for touched supported paths plus the context index from the
  **after** state. Unchanged files are identical on both sides, so after-state context is valid; all
  changed paths are excluded from unchanged-caller enrichment.
- If the tool touches unsupported files only, return the normal tool result with no fancy delta
  block. If it mixes supported and unsupported files, the fancy delta covers only the supported
  subset.
- A tool failure/partial write still applies actual disk changes versus the captured pre-state; do
  not publish a half-updated manifest. Publish one atomic state update before returning. Tool
  result metadata (`touched_files`, mutation record) must survive error paths so the session can
  reconcile real disk changes.
- Shell mutations bypass this path and are picked up by the working-tree watcher. `AgentRuntime`
  revert/checkpoint operations reconcile/refresh the snapshot but do not produce an operation-delta
  tool impact block.

#### Operation-delta projection to agent tool output

Compute the full `SystemDelta` internally, then append a compact impact projection to the
mutating tool’s result before that tool message enters model history. Do **not** serialize the full
manifest/JSON or structural/text hunks into ordinary edit/write results. This projection is a
starting point expected to be tuned after testing with actual agents.

Include:

- **Changed symbols** in touched supported files: visibility/kind + qualified name + meaningful ops
  (`created`, `deleted`, `signature_changed`, `visibility_changed`, `renamed`, `moved`,
  `body_rewritten`, `wrapped`/`unwrapped`). Collapse pure cosmetic changes to a short note or omit.
- **Boundary / unchanged-caller warnings**: preserve the existing `<boundary_warning>` block format
  and session dedup behavior; this is the highest-value next-step signal.
- **Dependency impact**: concise added/removed call, type-ref, or import edges from changed nodes
  (symbols only).
- **Degraded analysis notice**: one short line when a supported file only has parse-error/top-level
  unmapped changes.
- **Caps**: e.g. at most ~6–8 changed symbols and ~5 callers, plus a hard character budget, with a
  `…and N more; use review_changes` pointer when truncated.
- Omit the block entirely when there is no structural change or only unsupported files changed.

Keep `review_changes` as the on-demand full manifest renderer for the current worktree-vs-HEAD
delta; remove its arbitrary `base`/`head` parameters. UI/agent events may carry the compact
impact/warnings; the server’s UI delta cache must not be overwritten with a touched-files-only
operation delta.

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
- File stamps / metadata probe used to detect working-tree changes within a live server process.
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
- `crates/topos-cli` and its CLI-only paths, replacing the dev-server entry point with a minimal
  non-CLI server runner (see Step 4).

### Why no durable source blobs in SQLite

With the narrowed scope, durable source blobs are not required:

- Worktree deltas get before source from git for changed supported paths and after source from
  disk/state; unchanged paths need only persisted extraction already in `indexed_files`.
- Operation deltas are synchronous; pre-tool source is captured in memory at the tool boundary.
  The after side is parsed once and shared with extraction; the before side is parsed on demand or
  reused from in-memory parsed state for that content hash. Both sides need ASTs for structural diff
  regardless.
- Persisting a serializable `FileEntry` cannot by itself replay tree-sitter based structural hunks;
  `ParsedFile` contains an unserializable `Tree`. Keeping source blobs would add WAL amplification,
  DB bloat/vacuum/GC problems, and locking for little benefit.

If a later feature needs durable content history (undo, audit, cross-restart snapshot diff), use an
external filesystem content-addressed store (`blobs/<prefix>/<hash>` with atomic temp+rename) and keep
only references/metadata in SQLite, not bulk blobs in the index DB.

### Content hashing and change detection

- Content hash (BLAKE3 of raw bytes) is the correctness boundary.
- **On server startup/restart, verify every supported file by reading and hashing it before marking
  the snapshot ready.** Persisted manifest/context lets hydration reuse extracted state and avoid
  re-parsing files whose hash still matches; it does **not** skip content-hash verification. This
  removes reliance on persisted mtime/length stamps across periods when no watcher was running.
- Within a live server process, mtime/length remains an optimization probe for skipping reads of
  unaffected files, with explicit re-hash for explicit tool/watcher paths because coarse timestamps
  can miss same-size edits. The missed-event safety net must re-hash ambiguous candidate paths
  rather than trusting metadata alone.
- Reconcile with existing `sync_paths`/refresh batching; do not maintain a second conflicting notion
  of file stamps/eligibility. Only the server process writes this state; tests/other tools use
  isolated cache paths.

---

## Watchers and HEAD tracking

The server process owns the active repository’s snapshot, SQLite cache, watchers, and agent runtime.
Switching repositories resets readiness, warmup, and watcher state for the new active repo.

### Working-tree watcher

- Existing watcher path handles external/human/shell edits and updates the indexed working snapshot
  via the normal refresh path. Shell tool mutations get no operation delta.
- Apply watcher batches atomically to the manifest/context so UI readers never observe a partially
  applied multi-file edit.
- Watch only paths that can affect supported state using the central classifier; ignore
  unsupported/ignored paths for fancy state.
- Include a missed-event safety net (e.g. refresh on demand/periodic metadata scan with re-hash for
  ambiguous candidates) because inotify/notify overflow or coalescing can drop events; do not use
  watcher events as the only correctness mechanism for content hashes.

### Git metadata watcher

Commits, branch switches, resets, and rebases change HEAD without touching working files, and the
current watcher explicitly ignores `.git`. Add a git-metadata watcher covering:

- resolved git dir (`git rev-parse --git-dir`; `.git` may be a file for worktrees/submodules) and
  `commondir` for linked worktrees, where shared refs/packed-refs live,
- `HEAD` and the current branch ref file,
- `<common-git-dir>/refs/**` and `<common-git-dir>/packed-refs`,
- detached HEAD changes.

Filter to ref metadata only; ignore `.git/index`, lock/temp files, and object churn. On change:
invalidate cached HEAD candidate/worktree delta, emit UI refresh, and update HEAD identity even when
the working tree is unchanged. Add a cheap ref-fingerprint check at request boundaries as a safety
net for missed events (direct ref-file reading is preferred over spawning `git rev-parse` on every
request).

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
- Agent: `run_post_edit_hook[_with_paths]`, `session.rs` post-tool hook/sink, `tools/repo.rs`,
  `AgentRuntime::revert`.
- Schema constants: `INDEX_SCHEMA_VERSION = 1`, `DELTA_CACHE_SCHEMA_VERSION = 1`; tables
  `cached_repos`, `indexed_files`, `delta_cache`.
- CLI removal inventory: `crates/topos-cli`, workspace member entry, README CLI usage, and
  `package.json` `dev:server` script that runs `topos-cli serve`.

### Step 1 — Supported-file boundary + working manifest

Create the central supported-file classifier and a `WorkingManifest` (supported path → content hash,
completeness flag, generation).

- Reuse existing ignore/package-root semantics in one classifier; ensure gitignore/topoignore/language/
  size/regular-file filtering is identical for index, watcher, manifest, delta, search, and APIs.
- Persist manifest metadata in SQLite; add BLAKE3 content-hash utility and `blake3` dependency.
- Integrate manifest updates into refresh/sync/watcher paths and initial hydration.
- Implement startup/restart hash verification: hash all supported files before ready; reuse persisted
  `indexed_files` extraction when hash matches; parse only changed/new files.
- Implement global snapshot readiness state and not-ready result for all server feature consumers.
- Tests: ignored/unsupported filtering, content-equality reuse, same-size edit rehash, complete vs
  partial warmup manifest, restart verifies hashes while skipping re-parse of unchanged files,
  readiness not satisfied until verification/context/HEAD complete.

### Step 2 — Unified extraction + operation delta path

Unify extraction so the after-side parse of a touched supported file feeds both delta and context.

- Replace `DeltaParseCache`/ad-hoc parsed maps with an in-memory parsed state cache keyed by
  path/content hash (holds source + `ParsedFile` tree while active/dirty). Parse before and after
  sides for delta folding, reusing cached parsed state when content hash matches; parse the after
  side once and reuse that result for the context index update.
- Add an agent mutation tool contract: capture pre-state for targeted supported files before writing;
  preserve mutation/touched-path metadata even on tool errors/partial writes; after the tool
  finishes, update manifest + context extraction atomically for all touched supported files; then
  fold pre/post state for those paths.
- Reuse existing analysis functions over the folded before/after parsed files:
  `detect_extracted_functions`, `compute_edges`, `build_clusters`/classification,
  `make_raw_file_diff`/`find_uncovered_hunk` for parse-error/top-level hunks.
- `run_post_edit_hook` returns the operation delta (not a full HEAD-vs-worktree delta). Implement the
  compact `<edit_impact>` projection and append it plus boundary warnings to the mutating tool
  result before recording the tool message. Keep `<boundary_warning>` format/dedup behavior. Shell
  mutations bypass this hook path; revert/checkpoint reconciliation does not emit an edit-impact
  block.
- Enrichment always uses the complete after-state context index, excluding changed paths; no
  unenriched fallback while the snapshot is not ready. Global readiness gate blocks agent/session
  startup until ready.
- Parse errors inside supported files produce unmapped/raw diff entries; unsupported files produce no
  fancy delta.
- Tests: net multi-file single operation, write-then-revert empty delta, parse error, mixed
  supported/unsupported touch, boundary warnings from operation delta, after-side parsed once/shared
  with context, before-side cache reuse, compact impact projection content/caps/dedup, partial-write
  reconciliation, no git subprocess on operation hot path.

### Step 3 — HEAD candidate + worktree delta + watchers

- Add git metadata watcher (including linked-worktree `commondir`) and HEAD ref-fingerprint check;
  track `head_oid` / unborn HEAD.
- Implement worktree delta against the indexed working snapshot (HEAD only):
  - enumerate changed supported paths vs HEAD (including untracked/renamed/deleted as git reports),
  - materialize before sources for changed paths via existing git batch read,
  - fold against current working state, enrich with complete context, cache latest delta keyed by
    `(repo, head_oid, working_generation)`.
- Integrate working-tree watcher updates into manifest/context and UI refresh events; shell/external
  edits update UI delta without operation deltas.
- Keep SSE as refresh notifications; no `acked_version`/envelope version protocol. Operation deltas
  must not be written into the server’s worktree-delta cache; UI refetches after snapshot updates.
- Tests: UI delta for modify/add/delete/untracked/rename, ignored/unsupported excluded, HEAD commit
  without working change invalidates delta and emits refresh, branch switch/checkout detection,
  linked worktree ref tracking, watcher burst atomicity, missed-event safety net, global readiness
  gate behavior.

### Step 4 — Remove old caches/invalidation, remove CLI, simplify internal API

Once new paths pass differential tests:

- Delete `delta_cache` table and `load_delta`/`upsert_delta`/`invalidate_worktree_deltas`.
- Delete `RepoIndexCache::{get_cached_delta, store_delta, compute_delta_unriched_cached}` and
  `DeltaParseCache`/`cached_parsed`.
- Delete `handle_delta`’s unenriched-then-enrich branch, persisted delta storage, and old
  `DeltaCache` key/invalidation logic (retain at most a latest worktree-delta cache keyed as above).
- Collapse `/api/delta`, `/api/neighborhood`, and `/api/file-lines` delta/HEAD-side lookups onto the
  same indexed snapshot service; remove duplicate `handle_neighborhood` computation.
- Simplify the private UI API:
  - remove `base`/`head` parameters from `/api/delta` and `/api/neighborhood` (always worktree vs
    current HEAD),
  - `/api/file-lines` supports only current working-tree and current HEAD sides (no arbitrary refs),
  - remove or reject arbitrary ref ranges in `review_changes`,
  - drop endpoint params/fields that exist only for generic CLI/API compatibility.
- Update the UI to remove the arbitrary base-ref selector/comparison; branch/HEAD changes refresh the
  current worktree delta.
- Remove `run_post_edit_hook` HEAD-delta recomputation; session/UI sink becomes a snapshot-updated
  refresh notification (plus compact operation impact/warnings for agent UI), not a worktree-delta
  payload.
- Bump/consolidate schema version; ensure `delete_repo`/`clear` purge manifest/context/HEAD state.
- Remove `crates/topos-cli` from the workspace and delete its source/docs references. Provide a
  minimal non-CLI `topos-server` dev binary/entry point (with no product CLI surface) and update
  `package.json`/README dev instructions so `npm run dev` and browser/Tauri development still run
  the server.
- Replace `delta_needs_enrichment`/old gates with the global completeness/readiness gate; cheap skip
  when no changed nodes exist is fine, but never serve unenriched deltas or expose agent interaction
  before ready.

### Step 5 — Lazy projections and output tuning (future, separate from correctness)

Once correctness/parity is established:

- Make `NodeDelta.structural_hunks` and `text_diff` lazy/`Option`, materialized in neighborhood/
  file-lines/drill-down endpoints keyed by content hash instead of eagerly in every fold.
- Tune the compact edit-impact projection and wording based on actual agent traces; keep detailed
  hunks/manifest available via `review_changes`/drill-down rather than ordinary edit output.
- If measurements show before-side parsing is material, evaluate caching a compact serializable AST
  summary per content hash (rather than retaining full trees for all files or storing only per-pair
  change sets).

---

## Risks and notes

- **Pre-image capture contract:** mutation tools must capture old source/hash for targeted files
  before writes (or reuse prior in-memory parsed state); doing this only after execution loses
  uncommitted pre-state. Error/partial-write paths must still carry touched paths/mutation state to
  reconcile actual disk changes. Shell/external edits intentionally bypass operation deltas.
- **Watcher races/missed events:** shell/external writes can race UI requests; use atomic batches,
  targeted re-hash/refresh barriers where needed, and a missed-event safety net. Content hash remains
  the correctness boundary rather than trusting mtime alone.
- **HEAD/ref tracking:** gitdir can be a file for worktrees/submodules and linked worktrees use
  `commondir` for shared refs; packed refs and detached HEAD must be handled. Commits change HEAD
  semantics with zero file diff — always invalidate/refresh on HEAD movement.
- **Supported classification consistency:** ignore rules, language support, size/regular-file guard,
  and parse-error handling must agree across manifest, index, watcher, UI, and agent. Changing
  SystemDelta to supported-only changes prior `unmapped_hunks` conservation expectations/golden
  tests (e.g. the existing test expecting `package.json` in `unmapped_hunks`); update tests
  deliberately.
- **Cold-start completeness:** one global readiness gate means the server must warm up
  independently of requests; before ready, all agent interaction and SystemDelta APIs fail closed
  with a uniform not-ready response and no per-feature degraded behavior. Restart readiness includes
  full content-hash verification, which may add hashing I/O latency but avoids stale manifests from
  edits made while no watcher was running.
- **File renames between worktree snapshots:** symbol-level cross-file similarity move detection
  already exists (`matcher.rs`), but git-less file-rename mapping used for module/import normalization
  is not derived from similarity. Agent edit tools don't rename paths; if a future tool does, supply
  rename hints or detect identical-hash paths. Worktree-vs-HEAD can use git rename data.
- **Atomicity/restarts:** commit manifest + context + generation atomically per operation/batch;
  handle DB lock/busy and crash between disk write and state update. The server is the single
  writer/owner; CLI removal and isolated test cache paths avoid cross-process write coordination.
- **No arbitrary commit ranges:** removing the CLI and narrowing the private server API drops
  `base..head` support; error clearly if any internal/UI path attempts it and defer a separate
  implementation.
- **Operation impact output:** compact `<edit_impact>` content/format is a starting point; model
  quirks require empirical tuning after agent testing. Keep detailed diffs out of ordinary edit
  results and preserve full details via `review_changes`/drill-down.
- **AST parsing strategy:** Option A (parse both sides, share after-side parse with context) is the
  approved initial approach. Revisit a serializable compact AST-summary cache only if measurements
  after removing git reveal before-side parsing is material; storing only per-pair AST change sets
  is insufficient for arbitrary subsequent edits/HEAD comparisons.
- **Fidelity:** folding changes only *how* the diff is produced; tree-sitter syntax fidelity, parse
  degradation, and SCIP semantic upgrades (ROADMAP §4) remain separate concerns. Structural diff
  still needs source/tree for both sides of changed supported files.

## Exit criteria for the whole migration

1. Agent mutation tool operation delta is computed from pre/post working-state manifests with no git
   subprocess on the hot path; unchanged files are not rehashed/reparsed; the after side of each
   changed supported file is parsed once and shared between delta folding and context extraction,
   with before-side parsed state reused when cached.
2. No `SystemDelta` value round-trips through SQLite; no durable source blob table or delta cache;
   no invalidation of worktree deltas; no `acked_version`/snapshot-history protocol.
3. Worktree-vs-HEAD UI delta is correct for supported modify/add/delete/untracked/rename cases,
   excludes ignored/unsupported files, and refreshes on both working-tree and HEAD metadata changes
   without requiring file content changes.
4. No-op/no-change turn parses zero files; shell/external edits refresh UI delta via watcher; one
   global readiness gate blocks all server agent interaction and SystemDelta APIs until manifest
   verification, context index, and HEAD identity are complete, with no per-feature partial output.
5. Unsupported-file fancy operations fail gracefully; standard file/git tools remain functional.
6. Differential/golden tests against the legacy git-based pipeline pass for supported-file manifest
   rendering, structural hunks, `unmapped_hunks` (parse/top-level), fidelity, and boundary warnings
   across the scenarios in Step 2/3 tests; unsupported-file conservation tests are updated to the
   new supported-only boundary.
7. `grep` for `delta_cache`, `DeltaParseCache`, `compute_delta_unriched`, `store_delta`,
   `get_cached_delta`, `invalidate_worktree_deltas`, `acked_version` returns nothing outside tests
   explicitly documenting removed legacy paths.
8. `crates/topos-cli` is removed, UI/dev-server workflows run through a non-CLI server entry point,
   the private UI API always operates on current `HEAD` vs indexed working snapshot, and mutating
   agent tools append the compact `<edit_impact>`/boundary-warning projection rather than a full
   manifest.
