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

These numbers motivate the design below: make the indexed working snapshot authoritative, remove git
from the working-state refresh hot path, and share context extraction with delta parsing. The edit
tool's existing SystemDelta-derived response feedback is removed entirely; agents request structural
review explicitly via `review_changes`.

## Scope

The deliverable is the **Topo Code** UI and its in-process agent harness, backed by a single
server-owned working snapshot per repository. The UI works with one active repository at a time and
selects it through an explicit repo-load endpoint (e.g. `POST /api/repo/load`); switching active
repos stops the previous repo's watcher/warmup and starts/resets readiness and warmup for the newly
active repo. API requests still identify the repository explicitly via a `repo` parameter; the
server keeps snapshot, readiness, and watcher state keyed by canonical repo path. Throughout this
document, **indexed features** means features backed by the Topo engine's working snapshot, manifest,
context index, and `SystemDelta`; standard file, search, shell, and git tools are **standard
features**.

The initial deliverable supports one `SystemDelta` operation:

1. **Worktree delta** — all uncommitted supported-file changes vs `HEAD`, for UI/human review.

Agent `edit`/`write` tool responses contain **no `SystemDelta`-derived information**: no boundary
warnings, changed-symbol/dependency impact summaries, compact edit-impact projections, or embedded
delta/manifest payloads. This feedback feature is removed, not deferred. Agents inspect changes
explicitly with `review_changes` (or the UI worktree delta). Operation-scoped delta machinery is not
part of this migration.

### Invariant

At least one side of every comparison is guaranteed to be a complete Topos-indexed working
snapshot. We do **not** support arbitrary comparisons between two unrelated git states.

### Non-goals for this migration

- Comparing two arbitrary commits (`base..head` ranges). May be revisited later.
- Snapshot history, `acked_version`, stale-ack handling, or multi-consumer version synchronization.
  The UI is allowed to lag slightly behind working-tree mutations; desktop + web simultaneous sync
  is not a production use case.
- Any `SystemDelta`-derived content in agent mutation tool responses, including edit-time boundary
  warnings, `<edit_impact>`/`<boundary_warning>` blocks, changed-symbol/impact summaries, and
  per-tool-call operation-delta feedback. This feature is removed, not deferred; see “Removed:
  edit-tool SystemDelta feedback”.
- Parallel work across multiple repositories in the UI; the API still carries explicit repo
  identity for stateless requests and future flexibility.
- Indexed analysis (RepoIndex, symbol extraction, SystemDelta, enrichment) for unsupported files.
- Durable source/content blob storage in SQLite. See “Persistent state”.
- A product CLI. `crates/topos-cli` is already removed; keep the minimal non-CLI server entry point
  and re-add a thin CLI wrapper around mature core functionality later if useful.
- Public/external HTTP API compatibility. The server API is a private backend for the UI and may be
  simplified or reshaped freely.
- Cross-process shared index snapshots. The server process is the single owner/writer of the
  working snapshot, manifest/context DB, watchers, and agent runtime.
- ~~Git reftable ref storage support in the git-metadata watcher~~ — **landed**: the watcher now
  watches `reftable/` for `extensions.refStorage=reftable` repos; HEAD resolution still falls
  back to `git` for reftable (no direct table parsing), with the request-boundary check kept as a
  missed-event safety net.

---

## Supported-file boundary

Define one central classifier with distinct predicates for ignore rules vs indexed-feature
eligibility, shared by manifests, watchers, `RepoIndex`, delta computation, enrichment, UI APIs, and
agent tools.

Three ignore tiers:

- **Git-ignored** (`.gitignore` stack and git excludes): excluded from indexed features and hidden
  from default agent search/discovery; explicit reads and `include_ignored` search remain available.
  `.gitignore` files are nested normally and git excludes/global excludes are honored.
- **Indexed-ignored** (repo-root `.topoindexignore`): excluded from manifests, context index,
  RepoIndex, SystemDelta, enrichment, and indexed UI state, but still visible to standard agent
  tools (`grep`, `glob`, `read`, `edit`, `write`).
- **Agent-hidden** (repo-root `.topoagentignore`): invisible to all path-based agent tools, even
  with `include_ignored`; implies indexed-ignored so indexed features cannot leak paths or symbols.
  `grep`/`glob` always exclude it, `read`/`edit`/`write` reject explicit paths with a clear error,
  and `find_references`/`repo_outline`/`review_changes` never include it. The `shell` tool is an
  escape hatch unless sandboxed; document this limitation rather than pretending path filtering
  secures shell output.

`.topoignore` is not part of this design and gets no migration/legacy alias: no one uses it, the
project is malleable, and the repo is private. Remove existing `.topoignore` support and all
references from code, tests, tool schema descriptions, tests, and docs (including `ROADMAP.md`).

```text
is_indexed_ignored(path) = gitignored OR .topoindexignore'd OR .topoagentignore'd
is_agent_hidden(path)    = .topoagentignore'd

supported(path) = regular file
                  AND LanguageId::from_path(path).is_some()
                  AND size <= MAX_INDEX_FILE_BYTES
                  AND not is_indexed_ignored(path)
```

Implications:

- Classification must come from one implementation with one ignore-rule precedence (`.gitignore`
  stack, git excludes, `.topoindexignore`, and `.topoagentignore` via the `ignore` crate) and must
  not depend on a `git` subprocess on hot paths. Replace the divergent checks currently in
  `list_repo_files`, `sync_paths`, search tools, and the server watcher. Apply `.topoagentignore`
  last: a negation in `.topoindexignore` or `.gitignore` must never re-include an agent-hidden path.
- Manifests, symbol extraction, context index, RepoIndex, SystemDelta, and indexed watcher-driven
  state updates are bounded to supported files.
- Unsupported files remain available through standard/non-indexed features (normal file read/edit/
  write, shell, generic file views, etc.), subject to `is_agent_hidden` for agent tools.
  `/api/file-lines` is a generic file viewer for any non-agent-hidden file, serving current working
  tree or current HEAD from disk/git even when the file is unsupported; invalid UTF-8/binary files
  return a clear decode/unsupported error rather than corrupt text.
- Indexed features requested directly on unsupported/ignored paths must fail gracefully with a clear
  “unsupported file” error rather than returning partial or misleading structural results.
- A supported-language file with a syntax/decoding/parse error is still **supported**, but its indexed
  analysis degrades: it contributes raw/unmapped diff data rather than symbol nodes, matching current
  `unmapped_hunks` behavior for parse errors and top-level hunks. Unsupported/ignored files are no
  longer dragged into SystemDelta merely for diff conservation.
- UI “uncommitted changes vs HEAD” is scoped to supported files.
- Editing `.topoindexignore`, `.topoagentignore`, or any `.gitignore`/git exclude file that affects
  indexed eligibility is a structural change that refreshes the manifest/context and must trigger a
  reconcile; these files are watched alongside package markers.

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

Changed-path source/state completeness is established per request as part of computing the worktree
delta; if it cannot be established, the request fails rather than returning partial output.

**One global readiness gate governs the external-facing server surface:**

- Warmup starts at server startup (default repo) or an explicit repo-load request, independently of
  any indexed request.
- Until the snapshot is ready, **all** SystemDelta/indexed endpoints **and all agent
  interaction/mutation endpoints** are unavailable. There is no per-feature degraded behavior,
  partial manifest, known-unenriched delta, or boundary warning from a half-warmed context index.
- Allowed while not ready: static UI assets, `/api/health`/status (extended to report active repo,
  readiness, and warmup phase), SSE warmup progress events, the explicit repo-load endpoint,
  configuration endpoints (`/api/agent/settings`, model-provider and search-provider management),
  read-only session listing, and index-cache management. Blocked: `/api/delta`,
  `/api/neighborhood`, `/api/file-lines` indexed/delta lookups, `/api/agent/prompt`, stop/revert/
  reset, session load/delete, and all other snapshot-backed agent operations.
- Not-ready responses use one uniform shape/status: HTTP `503` with JSON containing
  `error_code: "snapshot_not_ready"`, the canonical `repo`, and a human-readable `message`. Warmup
  progress events identify the repo, phase (manifest verification/hash, context build, HEAD
  resolution), and completion state so the UI can enable agent/delta controls once ready.
- The private API has no external compatibility surface, so this gate does not need a per-endpoint
  compatibility contract table beyond the allowed list above.
- Standard core tool implementations remain usable internally in unit tests, but are not exposed
  through the server/UI while the snapshot is not ready.
- Readiness on cold server start/restart includes verifying current content hashes (see “Content
  hashing and change detection”).

### Worktree delta semantics

- Compare the indexed working snapshot against `HEAD`. The working side is the indexed snapshot;
  HEAD is a candidate materialized lazily from git for changed supported paths only.
- Enumerate changed supported paths (tracked diff, deletions, untracked non-ignored files, git rename
  info where available), materialize before source from git for changed paths, and reuse the
  current disk/state after source.
- Cache the latest worktree delta keyed by `(repo, head_oid, working_generation)`. Invalidate on any
  working snapshot update or HEAD change.
- Keep `review_changes` as the on-demand full manifest renderer for the current worktree-vs-HEAD
  delta; remove its arbitrary `base`/`head` parameters.
- The SSE/file-watcher contract remains “something changed, refetch the current UI delta”; the UI
  may lag slightly behind working-tree mutations and needs no per-client version/ack protocol.

### Indexed agent tool freshness

- `review_changes` and `find_references` (and other snapshot-backed agent tools such as
  `repo_outline` when convenient) must reflect the agent's own prior `edit`/`write` changes in their
  output rather than waiting on the debounced watcher.
- Before serving those tools, perform an efficient targeted reconcile: re-hash paths known to have
  been touched by prior mutations (and any cheap metadata-probe candidates), update the manifest/
  context atomically while reusing the shared parsed-state cache, and fold/refresh the worktree
  delta as needed. The exact mechanism is implementation-defined; no full-repo rescan should be
  required for a small touched set.
- Full adversarial race handling against simultaneous human/shell writes is not required; the
  guarantee is that agents see an accurate review of their own changes.
- Tests: `edit` followed immediately by `review_changes` or `find_references` (without sleeping or
  waiting for watcher debounce) sees created/changed/removed symbols and callers accurately, with no
  git subprocess on the reconcile hot path.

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
- In-memory parsed-file/source cache keyed by path/content hash for current dirty/changed files
  during watcher refresh and worktree delta folding; throwaway, not durable.

### Remove

- `delta_cache` table and `load_delta`/`upsert_delta`/`invalidate_worktree_deltas`.
- `RepoIndexCache::{get_cached_delta, store_delta}`.
- Durable `state_entries` postcard(FileEntry) source/content blob table from the earlier brainstorm.
- CLI-only paths (already removed with `crates/topos-cli`); keep the minimal non-CLI server runner.

### Why no durable source blobs in SQLite

With the narrowed scope, durable source blobs are not required:

- Worktree deltas get before source from git for changed supported paths and after source from
  disk/state; unchanged paths need only persisted extraction already in `indexed_files`.
- The watcher refresh parses a changed supported file once after-side and shares that `ParsedFile`
  with context extraction and worktree delta folding; the before side is parsed on demand or reused
  from in-memory parsed state for that content hash. Operation-scoped deltas and tool-call feedback
  are not part of this migration, so no pre-tool source capture is needed either.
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
- Supported classification is path/stat/ignore-based, not content-validity-based. Manifest hashing
  and source loading must preserve raw bytes rather than decoding through `String::from_utf8`.
- A supported file that is invalid UTF-8 is still **supported**, but its indexed analysis degrades:
  no `ParsedFile`/symbols, and a file-level raw/unmapped delta entry with a distinct decode-error
  reason (no misleading textual hunks). Persist the analysis outcome/status so a hash match after
  restart distinguishes “analyzed, no symbols” from “never parsed.”
- An I/O read failure while verifying or refreshing a supported file means manifest completeness
  cannot be established: fail closed (stay not ready / surface error) or retry rather than silently
  omitting the path. A file disappearing mid-scan may be treated as deleted; permission errors may
  not.

---

## Watchers and HEAD tracking

The server process owns snapshot state, SQLite cache, watchers, and agent runtime keyed by canonical
repo path. The UI works with one active repository at a time.

### Repo load and switching

- Add an explicit repo-load endpoint (e.g. `POST /api/repo/load`) that accepts a repo path,
  canonicalizes it, rejects invalid/non-git paths, sets the active repo, and returns the canonical
  identity plus readiness/warmup state. Indexed/agent requests naming a repo other than the active
  loaded repo fail with a clear “repo not loaded/active” error; the UI calls load on switch.
- On load/switch: stop the previous active repo's working-tree and git-metadata watchers, cancel its
  in-flight warmup, retain its persisted manifest/context cache in SQLite, and start/reset
  readiness, warmup, and watcher state for the new active repo. Only the active repo warms/watches;
  switching back re-verifies content hashes before ready.
- If the UI switches repos while an agent prompt/turn is in flight, show a warning modal. On
  Confirm, stop the in-flight agent through the normal stop path and reset/repoint the agent runtime
  to the new active repo (no active session binding is carried across repos; persisted per-repo
  session history remains). Cancel leaves the old repo active. An idle loaded session does not
  trigger the warning modal, but a repo load clears the active session binding.
- Tests: load/switch updates active watcher and warmup, old watcher stops, non-active repo requests
  fail clearly, Confirm on the in-flight warning stops the agent and switches, Cancel preserves state.

### Working-tree watcher

- Existing watcher path handles all working-tree mutations (human, shell, and agent edit/write
  tools) and updates the indexed working snapshot via the normal refresh path.
- Apply watcher batches atomically to the manifest/context so UI readers never observe a partially
  applied multi-file edit.
- Watch only paths that can affect supported state using the central classifier; ignore
  unsupported/ignored paths for indexed state.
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

Reftable ref storage is now supported by the git-metadata watcher: for
`extensions.refStorage=reftable` repos the watcher installs watches on the `reftable/` table
stacks (see `spawn_git_metadata_watcher`), so HEAD changes are picked up eagerly. HEAD identity
resolution itself still shells out to `git` for reftable (no direct table parsing), and the
request-boundary fingerprint check remains as a missed-event safety net.

---

## Implementation plan

### Pre-step — Remove edit-tool SystemDelta feedback (standalone)

Land this immediately before migration work as an isolated change; it is independent of the snapshot
redesign and should not wait for Steps 1–4.

- Delete `run_post_edit_hook[_with_paths]`, `extract_boundary_warnings`/
  `format_boundary_warning_block` if they have no remaining non-tool consumers (keep manifest /
  `review_changes` boundary warnings, which are rendered separately by `topos-protocol`), the
  post-tool hook/sink in `session.rs`, `DeltaSink`, and the server's delta-sink plumbing/suppression.
- Remove `ToolCallCompleted` fields (`boundary_warning`, `post_edit_hook_ms`) and
  `DeltaUpdated.boundary_warnings`; remove session boundary-warning dedup and block formatting.
  `edit`/`write` return only standard tool output and touched-path metadata internally; nothing
  `SystemDelta`-derived enters model history.
- Update `crates/topos-agent/src/tools/schema.rs` and session prompt text that mentions edit-time
  feedback; `review_changes` remains the explicit on-demand structural review tool.
- Update the UI (`AgentPane.tsx` and client event/turn types) to stop parsing/rendering
  `<boundary_warning>` and boundary-warning tool cards; mutation tool cards show the standard result.
- Tests: `edit`/`write` results contain only standard output with no delta/impact/boundary content;
  no post-tool hook/delta sink is invoked; UI no longer expects boundary-warning fields;
  `review_changes` still renders manifest boundary warnings.

### Step 0 — Inventory

Keep the existing call graph map but adjust deletions:

- Engine: `compute_delta[_unriched*|_with_index]` / `compute_delta_from_files*` all funnel through
  `compute_delta_from_files_with_roots_cached` (`engine.rs`).
- Git: `read_changed_files`, `resolve_delta_key`.
- Index/cache: `RepoIndexCache`, `CachedRepo`, `sync_paths`, `compute_delta_unriched_cached`.
- Store: `index_store::{load_delta, upsert_delta, invalidate_worktree_deltas, ...}`.
- Server: `handle_delta`, `spawn_index_warmup`, `handle_neighborhood` duplicate compute path,
  `spawn_repo_watcher`, `DeltaCache`, `DeltaSink`.
- Agent: pre-step items above (verify gone), plus `tools/repo.rs`, `AgentRuntime::revert`.
- UI: pre-step warning parsing/rendering (verify gone); repo-switch confirmation modal and
  readiness/load UI will be added in Steps 3/4.
- Schema constants: existing `INDEX_SCHEMA_VERSION` and `DELTA_CACHE_SCHEMA_VERSION`; tables
  `cached_repos`, `indexed_files`, `delta_cache`.
- CLI: `crates/topos-cli` is already removed; verify no residual CLI source/docs references remain
  and keep the minimal `topos-server` dev entry point.

### Step 1 — Supported-file boundary + working manifest

Create the central supported-file classifier and a `WorkingManifest` (supported path → content hash,
completeness flag, generation).

- Reuse existing ignore/package-root semantics in one classifier; implement the separate
  `is_indexed_ignored`/`is_agent_hidden` predicates and ensure gitignore/topoindexignore/
  topoagentignore/language/size/regular-file filtering is consistent across index, watcher,
  manifest, delta, search, and APIs.
- Remove `.topoignore` completely (no migration/legacy alias): delete its loader, tests, schema
  descriptions, and doc references including `ROADMAP.md`; recognize only `.topoindexignore` and
  `.topoagentignore` at repo root plus the gitignore stack/git excludes. Make `.gitignore`/exclude
  edits trigger a structural reconcile and watch those files.
- Persist manifest metadata in SQLite; add BLAKE3 content-hash utility and `blake3` dependency.
- Integrate manifest updates into refresh/sync/watcher paths and initial hydration.
- Implement startup/restart hash verification: hash all supported files before ready; reuse persisted
  `indexed_files` extraction when hash matches; parse only changed/new files.
- Implement global snapshot readiness state, the allowed/blocked endpoint split, the uniform
  `503 snapshot_not_ready` response, health/status readiness fields, and progress phases.
- Implement the explicit repo-load endpoint and active-repo/watcher lifecycle (see “Repo load and
  switching”), including rejecting requests for non-active repos.
- Implement `/api/file-lines` as a generic non-agent-hidden file viewer for current working tree or
  current HEAD (including unsupported files), with clear decode errors for invalid UTF-8/binary.
- Tests: ignored/unsupported/agent-hidden filtering, `.topoignore` absent, content-equality reuse,
  same-size edit rehash, invalid UTF-8 handling, complete vs partial warmup manifest, restart
  verifies hashes while skipping re-parse of unchanged files, readiness not satisfied until
  verification/context/HEAD complete, allowed endpoints work pre-ready while blocked ones return the
  uniform error, load/switch behavior.

### Step 2 — Unified extraction + snapshot refresh

Unify extraction so the after-side parse of a changed supported file feeds both delta and context.

- Replace `DeltaParseCache`/ad-hoc parsed maps with an in-memory parsed state cache keyed by
  path/content hash (holds raw/source bytes + `ParsedFile` tree for current dirty/changed files).
  Watcher/refresh parses each changed supported file once after-side and reuses that result for the
  context index update and worktree delta folding; the before side is parsed on demand from git for
  worktree delta, reusing cached parsed state when content hash matches.
- The pre-step already removed edit-tool `SystemDelta` feedback. Keep this boundary intact in the
  new snapshot path: `edit`/`write` perform the filesystem mutation and return only their standard
  localized tool result; they must not run a post-tool hook/sink, compute `SystemDelta`, or append
  any `SystemDelta`-derived block to model-visible output. Agent edits behave like standard
  working-tree mutations and are picked up by the watcher; `AgentRuntime` revert/checkpoint
  operations reconcile/refresh the snapshot through the normal refresh path. Agents inspect
  structural changes by calling `review_changes` on demand; snapshot refresh events remain
  notifications only.
- Implement the agent tool freshness barrier (see “Indexed agent tool freshness”):
  `review_changes`/`find_references` (and other snapshot-backed agent tools as applicable) perform a
  targeted reconcile/re-hash of the agent's touched paths before serving output, sharing the parsed
  state cache and updating manifest/context/delta generation atomically. They must not depend on
  waiting for the debounced watcher; UI requests retain watcher-lag allowance.
- Reuse existing analysis functions over the folded before/after parsed files:
  `detect_extracted_functions`, `compute_edges`, `build_clusters`/classification,
  `make_raw_file_diff`/`find_uncovered_hunk` for parse-error/top-level hunks.
- Enrichment always uses the complete after-state context index, excluding changed paths; no
  unenriched fallback while the snapshot is not ready. Global readiness gate blocks agent/session
  startup until ready.
- Parse/decode errors inside supported files produce unmapped/raw entries; unsupported files produce
  no indexed delta.
- Tests: after-side parsed once/shared with context and worktree delta, before-side cache reuse,
  parse/decode error handling, mixed supported/unsupported worktree changes, ignore tiers, no git
  subprocess on watcher-driven manifest/context refresh hot path (worktree-delta enumeration may use
  git), `edit`/`write` results contain only standard tool output, and `edit` followed immediately by
  `review_changes`/`find_references` reflects the edit without waiting for watcher debounce.

### Step 3 — HEAD candidate + worktree delta + watchers

- Add git metadata watcher (including linked-worktree `commondir`) and HEAD ref-fingerprint check;
  track `head_oid` / unborn HEAD.
- Implement worktree delta against the indexed working snapshot (HEAD only):
  - enumerate changed supported paths vs HEAD (including untracked/renamed/deleted as git reports),
  - materialize before sources for changed paths via existing git batch read,
  - fold against current working state, enrich with complete context, cache latest delta keyed by
    `(repo, head_oid, working_generation)`.
- Integrate working-tree watcher updates into manifest/context and UI refresh events; human, shell,
  and agent edit/write changes all update the UI delta through this path.
- Keep SSE as refresh notifications; no `acked_version`/envelope version protocol. The server’s
  worktree-delta cache holds only worktree-vs-HEAD deltas; UI refetches after snapshot updates.
- Tests: UI delta for modify/add/delete/untracked/rename, ignored/unsupported/agent-hidden excluded,
  HEAD commit without working change invalidates delta and emits refresh, branch switch/checkout
  detection, linked worktree ref tracking, watcher burst atomicity, missed-event safety net, global
  readiness gate behavior, repo load/switch watcher lifecycle and in-flight-agent confirmation,
  reftable watcher tracks branch switch/commit and emits refresh.

### Step 4 — Remove old caches/invalidation; simplify internal API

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
  - `/api/file-lines` supports only current working-tree and current HEAD sides (no arbitrary refs)
    and remains a generic viewer for unsupported non-agent-hidden files, with clear decode errors,
  - remove or reject arbitrary ref ranges in `review_changes`,
  - add/keep the explicit repo-load endpoint; keep explicit repository identification via the `repo`
    parameter and maintain per-repo snapshot/readiness/watcher state keyed by canonical path, even
    though the UI works with one active repo at a time; reject requests for non-active repos,
  - remove now-unused branch-selector plumbing such as `/api/branches` if the UI no longer needs it,
  - drop other endpoint params/fields that exist only for generic CLI/API compatibility.
- Update the UI to remove the arbitrary base-ref selector/comparison and call the repo-load endpoint
  on repo switch; show the in-flight-agent warning modal and stop the agent on Confirm; branch/HEAD
  changes refresh the current worktree delta; enable agent/delta controls only when readiness is
  ready.
- Verify the pre-step removal of `run_post_edit_hook`, related boundary-warning helpers, the
  post-tool delta sink, and all tool-response/UI plumbing that surfaces `SystemDelta`-derived
  information from `edit`/`write` remains absent (including any server delta-sink suppression
  left over from the old hook). Agent edits flow through the normal working-tree watcher refresh;
  session/UI refresh events are snapshot-update notifications rather than worktree-delta payloads,
  and `review_changes` remains the on-demand structural inspection path with the freshness barrier.
- Bump/consolidate schema version; ensure `delete_repo`/`clear` purge manifest/context/HEAD state.
- Keep the already-removed `crates/topos-cli` out of the workspace and its source/docs references
  absent. Retain the minimal non-CLI `topos-server` dev binary/entry point (no product CLI surface)
  so `npm run dev` and browser/Tauri development continue to run the server.
- Replace `delta_needs_enrichment`/old gates with the global completeness/readiness gate; cheap skip
  when no changed nodes exist is fine, but never serve unenriched deltas or expose blocked agent
  interaction before ready, while keeping the allowed configuration/status/load endpoints usable.

### Step 5 — Lazy projections (future, separate from correctness)

Once correctness/parity is established:

- Make `NodeDelta.structural_hunks` and `text_diff` lazy/`Option`, materialized in neighborhood/
  file-lines/drill-down endpoints keyed by content hash instead of eagerly in every fold.
- If measurements show before-side parsing is material, evaluate caching a compact serializable AST
  summary per content hash (rather than retaining full trees for all files or storing only per-pair
  change sets).

---

## Risks and notes

- **Watcher races/missed events:** human/shell/agent writes can race UI requests; use atomic
  batches, targeted re-hash/refresh barriers where needed, and a missed-event safety net. Content
  hash remains the correctness boundary rather than trusting mtime alone.
- **HEAD/ref tracking:** gitdir can be a file for worktrees/submodules and linked worktrees use
  `commondir` for shared refs; packed refs and detached HEAD must be handled. Commits change HEAD
  semantics with zero file diff — always invalidate/refresh on HEAD movement.
- **Supported classification consistency:** ignore rules, language support, size/regular-file guard,
  and parse-error handling must agree across manifest, index, watcher, UI, and agent. Changing
  SystemDelta to supported-only changes prior `unmapped_hunks` conservation expectations/golden
  tests (e.g. the existing test expecting `package.json` in `unmapped_hunks`); update tests
  deliberately.
- **Cold-start completeness:** one global readiness gate means the server must warm up
  independently of requests; before ready, all indexed/delta and blocked agent interaction/mutation
  APIs fail closed with the uniform `503 snapshot_not_ready` response and no per-feature degraded
  behavior, while allowed configuration/status/load endpoints remain usable. Restart readiness
  includes full content-hash verification, which may add hashing I/O latency but avoids stale
  manifests from edits made while no watcher was running.
- **Agent tool freshness:** removing the post-edit hook shifts accuracy onto on-demand agent tools.
  `review_changes`/`find_references` must reconcile the agent's own touched paths before serving
  output; do not let debounced watcher timing make an agent review a stale snapshot.
- **File renames between worktree snapshots:** symbol-level cross-file similarity move detection
  already exists (`matcher.rs`), but git-less file-rename mapping used for module/import normalization
  is not derived from similarity. Agent edit tools don't rename paths; if a future tool does, supply
  rename hints or detect identical-hash paths. Worktree-vs-HEAD can use git rename data.
- **Atomicity/restarts:** commit manifest + context + generation atomically per refresh/watcher
  batch; handle DB lock/busy and crash between disk write and state update. The server is the single
  writer/owner per repo state; CLI removal and isolated test cache paths avoid cross-process write
  coordination.
- **No arbitrary commit ranges:** removing the CLI and narrowing the private server API drops
  `base..head` support; error clearly if any internal/UI path attempts it and defer a separate
  implementation.
- **AST parsing strategy:** parse both sides for structural comparison and share the watcher
  after-side parse between context extraction and worktree delta folding. Revisit a serializable
  compact AST-summary cache only if measurements after removing git reveal before-side parsing is
  material; storing only per-pair AST change sets is insufficient for arbitrary subsequent edits/HEAD
  comparisons.
- **Fidelity:** folding changes only *how* the diff is produced; tree-sitter syntax fidelity, parse
  degradation, and SCIP semantic upgrades (ROADMAP §4) remain separate concerns. Structural diff
  still needs source/tree for both sides of changed supported files.

## Exit criteria for the whole migration

1. Working-state refresh/manifest updates require no git subprocess on the hot path; unchanged files
   are not rehashed/reparsed; the after side of each changed supported file is parsed once and shared
   between context extraction and worktree delta folding, with before-side parsed state reused when
   cached. Agent-tool freshness reconcile is targeted (no full-repo rescan and no git subprocess on
   its hot path).
2. No `SystemDelta` value round-trips through SQLite; no durable source blob table or delta cache;
   no invalidation of worktree deltas; no `acked_version`/snapshot-history protocol.
3. Worktree-vs-HEAD UI delta is correct for supported modify/add/delete/untracked/rename cases,
   excludes gitignored/indexed-ignored/agent-hidden/unsupported files, and refreshes on both
   working-tree and HEAD metadata changes without requiring file content changes.
4. No-op/no-change request parses zero files; human/shell/agent edits refresh UI delta via watcher;
   `edit`/`write` responses contain only standard tool results with no `SystemDelta`-derived content
   (no boundary warnings, impact summaries, or delta payloads); `review_changes`/`find_references`
   called immediately after an agent edit reflect that edit without waiting for watcher debounce; one
   global readiness gate blocks indexed/delta and blocked agent interaction/mutation APIs until
   manifest verification, context index, and HEAD identity are complete, with no per-feature partial
   output while allowed configuration/status/load endpoints remain usable.
5. Unsupported-file indexed operations fail gracefully; `.topoagentignore` paths are invisible to
   path-based agent tools; standard file/git tools remain functional; `/api/file-lines` serves
   unsupported non-agent-hidden files as a generic current-worktree/current-HEAD viewer with clear
   decode errors.
6. Differential/golden tests against the legacy git-based pipeline pass for supported-file manifest
   rendering, structural hunks, `unmapped_hunks` (parse/top-level), and fidelity across the scenarios
   in Step 2/3 tests; unsupported-file conservation tests are updated to the new supported-only
   boundary.
7. `grep` for `delta_cache`, `DeltaParseCache`, `compute_delta_unriched`, `store_delta`,
   `get_cached_delta`, `invalidate_worktree_deltas`, `acked_version`, `run_post_edit_hook`,
   `DeltaSink`, `<boundary_warning>`, and `<edit_impact>` returns nothing outside tests explicitly
   documenting removed legacy paths.
8. `crates/topos-cli` remains absent, UI/dev-server workflows run through a non-CLI server entry point,
   and the private UI API always operates on current `HEAD` vs indexed working snapshot.
9. Explicit repo load/switch selects the active repo, stops the old watcher/warmup, rejects
   non-active-repo requests, and confirms/stops an in-flight agent via the UI warning modal; repo
   load clears active session binding while preserving persisted history. `.topoignore` is gone with
   no legacy alias (including tool schemas and active docs). Reftable repos install a git-metadata
   watcher over `reftable/` (HEAD resolution still falls back to `git`, with the request-boundary
   check as a missed-event safety net). The edit-tool feedback removal has landed as its standalone
   pre-step before migration Steps 1–4.

---

## Removed: edit-tool SystemDelta feedback

Earlier proposals kept per-edit operation deltas and compact impact projections as a deferred
nice-to-have. That direction is dropped. The `edit`/`write` tool responses are standard tool output
only and never expose `SystemDelta`-derived information: no `<boundary_warning>` block, no
`<edit_impact>` block, no changed-symbol/dependency summary, no embedded delta/manifest JSON, and no
post-tool hook or delta-sink invocation. This applies to tool-call events and UI tool cards as well
as model-visible results.

This removal lands as the standalone pre-step before migration implementation (see “Pre-step —
Remove edit-tool SystemDelta feedback”). Structural impact review remains available through
`review_changes` on demand and the UI worktree delta. No operation-scoped snapshot pre/post-capture
protocol, projection format, caps, or deferred tests are retained for this migration. Any future
proposal to surface delta information in mutation tool results requires an explicit design change;
it must not be reintroduced as a hidden extension of this migration.
