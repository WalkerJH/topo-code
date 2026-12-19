# Plan: Migrating Semantic Analysis from Batch SCIP to Persistent LSP

## Goal & Motivation

Topo Code prioritizes **accurate, up-to-date tool results over cold-open caching** (see `docs/PRINCIPLES.md`: speed, quality, and cost efficiency for AI agents).

Batch SCIP indexers (`scip-typescript`, `rust-analyzer scip`, `scip-go`) are whole-target compilers. In the current pipeline:
- Every file edit triggers `spawn_semantic_index` (`crates/server/src/lib.rs`), which re-runs a CLI indexer over the entire enclosing workspace target (a single target for most Cargo workspaces or TS monorepos with a root `tsconfig.json`).
- Dirty worktrees without a cached `commit:<oid>` snapshot spawn a detached `git worktree` and run a second full-repo index inline.
- Edits arriving while `semantic.phase == "indexing"` are dropped silently.
- Every merge deletes and re-inserts all `scip_documents` rows for `"worktree"` (`crates/analysis-cache/src/index_store.rs`) and remaps the entire `MappedScipSnapshot` (`crates/analysis-cache/src/cache.rs`).

Switching to **persistent LSP servers** backed by **always-on tree-sitter fallback** aligns semantic cost with the size of the *change/query* rather than the size of the *repo*.

---

## Scope & Consumer Mapping

Topo Code has only four semantic consumers today:

| Consumer | Current Location | Target Backend | Notes |
| :--- | :--- | :--- | :--- |
| **Position lookup** (`goto def` / `references`) | `/api/semantic/position` (`crates/server/src/lib.rs`) | **LSP** | Maps directly to `textDocument/definition`, `textDocument/references`, `hover`. Supports dirty/unsaved buffers. |
| **Search hit annotation** | `crates/agent/src/tools/search.rs` | **LSP** (bounded) | Annotate only the returned hits, not the whole repo; fall back to tree-sitter if LSP is cold/busy. |
| **Change review & caller enrichment** (`review_changes`, UI) | `crates/change-analysis/src/semantic.rs`, `crates/change-analysis/src/enrich.rs` | **LSP** for `head` + **tree-sitter** for `Removed` / fallback | Query `references` / `callHierarchy` only for `changed_ids` in the delta; feed into existing `SemanticEnricher` / `apply_semantic_resolution`. Add live diagnostics. |
| **Repo outline** (global ref counts & ranking) | `crates/agent/src/tools/repo.rs`, `crates/code-analysis/src/explore.rs` | **Tree-sitter only** | Global ref counts across an entire repo are not a good LSP workload and don't need compiler precision. |

---

## Target Architecture

### 1. LSP Manager & Language Pack Integration
Reuse the existing Language Pack model (`crates/analysis-cache/src/language_packs.rs`) and target discovery (`crates/code-analysis/src/workspace.rs` — `discover_index_targets`), replacing batch indexer invocation with long-lived LSP sessions:

- **Per-target session key:** `(repo_root, target_root, pack_id)`.
- **Initial language servers & installation:**
  - `rust` → `rust-analyzer` (system toolchain binary on `PATH`, already verified via `--version` to skip empty rustup proxy shims).
  - `typescript` → `typescript-language-server` + `typescript` (managed npm pack installed via `npm install --prefix`, preferring a repo's local `node_modules/typescript` when present).
  - `go` → `gopls` (reuse `gopls` on `PATH` if present, otherwise `GOBIN=<pack_dir> go install golang.org/x/tools/gopls@latest`; **note:** `tree-sitter-go` is not yet in the workspace and is deferred to a follow-up — until it lands, Go has no tree-sitter fallback or canonical symbol-span mapping).
  - No backwards-compatibility migration shim is needed for old `scip-*` entries in `state.json`.
- **Lifecycle management:**
  - Lazy start on first semantic need (repo open with ready pack, or first semantic query).
  - Track server state (`stopped`, `starting`, `indexing`, `ready`, `error`) using LSP `$/progress` notifications.
  - Idle TTL shutdown to bound RAM across multiple repos.
  - Crash recovery with exponential backoff and clean shutdown on repo switch/app exit.
  - Reload/restart workspace when ecosystem manifests change (`Cargo.toml`, `Cargo.lock`, `package.json`, `tsconfig.json`, `go.mod`).
- **File synchronization:**
  - Drive `textDocument/didOpen`, `didChange`, `didSave`, `didClose` from the existing file watcher in `crates/server/src/lib.rs` (debounced, coalesced per path—never dropping updates while busy).
  - Maintain a thin adapter per pack to normalize protocol quirks (UTF-16 vs UTF-8 position encodings, `callHierarchy` availability, `references` behavior, progress payloads).

### 2. Concurrency & Lock Ownership (Snapshot → Query → Apply)
Never hold `Mutex<RepoIndexCache>` across any LSP RPC or `.await`:
- **Ownership:** Hold `Arc<LspManager>` in `AppState` (`crates/server/src/lib.rs`) and pass it into `ToolContext` (`crates/agent/src/tools/mod.rs`) as `lsp: Option<&Arc<LspManager>>` (optional so CLI/tests keep working without LSP).
- **3-step flow:**
  1. **Snapshot (short sync lock):** Copy out only the small query inputs from `index_cache` (bounded hit positions for `grep`, or `changed_ids` and declaration positions from the tree-sitter `SystemDelta` for `review_changes` / UI), then drop the mutex immediately.
  2. **Query (no lock, async):** Query `LspManager` outside the lock. Make `tool_grep` and `tool_review_changes` `async fn` (matching `execute_tool_with_context`).
  3. **Apply (pure in-memory data):** Merge the owned `SemanticResolution` directly via `apply_semantic_resolution`. Decouple `EnrichmentCache::apply` (`crates/change-analysis/src/enrich.rs`) and `compute_delta_with_index_and_semantic` (`crates/change-analysis/src/incremental.rs`) from synchronous `SemanticEnricher::resolve` so they accept a pre-resolved `Option<&SemanticResolution>` instead of calling into LSP while holding the lock.

### 3. Freshness & Fallback Contract
Keep every tool and UI view **non-blocking**:
- **Never block on server warmup or indexing.** If LSP is cold, missing, or times out, immediately serve the latest tree-sitter output from disk.
  - `grep`: non-blocking if LSP is not `ready`; short timeout (e.g., 100–200ms) when `ready`.
  - `review_changes`: non-blocking if LSP is not `ready`; short timeout (e.g., 200–300ms) when `ready`.
  - UI: return the tree-sitter delta immediately, enrich in a spawned background task, and emit `delta_updated` when ready.
- **Explicit fidelity & readiness status:** Keep `delta.fidelity` binary (`Syntax` / `Semantic`), where `Semantic` means LSP-backed for live `head` edges and diagnostics (with a note that `Removed` edges are approximate). Report LSP server readiness (`stopped`, `starting`, `indexing`, `ready`, `error`) separately via `/api/semantic/status`, and emit diagnostic notes (e.g., `(unannotated: LSP warming up)`) in tool output consistent with `crates/agent/src/tools/search.rs`.
- **Drop historical snapshot lookups:** Remove the `snapshot=base` / `snapshot=HEAD` parameter handling from `/api/semantic/position` (`crates/server/src/lib.rs`) and `fetchSemanticPosition` (`apps/topo-code/src/client.ts`); point queries operate strictly on the live workspace.
- **No stale snapshots:** Because LSP is notified on every edit, once a server is warm, queries reflect the latest code automatically.

### 4. Change Review & `review_changes` Integration
Keep `change-analysis` fast and synchronous:
1. Compute the tree-sitter `SystemDelta` immediately for both UI and agents.
2. Extract the small set of `changed_ids` and their declaration positions `(file, line, col)` from the delta (and drop the `index_cache` lock).
3. Query the warm LSP manager for those symbols:
   - **Blast radius (`UnchangedImpacted`):** `textDocument/references` and/or `callHierarchy/incomingCalls`. Map hit locations back to canonical `sym:<file>:<qualified>` node IDs using existing tree-sitter symbol spans.
   - **Outgoing edges:** `callHierarchy/outgoingCalls` (or `textDocument/definition` on call/type sites inside changed bodies).
   - **Live diagnostics:** Collect `textDocument/publishDiagnostics` across the active target/workspace (not only changed files) and surface errors in `review_changes` output and the review UI—catching broken call sites in unchanged files after renames/deletes that `references` alone would miss.
     - `rust-analyzer` and `gopls` emit workspace diagnostics for unchanged files automatically.
     - Because `typescript-language-server` typically only pushes diagnostics for open files, pair it with tree-sitter's `before` knowledge: use `EnrichmentCache` to find unchanged candidate caller files referencing the old (renamed/deleted) symbol name, temporarily `didOpen` those files to collect their `publishDiagnostics`, and `didClose` them afterward when idle.
4. **Classifying `Added` vs. `UnchangedImpacted` and `EdgeKind` without `base`:**
   - **Let tree-sitter own change classification:** If a caller's file is *not* in the changed files list, the edge is always `UnchangedImpacted`. If it *is* in the changed files list, preserve tree-sitter's base-vs-head `EdgeChange` (for edges tree-sitter missed, default to `Added` if the `from` node changed, else `UnchangedImpacted`). Update `apply_semantic_resolution_to_edges` so upgrading an edge to `Resolution::Exact` preserves tree-sitter's `EdgeChange` instead of unconditionally overwriting it.
   - **Let tree-sitter own `EdgeKind`:** Use `callHierarchy` for `Calls` where supported. For `textDocument/references` hits not already matched to a tree-sitter edge, inspect the AST node at `(file, line, col)` in the already-parsed tree to classify `Calls`, `ReferencesType`, `Implements`, or `Imports`.
5. Feed the resolved `SemanticResolution` into `apply_semantic_resolution` (`crates/change-analysis/src/semantic.rs`) so `Approximate` edges upgrade cleanly to `Exact` without duplicates.
6. **UI updates:** Run LSP enrichment asynchronously in the background and emit the existing `delta_updated` event when results or diagnostics arrive.
7. **`review_changes` tool:** Wait briefly (e.g., 200–300ms) if LSP is `ready`; otherwise return the tree-sitter delta immediately with a fidelity note.

**Handling `Removed` edges & broken callers after rename/delete:**
- Do **not** spawn a second LSP process on a detached `HEAD` worktree, and do not add a `commit:<oid>` edge cache.
- Keep `Removed` edges purely tree-sitter-based (before/after AST diff inside changed files, marked `Approximate`).
- For renamed or deleted symbols, LSP `references` on the live `head` state cannot find old call sites because the link is already broken. Instead, pair tree-sitter's `before` symbol names with target-wide `textDocument/publishDiagnostics`:
  - `EnrichmentCache` surfaces unchanged candidate caller files referencing the old name (marked `Approximate`).
  - For servers that only diagnose open files (e.g., `typescript-language-server`), temporarily `didOpen` those candidate caller files so their compiler errors appear in `publishDiagnostics`, then `didClose` them when idle.
  - Compiler errors in unchanged caller files are surfaced in `review_changes` and the review UI alongside the approximate edges.

### 5. Minimal Caching Strategy
Replace heavyweight SCIP snapshot persistence with lightweight, targeted caches:
- **Per-changed-file semantic result cache:** In-memory cache keyed by `(rel_path, content_hash, pack_id)` holding resolved edges and diagnostics for recently queried files/deltas so reopening the same diff is instant.
- **LSP's own disk cache:** Let `rust-analyzer`, `gopls`, etc. manage their native incremental caches rather than duplicating them in SQLite.
- **Clean up SCIP tables on removal:** Once LSP replaces SCIP, remove `scip_snapshots` / `scip_documents` tables and temp `tmp/scip` / `tmp/semantic-worktrees` directories from `crates/analysis-cache/src/index_store.rs` and `crates/server/src/lib.rs`.

---

## Phased Rollout

### Phase 1: Core LSP Client & Session Supervisor
- Introduce a focused LSP client (JSON-RPC over stdio with `Content-Length` framing) and `Arc<LspManager>` session manager, scoped per `(repo, target, pack_id)`.
- Own `Arc<LspManager>` in `AppState` (`crates/server/src/lib.rs`) and wire `lsp: Option<&Arc<LspManager>>` into `ToolContext` (`crates/agent/src/tools/mod.rs`).
- Wire `initialize`, `initialized`, `$/progress`, `didOpen`/`didChange`/`didSave`/`didClose`, `publishDiagnostics`, and clean shutdown.
- Add pack adapters for `rust-analyzer`, `typescript-language-server`, and `gopls` inside Language Packs (`crates/analysis-cache/src/language_packs.rs`). (Go tree-sitter fallback and symbol-span mapping remain deferred until `tree-sitter-go` is added.)
- Expose per-target LSP readiness/progress through `/api/semantic/status`, replacing the SCIP-era `SemanticStatusResponse` (`snapshot_keys`, `semantic`) directly in the server and `apps/topo-code/src/client.ts` (no backwards-compatibility shim needed).

### Phase 2: Point Queries & Search Annotation
- Switch `/api/semantic/position` from SCIP snapshot lookup to LSP `definition` / `references` / `hover` with immediate tree-sitter/empty fallback while warming up, and drop the `snapshot=base` / `snapshot=HEAD` parameter from `/api/semantic/position` and `apps/topo-code/src/client.ts`.
- Make `tool_grep` (`crates/agent/src/tools/search.rs`) `async fn` using the snapshot → query → apply flow to annotate bounded hit sets via LSP (non-blocking if not `ready`, short timeout when `ready`, fallback note).
- Remove SCIP usage from `repo_outline` (`crates/agent/src/tools/repo.rs`, `crates/code-analysis/src/explore.rs`) and rely solely on tree-sitter ranking.

### Phase 3: `review_changes` & Change Review UI
- Decouple `EnrichmentCache::apply` (`crates/change-analysis/src/enrich.rs`) and `compute_delta_with_index_and_semantic` (`crates/change-analysis/src/incremental.rs`) from synchronous `SemanticEnricher::resolve` so they accept a pre-resolved `Option<&SemanticResolution>` computed outside the `index_cache` lock.
- Update `apply_semantic_resolution_to_edges` (`crates/change-analysis/src/semantic.rs`) so upgrading an edge to `Resolution::Exact` preserves tree-sitter's `EdgeChange` (`Added` vs. `UnchangedImpacted`) and `EdgeKind`, using single-site AST inspection for newly discovered `textDocument/references` hits.
- Keep `Removed` edges purely tree-sitter-based (`Approximate`) and collect target-wide `publishDiagnostics` (not only changed files) in both `review_changes` output and the review UI. For servers that only diagnose open files (e.g., `typescript-language-server`), temporarily `didOpen` unchanged candidate caller files found via tree-sitter's `before` symbol names to pull their diagnostics, then `didClose` them when idle.
- Wire async background enrichment + `delta_updated` events for the UI, and make `tool_review_changes` `async fn` with non-blocking/bounded-timeout LSP enrichment.
- Add per-`(rel_path, content_hash)` in-memory caching for resolved delta edges.

### Phase 4: Remove SCIP Pipeline
- Remove `spawn_semantic_index`, detached `git worktree` base indexing, and SCIP CLI invocation from `crates/server/src/lib.rs` and `crates/analysis-cache/src/language_packs.rs`.
- Remove `scip_snapshots` / `scip_documents` persistence from `crates/analysis-cache/src/index_store.rs` and `crates/analysis-cache/src/cache.rs` (plus any orphaned temp dirs).
- Keep or archive `crates/code-analysis/src/scip.rs` only if needed for future optional batch export; otherwise delete it along with SCIP-specific tests.
- Update `docs/ROADMAP.md` to reflect the LSP-based architecture.

---

## Key Risks & Mitigations

| Risk | Mitigation |
| :--- | :--- |
| **High RAM usage** (especially `rust-analyzer`) | Lazy start per target, idle TTL shutdown, never run a second `HEAD` worktree server, respect opt-in Language Packs. |
| **Cold-start warmup latency** | Always return fast tree-sitter output immediately; stream `$/progress` status and push `delta_updated` once ready. |
| **Server crashes or hangs** | Request timeouts per RPC, automatic restart with backoff, degrade cleanly to tree-sitter on failure. |
| **Protocol differences across servers** | Isolate position encoding (UTF-16/UTF-8), `callHierarchy` fallback to `references`, and capability checks inside per-language adapters. |
| **Broken callers after rename/delete** | Collect target-wide `textDocument/publishDiagnostics` (not only changed files). For open-file-only servers like `typescript-language-server`, pair tree-sitter's `before` symbol names (`EnrichmentCache`) to temporarily `didOpen` unchanged candidate caller files and surface their compiler errors directly. |
| **Stale state on manifest/branch changes** | Watch `Cargo.toml`/`package.json`/`tsconfig.json`/`go.mod` and restart/reload the affected target session; clear per-file edge cache on content-hash change. |

---

## Verification Criteria

- **Single-file edit latency:** Editing a single file in a large workspace triggers only LSP notifications (no whole-repo CLI indexing) and updates diagnostics/references in milliseconds once warm.
- **No dropped edits:** Rapid bursts of edits coalesce cleanly and never leave the LSP document state out of sync with disk.
- **Non-blocking degradation:** With Language Packs uninstalled, missing prerequisites, or LSP still warming up, `/api/semantic/position`, `search`, `repo_outline`, `review_changes`, and the UI all respond immediately with tree-sitter output and clear fidelity metadata.
- **Edge parity on `review_changes`:** Exact `UnchangedImpacted` and outgoing edges upgrade `Approximate` edges without duplicates, and target-wide diagnostics (including tree-sitter-discovered unchanged candidate callers for open-file-only servers like TS) surface broken callers accurately.
- **Resource hygiene:** Idle servers shut down after TTL, no zombie child processes remain on exit, and no detached `git worktree` / `tmp/scip` artifacts are created.
