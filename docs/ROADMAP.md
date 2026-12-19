# Roadmap

This document tracks the upcoming work planned for **Topo Code**.

## 1. Progressive Semantic Fidelity — Remaining SCIP Work

The shared `SemanticEnricher`, SCIP ingestion and snapshot persistence, position queries, exact-edge enrichment, stale-snapshot degradation, and optional Language Pack distribution/UX are implemented for TypeScript/TSX and Rust. Remaining:

- **Finish the Go vertical slice:** The Go Language Pack and `scip-go` invocation/download path exist, but `code-analysis` does not parse Go yet (`LanguageId`, Tree-sitter query pack, adapter, visibility and owner rules). Add Go structural support so SCIP monikers map to canonical Topo Code node IDs and exact edges/`fidelity` work end-to-end. This depends on the Go coverage in section 2.
- **Add end-to-end SCIP golden tests:** Current unit and integration tests use synthetic encoded fixtures. Add checked-in `.scip` fixtures or golden tests produced by the real `scip-typescript`, `rust-analyzer scip`, and `scip-go` indexers covering moniker-to-node mapping, exact-edge resolution, base/head snapshot changes, stale-snapshot degradation, position queries, and conservation of diff, including the three Language Pack distribution patterns (managed npm package, system toolchain binary, standalone downloaded binary).

## 2. 11-Language Coverage & Core Accuracy

Current built-in structural support covers TypeScript/TSX and Rust. Expand `code-analysis` to the rest of the v1 target set:

1. **JavaScript/JSX** (`.js`, `.jsx`, `.mjs`, `.cjs`) — currently only partially handled by the TypeScript adapter's import/call heuristics; make it first-class in indexing, harden `.mjs`, and cover barrel re-exports conservatively.
2. **Python** (`.py`)
3. **Go** (`.go`)
4. **Java** (`.java`)
5. **Kotlin** (`.kt`, `.kts`)
6. **C** (`.c`, `.h`)
7. **C++** (`.cpp`, `.cc`, `.cxx`, `.hpp`, `.hh`)
8. **C#** (`.cs`)
9. **Ruby** (`.rb`)

Language coverage is **not blocked on SCIP indexer availability**. Tree-sitter query packs and editor syntax highlighting ship **built-in** for each language to provide the structural syntax tier required for diffing, review, and graceful degradation; resolution-heavy behavior is intentionally kept shallow until backed by an opt-in SCIP Language Pack.

### Per-Language Implementation
- **Declarative query packs (`crates/code-analysis/queries/<lang>/`):**
  - `symbols.scm` — declarations mapped to `NodeKind` + `subkind` (`struct`, `interface`, `trait`, `protocol`, `enum`, `class`, `method`, `function`, `macro`, `module`, `variable`).
  - `imports.scm` — module/package/header imports (`import`, `from ... import`, `#include`, `use`, `require`, `require_relative`).
  - `calls.scm` — function calls, method calls, and scoped/static calls (preserving qualifiers).
- **Language-specific adapter hooks (`crates/code-analysis/src/lang/`):**
  Keep diffing, matching, and clustering language-agnostic while isolating language rules:
  - **Visibility mapping:** Go exported vs. package-private; Python/Ruby `_`/`__` conventions and Ruby `private`/`protected` sections; Java/Kotlin/C#/C++ access modifiers; C `static` vs. header declarations.
  - **Owner linking (`member_of`):** Go receiver methods, Kotlin extension functions, C++ out-of-line definitions (`Foo::bar()`).
  - **Import extraction & conservative fallback resolution:** Extract imports sufficiently for file signals and syntax scoping. Do not build deep per-language grouped-import, barrel/re-export, path-alias, or dispatch-resolution heuristics ahead of SCIP; keep syntax resolution minimal and shared, marked `Approximate`, and let SCIP upgrade it to `Exact` where available.
  - **Cosmetic normalization & wrapper node kinds:** Language-aware ignorable punctuation and wrapper blocks (`with_statement` in Python, `defer`/`select` in Go, `begin`/`rescue` in Ruby, `try_with_resources_statement` in Java).
- **Golden test suite (`crates/code-analysis/tests/`):** Verify symbol/visibility extraction, wrapper detection (`EditOp::Wrapped`), full rewrite fallback (`EditOp::BodyRewritten`), cosmetic-only collapsing (`EditOp::CosmeticOnly`), and fallback caller enrichment with strict conservation of diff. Exact semantic resolution is tested through the SCIP adapters in section 1.

## 3. Code Editing & Navigation View

Add a code editing view to **Topo Code**, opened in place of the diff viewer, allowing users to make manual edits and explore the codebase independently of AI agents as needed.

- **Main-panel views & navigation:** Add a `Changes` / `Code` switch in the main panel. Remove the `NeighborhoodDrawer` overlay and route its jump/inspect actions into the Code view instead; keep caller/callee and reference browsing available from SCIP-backed semantic data.
- **File picker & tabs:** Nested file tree on the left respecting `.gitignore` with lazy loading or response caps for large repos; multiple open files in tabs with dirty indicators, per-tab cursor/undo/scroll state, save shortcuts, and close confirmation.
- **Editor surface:** Integrate a CodeMirror-based editor with syntax highlighting for supported languages, plain-text fallback for unindexed files, binary/large-file guards, and read-only handling where editing is unsafe.
- **File I/O & conflict safety:** Add repo file-tree, full-file read, and save endpoints to `server` (shared by browser and Tauri) with atomic writes, repo-containment checks, size/binary validation, and optimistic concurrency (hash/mtime) so external or agent edits prompt reload/keep-mine instead of silently clobbering open buffers.
- **SCIP-backed goto definition & references:** Wire the existing `/api/semantic/position` backend into the editor so resolving the token under the cursor in the live buffer against the latest SCIP occurrence snapshot jumps to exact definitions and inspects references; degrade gracefully while reindexing, on missing prerequisites, or when a language's Language Pack is uninstalled/unsupported (fall back to local/approximate navigation or show a lightweight inline prompt to install in Settings rather than erroring). Keep live unsaved-buffer LSP resolution as an optional later upgrade.
- **Clickable AI code links:** Make paths in agent tool cards and `path:line` / `path:line-line` references in assistant markdown open the target file in a Code tab at the relevant span; resolve symbol mentions through SCIP when unambiguous.

## 4. Ecosystem & Post-v1 Extensions

- **Anti-duplication / Similarity Radar:** Optional embedding-based `similar_to` edges (explicitly tagged with provenance/confidence) surfacing conceptually overlapping existing symbols when new functions are added.
- **Non-code & Cross-boundary Glue:** First-class adapters for SQL migrations, CSS style definitions, OpenAPI/Protobuf/GraphQL schemas, and Terraform/YAML configs.

## 5. Reftable & Ref-Metadata Parity

- **Reftable HEAD resolution without `git`:** replace the `git rev-parse`/`symbolic-ref` fallback in `read_head_identity` with direct reftable table parsing (or a vendored reader) so request-boundary checks stop spawning a subprocess. Watch out for reftable write patterns (table appends, `tables.list` rewrite, compaction) and confirm the watcher stays in sync under `git gc` / `git repack` compaction.
- **Reftable watcher follow-up:** The `reftable/` metadata watcher, request-boundary HEAD fingerprint check, and removal of the UI Refresh button are implemented and covered by server tests for branch switches and commits. Remaining: verify end-to-end that a reftable branch switch updates the delta pane without interaction (especially in the desktop app), and consider a periodic/focus refetch as a belt-and-braces safety net for missed watcher events on exotic platforms.
