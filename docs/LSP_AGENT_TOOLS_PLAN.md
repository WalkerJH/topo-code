# Plan: Adapting LSP to Agent Tools (`read` & `grep`)

## Goal

LSP is built for specific, granular, cursor-level requests from an editor. Topo Code's agent tools need **fast, accurate, contextual feedback** without turning tool calls into slow serial RPC storms or adding new single-purpose LSP tools that don't match how people or agents work.

This plan adapts LSP to Topo Code's agent tools using a **minimal, scoped design**:
- **In scope:** `read` and `grep` (enriching the artifacts agents already look at).
- **Out of scope:**
  - No `edit` / `write` post-edit diagnostic feedback.
  - No `review_changes` LSP enrichment (keep it AST-only for now).
  - No new standalone LSP tools (`goto_definition`, `find_references`, `hover`) in `crates/agent/tools.json`.
  - No background fact-maintainer pre-computing semantic graphs on every edit.

The standard editor view (`docs/ROADMAP.md` §2) uses LSP natively, and the async diff-view UI (`Changes` pane) keeps `semantic_enrichment` with its own relaxed background budget.

---

## Core Model: Two Tiers

| Tier | Mechanism | Cost | Used by |
| :--- | :--- | :--- | :--- |
| **Tier 0: Push State** | Read already-in-memory `LspSession::diagnostics` | **0ms, 0 RPCs** | `read`, `grep` |
| **Tier 1: Surgical Pull** | Native `references` inversion on `Def` hits + bounded parallel `definition` fallback | **1–3 RPCs** (common case) | `grep` |

### Agent Tool Matrix

| Tool | LSP Adaptation | Notes |
| :--- | :--- | :--- |
| **`read`** | Stamp active diagnostics inline on visible lines + 1-line summary of out-of-slice errors | 0ms, 0 RPCs; silent when cold or clean |
| **`grep`** | Stamp active diagnostics on matching lines + `references` inversion on `Def` hits + bounded parallel `definition` fallback + explicit partial coverage | Strict latency budget; never silently truncates |
| **`edit` / `write`** | None | Out of scope |
| **`review_changes`** | None (AST-only) | Remove `semantic_enrichment` call from `crates/agent/src/tools/repo.rs` |
| **`repo_outline`** | None (AST-only) | Already tree-sitter-only |

---

## Detailed Changes

### 1. Read-Only Diagnostics Lookup on `LspManager`
- Add a lightweight helper (e.g., `diagnostics_for_file(repo, rel_path)`) backed by the existing in-memory `LspSession::diagnostics` map.
- Must be strictly non-blocking: no RPCs, no waiting, no lazy server startup triggered solely for a passive read.
- Return empty when no session is running or no diagnostics exist for the file.
- Default to **errors only** for inline annotations to avoid distracting agents with unrelated warnings.

### 2. Enrich `read` (`crates/agent/src/tools/read/mod.rs`)
- Thread `lsp: Option<&Arc<LspManager>>` from `crates/agent/src/tools/mod.rs` into the `read` tool.
- For lines inside the requested `offset..offset+limit` window that have active diagnostics, append a terse inline annotation (e.g., `^ error: expected &str, found String`).
- If the requested window hides diagnostics elsewhere in the same file, append a single summary line at the end, e.g.:
  `[2 more errors in file: L42, L118]`
- When the server is cold/stopped or the file has no diagnostics, output is completely unchanged.

### 3. Upgrade `grep` (`crates/agent/src/tools/search.rs`, `crates/analysis-cache/src/lsp/semantic.rs`)

Currently, `annotate_search_report` (`crates/analysis-cache/src/lsp/semantic.rs:1113–1220`) issues up to 64 **sequential** `textDocument/definition` RPCs inside a 150ms timeout (`crates/agent/src/tools/search.rs:654`).

Replace that with:
1. **Free inline diagnostics (Tier 0):**
   If a matching line has an active diagnostic in `LspSession::diagnostics`, annotate it directly in the search result (0ms, 0 RPCs).
2. **Invert resolution via `textDocument/references` on `Def` hits (Tier 1):**
   - Let tree-sitter bucket hits first into `Def`, `Import`, comment/string, and unresolved refs.
   - For each `Def` hit present in the search results (commonly 1–3), fire `textDocument/references` in parallel.
   - Intersect returned locations with unresolved hits:
     - Matching hit → `Exact` reference to that definition.
     - Non-matching hit → unrelated/shadowed symbol or unverified.
   - This turns 40+ point queries into 1–3 native LSP calls in the common case.
3. **Bounded parallel fallback (`textDocument/definition`):**
   - For unresolved hits that did not match any `Def` hit in the search results, run `textDocument/definition` queries with bounded concurrency (e.g., 4–8 in flight per session) instead of a sequential loop.
   - Use tree-sitter's declaration/identifier span rather than arbitrary byte offsets when querying LSP.
4. **Explicit partial coverage:**
   - Never silently drop hits past the deadline without saying so.
   - Report coverage in the summary line when the budget expires (e.g., `(18 exact, 6 unverified: LSP budget)`).
   - Keep existing clear fallback notes when LSP is cold or warming up (e.g., `(unannotated: LSP warming up)`).

### 4. Make `review_changes` AST-Only (`crates/agent/src/tools/repo.rs`)
- Remove the `lsp` parameter, `build_semantic_request` call, `semantic_enrichment` call, and `lsp_note` handling from `tool_review_changes` (and its caller in `crates/agent/src/tools/mod.rs`).
- Keep `semantic_enrichment` in `crates/analysis-cache/src/lsp/semantic.rs` dedicated to the async diff-view UI (`crates/server/src/lib.rs:1421`), which can then use a relaxed background timeout without affecting any agent tool.

---

## Companion Fixes (Supporting Correctness)

While touching `crates/analysis-cache/src/lsp/semantic.rs` for the changes above:
- **Use negotiated `position_encoding()`** in `map_position_result` (`semantic.rs:1305`), instead of hardcoded `let utf8 = false;`.
- **Use declaration-name identifier spans** instead of `text.find(&sym.name)` inside full symbol slices (`semantic.rs:439`), which can match comments or docstrings.
- **Avoid caching truncated results** in `semantic_enrichment` (`semantic.rs:1052–1081`) when the deadline expires, and avoid cloning repo-wide diagnostics into every per-file edge cache entry (`semantic.rs:1065`).

---

## Verification Criteria

- **`read`:**
  - Shows inline errors on visible lines when LSP has pushed diagnostics for that file.
  - Emits the compact out-of-slice summary when errors exist outside `offset..offset+limit`.
  - Produces identical output and adds no latency when LSP is stopped, cold, or the file has no errors.
- **`grep`:**
  - Stamps active diagnostics onto matching lines with zero extra RPCs.
  - Resolves common identifier searches (1–3 `Def` hits + many call sites) using `references` intersection rather than per-hit `definition` calls.
  - Falls back to bounded parallel `definition` calls when no `Def` hit is present.
  - Reports explicit partial coverage when the timeout expires.
- **`review_changes`:**
  - Returns pure tree-sitter AST delta output with zero LSP RPCs or waits.
- **No regressions to UI / Editor:**
  - `/api/semantic/position` and the async diff-view UI enrichment continue working independently.
