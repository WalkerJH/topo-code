# Roadmap

This document tracks the remaining work for `topos` and **Topo Code**.

## 1. Harness Validation & Desktop Packaging

- **Empirical agent benchmarks:** Run and record A/B evaluations comparing `topos-agent` / **Topo Code** session token usage, cost, and latency against baseline agent runs.
- **Cross-platform Tauri v2 packaging:** Finalize native desktop release builds for Linux, macOS, and Windows.

## 2. Cold-Start Context: Cached Index-Time Semantics

- **Vocabulary bridging at 0ms prompt-time latency:** When a user prompt uses product/UI language rather than code identifiers (e.g., *"the sidebar flickers when switching chats"* → `AgentPane`, `load_session`), cache concise 1-line module/package purpose summaries in SQLite (`index_store.rs`, invalidated by file hash) at index time.
- Match task query tokens against both symbol names and cached summaries inside `RepoIndex::prime` without adding any pre-flight LLM call on the turn-1 hot path.

## 3. 12-Language Coverage & Core Accuracy

Expand `topos-core` beyond TypeScript/TSX, Rust, and JavaScript/JSX (harden `.mjs` and barrel re-exports) to the remaining 9 v1 target languages:

1. **Python** (`.py`)
2. **Go** (`.go`)
3. **Java** (`.java`)
4. **Kotlin** (`.kt`, `.kts`)
5. **C** (`.c`, `.h`)
6. **C++** (`.cpp`, `.cc`, `.cxx`, `.hpp`, `.hh`)
7. **PHP** (`.php`)
8. **Swift** (`.swift`)
9. **Ruby** (`.rb`)

### Per-Language Implementation
- **Declarative query packs (`crates/topos-core/queries/<lang>/`):**
  - `symbols.scm` — declarations mapped to `NodeKind` + `subkind` (`struct`, `interface`, `trait`, `protocol`, `enum`, `class`, `method`, `function`, `macro`, `module`, `variable`).
  - `imports.scm` — module/package/header imports (`import`, `from ... import`, `#include`, `use`, `require`, `require_relative`).
  - `calls.scm` — function calls, method calls, and scoped/static calls (preserving qualifiers).
- **Language-specific adapter hooks (`crates/topos-core/src/lang/`):**
  Keep diffing, matching, and clustering language-agnostic while isolating language rules:
  - **Visibility mapping:** Go exported vs. package-private; Python/Ruby `_`/`__` conventions and Ruby `private`/`protected` sections; Java/Kotlin/Swift/PHP/C++ access modifiers; C `static` vs. header declarations.
  - **Owner linking (`member_of`):** Go receiver methods, Swift `extension`, Kotlin extension functions, C++ out-of-line definitions (`Foo::bar()`).
  - **Import & barrel resolution:** Grouped imports (Python, JS/TS, Go, Java/Kotlin/PHP), TypeScript `.js` ESM import specifiers, barrel re-exports (`index.ts`), and top-level test blocks.
  - **Cosmetic normalization & wrapper node kinds:** Language-aware ignorable punctuation and wrapper blocks (`with_statement` in Python, `defer`/`select` in Go, `do_statement` in Swift, `begin`/`rescue` in Ruby, `try_with_resources_statement` in Java).
- **Golden test suite (`crates/topos-core/tests/`):** Verify symbol/visibility extraction, wrapper detection (`EditOp::Wrapped`), full rewrite fallback (`EditOp::BodyRewritten`), cosmetic-only collapsing (`EditOp::CosmeticOnly`), and import/qualifier-scoped unchanged caller enrichment with strict conservation of diff.

## 4. Progressive Semantic Fidelity (SCIP Adapters)

Upgrade `SystemDelta` `fidelity` from `syntax` to `semantic` incrementally without changing the protocol:

- Define a `SemanticEnricher` trait in `topos-core` that upgrades `EdgeDelta.resolution` from `Approximate` → `Exact` and adds compiler-resolved edges:
  - Resolved method dispatch (`account.save()` → exact `BillingAccount.save`).
  - Re-exports, barrel files, and path aliases (`@/utils`).
  - Type-propagation blast radius (`EdgeKind::ReferencesType`, `EdgeKind::Implements`).
- Start with **SCIP** index ingestion (`scip-typescript`, `rust-analyzer scip`, `scip-python`, `scip-go`) so compiler-grade resolution works without keeping multiple live IDE servers running.
- Persist SCIP document occurrences (definitions and references with source ranges) in the repo index/store and expose a position-based query API (`file + line/column` → definitions/references) shared by delta enrichment and Topo Code navigation.
- Gracefully degrade back to Tree-sitter `syntax` fidelity on WIP/uncompilable branches so agent feedback and UI review are never blocked by compile errors.

## 5. Code Editing & Navigation View

Add a code editing view to **Topo Code**, opened in place of the diff viewer, allowing users to make manual edits and explore the codebase independently of AI agents as needed.

- **Main-panel views & navigation:** Add a `Changes` / `Code` switch in the main panel. Remove the `NeighborhoodDrawer` overlay and route its jump/inspect actions into the Code view instead; keep caller/callee and reference browsing available from SCIP-backed semantic data.
- **File picker & tabs:** Nested file tree on the left respecting `.gitignore` / `.topoignore` with lazy loading or response caps for large repos; multiple open files in tabs with dirty indicators, per-tab cursor/undo/scroll state, save shortcuts, and close confirmation.
- **Editor surface:** Integrate a CodeMirror-based editor with syntax highlighting for supported languages, plain-text fallback for unindexed files, binary/large-file guards, and read-only handling where editing is unsafe.
- **File I/O & conflict safety:** Add repo file-tree, full-file read, and save endpoints to `topos-server` (shared by browser and Tauri) with atomic writes, repo-containment checks, size/binary validation, and optimistic concurrency (hash/mtime) so external or agent edits prompt reload/keep-mine instead of silently clobbering open buffers.
- **SCIP-backed goto definition & references:** Resolve the token under the cursor in the live buffer against the latest SCIP occurrence snapshot to jump to exact definitions and inspect references; degrade gracefully while reindexing or for languages without semantic coverage. Keep live unsaved-buffer LSP resolution as an optional later upgrade.
- **Clickable AI code links:** Make paths in agent tool cards and `path:line` / `path:line-line` references in assistant markdown open the target file in a Code tab at the relevant span; resolve symbol mentions through SCIP when unambiguous.
- **Index freshness:** Trigger debounced incremental reindexing of `RepoIndex` and SCIP data on manual saves and agent edits so delta review and semantic navigation stay in sync.

## 6. Ecosystem & Post-v1 Extensions

- **Anti-duplication / Similarity Radar:** Optional embedding-based `similar_to` edges (explicitly tagged with provenance/confidence) surfacing conceptually overlapping existing symbols when new functions are added.
- **Non-code & Cross-boundary Glue:** First-class adapters for SQL migrations, CSS style definitions, OpenAPI/Protobuf/GraphQL schemas, and Terraform/YAML configs.
