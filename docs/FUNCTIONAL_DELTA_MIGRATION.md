# Migration: Functional SystemDelta Recomputation

Status: **proposal / brainstorm** — not yet implemented.
Companion to: `docs/PRINCIPLES.md`, `docs/ROADMAP.md`.

## Why

The current `SystemDelta` pipeline recomputes a whole delta from git state (read blobs → parse
before/after with tree-sitter → extract → diff → enrich with whole-repo context → cluster) and then
tries to make that acceptable with layered caches:

- `DeltaParseCache` (per-call `HashMap<path, Arc<ParsedFile>>`, threaded through one function)
- SQLite `delta_cache` keyed `(repo_key, base_sha, head_sha)`, storing whole serialized deltas
- a single-entry in-memory `DeltaCache` in the server
- invalidation rules layered on top (`invalidate_worktree_deltas`, `delta_needs_enrichment` skip,
  `exclude`-set enrichment)

The mess isn't any one cache — it's that **the unit of caching is the whole recomputed snapshot**,
so everything degrades to invalidation bookkeeping. The mismatch: `SystemDelta` bundles two things
with different lifetimes:

- **What changed** (nodes/edges/clusters) — inherently differential, should be O(changed).
- **Context** (unchanged callers, type-ref impact) — needs whole-repo knowledge, changes rarely.

And the agent edits constantly, anchored to git SHAs, so every intermediate edit grows the SHA space
and the cached `(base_sha, head_sha)` keys churn.

## The target design

Stop treating `SystemDelta` as a *snapshot you recompute and cache*. Treat it as a **pure function
over persistent, content-addressed building blocks.**

1. **Persistent per-file symbol state** (the before-side is free; one edit = one tree-sitter parse).
2. **Delta as a pure fold** over two content-addressed `FileState` snapshots → O(changed).
3. **Context stays in the one incremental repo index** (SQLite `indexed_files`), merged only in the
   projection we serve.
4. **Version marker** so agents ask `delta_since(acked)` instead of `delta since git SHA`.

---

## Step 0 — Inventory (what exists today)

Pipeline (call graph):

- `engine::compute_delta` / `compute_delta_unriched[_with_cache]` / `compute_delta_with_index` /
  `compute_delta_from_files[_with_roots]` → all funnel into
  `compute_delta_from_files_with_roots_cached` (the 400-line hot path).
- `git::read_changed_files` + `git::resolve_delta_key` — git input.
- `RepoIndexCache::compute_delta_unriched_cached` — the server-facing entry point.
- `RepoIndexCache::{get_cached_delta, store_delta, hydrate_from_disk, get_or_refresh,
  get_or_refresh_with_stats, sync_paths}` — disk + in-memory index and delta cache.
- `index_store::IndexDiskStore::{load_delta, upsert_delta, invalidate_worktree_deltas,
  load_repo, upsert_files, delete_files, delete_repo}` — SQLite.
- `server::handle_delta` — the HTTP request path with the "compute unenriched, then enrich with
  exclude sets" dance.
- `server::prepare_server` `DeltaSink` closure — receives the agent's last delta.

Schema pieces in `index_store.rs`:

- `INDEX_SCHEMA_VERSION = 1`, `DELTA_CACHE_SCHEMA_VERSION = 1`
- tables: `cached_repos`, `indexed_files`, `delta_cache`

---

## Step 1 — New module `crates/topos-core/src/state.rs`

Content-addressed symbol state. The atom of persistence; immutable.

```rust
// crates/topos-core/src/state.rs (new)
/// Content hash of a file's bytes. Content hash is the correctness boundary;
/// mtime is only an optimization probe.
type ContentHash = [u8; 32];

/// One parsed/extracted file. Immutable. The atom of the symbol state.
pub struct FileEntry {
    pub language: LanguageId,
    pub symbols: Vec<ExtractedSymbol>,
    pub imports: Vec<Import>,
    pub calls: Vec<Call>,
    pub type_refs: Vec<TypeRef>,
    // text payload intentionally excluded so the state stays diffable cheaply
}

/// Content-addressed store: hash -> immutable entry. Structural sharing is the point
/// (identical files collapse to the same blob; unchanged blobs are reused across edits).
pub struct SymbolStore {
    blobs: HashMap<ContentHash, Arc<FileEntry>>,
}

/// Purely functional per-path snapshot: path -> content hash (like a git tree).
pub struct FileState {
    entries: BTreeMap<PathBuf, ContentHash>,
}

impl FileState {
    /// O(changed). Pure: no IO beyond reading changed blobs already in the store.
    pub fn diff(&self, prev: &FileState, store: &SymbolStore) -> Result<DeltaFold>;

    /// Agent-turn primitive: everything that happened at-or-after a known version.
    pub fn delta_since(&self, acked: &VersionStamp, store: &SymbolStore) -> Result<SystemDelta>;
}

/// Intermediate between the fold and the SystemDelta projection.
pub struct DeltaFold {
    changed: Vec<SymbolDiff>,
    // raw per-symbol before/after spans, ops, preservation ratio
}

/// Simple lamport counter (may grow into a per-path vector version later).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionStamp(pub u64);
```

**Tests (Step 1 exit criteria):**

- `diff` publishes only paths whose content hash changed (read the blobs, skip identical).
- N edits to one file in a session: exactly N parses of that file, zero parses of untouched files.
- Two identical files in different paths collapse to one `FileEntry` blob.
- `delta_since(acked)` returns O(changes-after-ack); acked == current version returns empty delta.

**Step 1 verification:** existing delta tests stay green (behavior kept: content-equality reuse,
O(changed) walk), because Step 1 only *adds* the structure — nothing rewired yet.

---

## Step 2 — Rewire the engine to fold, not reparse

Rewrite `compute_delta_from_files_with_roots_cached`'s inner loop as a fold over `FileState::diff`.
Keep the analysis functions as consumers of `DeltaFold` (they keep their bodies; change only what
feeds them):

- `detect_extracted_functions`
- `compute_edges`
- `build_clusters` / `classify_cluster[_with_roots]` / `derive_cluster_archetype` / `derive_cluster_scope`
- `make_raw_file_diff` / `find_uncovered_hunk` (conservation of diff)

New entry points (thin):

```rust
// state.rs / engine.rs
pub fn fold_state(prev: &FileState, cur: &FileState, store: &SymbolStore) -> Result<SystemDelta>;
```

The `SystemDelta` projection keeps its protocol shape (`SystemDelta::to_manifest` unchanged, so
consumers and golden tests are untouched at the wire level).

**Step 2 exit criteria:** `engine::compute_delta` and `compute_delta_unriched*` become two-line
wrappers over `fold_state`, or are deleted (see Step 5).

---

## Step 3 — Move persistence: `RepoIndexCache` + `index_store`

Swap the cache's skeleton from "recompute + store deltas" to "store the state."

```rust
// crates/topos-core/src/index.rs
struct RepoIndexCache {
    repos: HashMap<PathBuf, CachedRepo>,   // unchanged — whole-repo context index
    states: HashMap<PathBuf, SymbolState>, // new: per-repo content-addressed state
    disk:   Option<IndexDiskStore>,
    // delta_parse_caches: REMOVED
}

struct SymbolState {
    store: SymbolStore,
    working: FileState,      // last-known worktree state (head = None case)
    head:   Option<FileState>, // last-known committed state (per branch/ref as needed)
    version: VersionStamp,
}
```

SQLite in `index_store.rs`:

- **Keep `indexed_files`** (unchanged-caller context) exactly as-is — it already is the
  incrementally-refreshed whole-repo index.
- **Drop `delta_cache`** and its methods (`load_delta`, `upsert_delta`,
  `invalidate_worktree_deltas`) — serialized deltas are replaced by persistent state.
- **Add** a durable blob table so first-open after restart rehydrates without re-parsing from git:

```sql
CREATE TABLE IF NOT EXISTS state_entries (
    repo_key     TEXT NOT NULL,
    content_hash BLOB NOT NULL,
    payload      BLOB NOT NULL,      -- postcard(FileEntry)
    PRIMARY KEY (repo_key, content_hash)
);
-- path -> hash mapping is derived from the working tree at load; blobs are the durable part.
-- Optionally: a state_versions table storing (repo_key, version, working_tree_desc) for
-- delta_since across restarts.
```

Methods added to `RepoIndexCache`:

```rust
pub fn get_or_fold_state(&mut self, repo: &Path) -> Result<(&SymbolState, IndexRefreshStats)>;
pub fn apply_file_change(&mut self, repo: &Path, path: &str, source: &str) -> Result<VersionStamp>;
```

`apply_file_change` is the agent-loop hot path: hash → parse if new → insert blob → amend
`FileState` → bump `VersionStamp`. O(1 file). The delta since the last turn is
`working.delta_since(acked)`.

**Step 3 exit criteria:** no code path serializes a whole `SystemDelta` into SQLite; `get_cached_delta`
/ `store_delta` gone; `handle_delta` no longer invalidates worktree deltas.

---

## Step 4 — Agent-turn primitives: `delta_since` + server plumbing

The agent wants "what changed since I last looked," not "since git HEAD."

- `handle_delta` gains an optional `acked_version` query param.
- When present: serve `state.working.delta_since(acked)` — O(changes since stamp), even when the
  agent edits every turn.
- `DeltaSink` (in `topos-server::prepare_server`) carries a stamped envelope:

```rust
#[derive(Serialize)]
pub struct DeltaEnvelope {
    pub version: VersionStamp, // new watermark after applying this delta
    pub acked:   VersionStamp, // what the requester last saw (echo, idempotency)
    pub delta:   SystemDelta,
}
```

- The base-SHA rewinds that currently churn `delta_cache` / `invalidate_worktree_deltas` fall away
  entirely: worktree deltas become a pure function of the current `FileState` + the acked stamp.

**Step 4 exit criteria:** CLI/UI can pass `acked_version`; successive agent edits produce
O(changes-since-ack) responses; no invalidation logic remains for the worktree case.

---

## Step 5 — Delete the dead weight

Once nothing calls them:

- `engine::compute_delta_unriched[_with_cache]`, `compute_delta_from_files[_with_roots]`,
  `compute_delta_from_files_with_roots_cached`, `compute_delta_with_index`
- `git::read_changed_files` for the delta path (still used by the index warm-up scan)
- `index_store::load_delta` / `upsert_delta` / `invalidate_worktree_deltas`
- `RepoIndexCache::{get_cached_delta, store_delta, compute_delta_unriched_cached}`
- `DeltaParseCache` and `cached_parsed`
- the `delta_cache` table; bump/remove `DELTA_CACHE_SCHEMA_VERSION`
- `server::handle_delta`'s unenriched-then-enrich branch and its `delta_needs_enrichment` gate

**Step 5 exit criteria:** `grep` for `delta_cache`, `DeltaParseCache`, `compute_delta_unriched`,
`store_delta`, `get_cached_delta` returns nothing outside this doc.

---

## Step 6 — Lazy projections (future, separate from correctness)

Make per-node one-off projections cheap by deferring them:

- `NodeDelta.structural_hunks` and `text_diff` become lazy/`Option`, materialized in the
  `neighborhood` / `file-lines` / drill-down endpoints (keyed by `ContentHash`) instead of eagerly
  in every fold.
- The current single-entry `DeltaCache` in the server can then shrink to just the last envelope.

---

## Risks & notes

- **First-hydration cost:** building the initial `state_entries` blobs costs a one-time per-repo pass
  — the same work index warmup already pays; it just moves from "warm parity index" to "warm the
  symbol state the delta needs." Consider backfilling state blobs during `spawn_index_warmup`.
- **Schema bumps:** `FileEntry` shape, `IndexedFile`-adjacent structures, and `state_entries` need
  versioning. `INDEX_SCHEMA_VERSION` and `DELTA_CACHE_SCHEMA_VERSION` should be consolidated into one
  bumped schema version.
- **Fidelity:** `fold_state` only changes *how* the diff is produced; tree-sitter `syntax` fidelity,
  SCIP `semantic` upgrades (ROADMAP §4), and `unmapped_hunks` conservation semantics are unaffected.
- **Commit-range deltas** (base = older SHA, head = a commit) still need git blobs for the *before*
  side; the fold makes the *after* side (or both sides when they're cached states) fast. Keep
  `resolve_delta_key` for those paths; only the worktree/agent-loop path becomes SHA-free.

## Exit criteria for the whole migration

1. One file edit + agent turn → `delta_since` response in O(changed) work, no whole-delta
   serialization, no invalidation.
2. No `SystemDelta` value ever round-trips through SQLite.
3. `@"parse-count" of a no-op turn is zero` — a turn that changes nothing parses nothing.
4. Existing protocol-shape golden tests (manifest rendering, `unmapped_hunks`, fidelity) pass
   unchanged.