# Roadmap

This document tracks the upcoming work planned for **Topo Code**.

## `1`. Progressive Semantic Fidelity (SCIP Foundation)

Establish the shared semantic-resolution layer before expanding language coverage, so per-language resolution logic is not built twice. Upgrade the codebase index from `syntax` to `semantic` fidelity incrementally—feeding agent tools, Code view navigation, and `SystemDelta` `fidelity` alike:

- Define a shared `SemanticEnricher` trait in `change-analysis` that upgrades `EdgeDelta.resolution` from `Approximate` → `Exact` and adds compiler-resolved edges:
  - Resolved method dispatch (`account.save()` → exact `BillingAccount.save`).
  - Re-exports, barrel files, and path aliases (`@/utils`).
  - Type-propagation blast radius (`EdgeKind::ReferencesType`, `EdgeKind::Implements`).
  - Consume the resolver from both changed-file edge construction (`engine`) and unchanged-caller enrichment (`enrich`), so both paths agree and do not emit duplicate or conflicting approximate/exact edges.
- Start with a vertical slice for TypeScript/TSX, Rust, and Go via **SCIP** index ingestion (`scip-typescript`, `rust-analyzer scip`, `scip-go`) so compiler-grade resolution works without keeping multiple live IDE servers running. This validates the three distribution patterns (managed npm package, system toolchain binary, and standalone downloaded binary) before adding adapters for remaining languages (`scip-python`, `scip-java` for Java/Kotlin, `scip-clang` for C/C++, `scip-dotnet`, `scip-ruby`).
- **Language Pack distribution & UX:**
  - Keep Tree-sitter grammars, query packs, and editor syntax highlighting **built-in** so structural analysis works out of the box with zero setup. Package each SCIP indexer, its invocation adapter, and its prerequisite health checks (e.g., `cargo`, `go`, `node`, `jdk`, or `compile_commands.json`, with optional reuse of system binaries from `$PATH`) as an optional **Language Pack** managed in Topo Code's data directory.
  - Ship with **no language packs installed** by default. Prompt the user on first launch to pick the languages they work in, and provide a **Settings → Language Packs** view to install, remove, and inspect pack status (`Ready`, `Missing prerequisite`, or indexing diagnostics). Optionally show a non-intrusive banner when opening a repo whose primary language lacks an installed pack.
- Persist SCIP document occurrences (definitions and references with source ranges) and symbol metadata in the repo index/store, keyed by snapshot/commit with per-document content hashes for staleness. Map SCIP monikers to canonical Topo Code node IDs via definition file/range/name, and filter external/stdlib/dependency symbols. Expose a position-based query API (`file + line/column` → definitions/references) shared by delta enrichment and Topo Code navigation; resolve deltas against both base and head snapshots.
- Keep semantic indexes fresh in the background after agent edits; use SCIP results only when the indexed document hash/ranges match and degrade back to Tree-sitter `syntax` fidelity (`Approximate` edges) on WIP/uncompilable branches, stale snapshots, missing build prerequisites, or uninstalled/unsupported language packs so agent feedback and UI review are never blocked. Surface a non-blocking fidelity indicator (`Syntax-only` vs. `Semantic`, plus indexer logs on failure) instead of erroring, and keep the syntax resolver as the permanent fallback.
- Add SCIP golden tests covering moniker-to-node mapping, exact-edge resolution, base/head snapshot changes, stale-snapshot degradation, and position queries while preserving conservation of diff.

## 2. 11-Language Coverage & Core Accuracy

Expand `code-analysis` beyond TypeScript/TSX, Rust, and JavaScript/JSX (harden `.mjs` and barrel re-exports) to the remaining 8 v1 target languages:

1. **Python** (`.py`)
2. **Go** (`.go`)
3. **Java** (`.java`)
4. **Kotlin** (`.kt`, `.kts`)
5. **C** (`.c`, `.h`)
6. **C++** (`.cpp`, `.cc`, `.cxx`, `.hpp`, `.hh`)
7. **C#** (`.cs`)
8. **Ruby** (`.rb`)

Language coverage is **not blocked on SCIP indexer availability**. Tree-sitter query packs and CodeMirror syntax highlighting ship **built-in** for each language to provide the structural syntax tier required for diffing, review, and graceful degradation; resolution-heavy behavior is intentionally kept shallow until backed by an opt-in SCIP Language Pack.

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
- **SCIP-backed goto definition & references:** Resolve the token under the cursor in the live buffer against the latest SCIP occurrence snapshot to jump to exact definitions and inspect references; degrade gracefully while reindexing, on missing prerequisites, or when a language's Language Pack is uninstalled/unsupported (fall back to local/approximate navigation or show a lightweight inline prompt to install in Settings rather than erroring). Keep live unsaved-buffer LSP resolution as an optional later upgrade.
- **Clickable AI code links:** Make paths in agent tool cards and `path:line` / `path:line-line` references in assistant markdown open the target file in a Code tab at the relevant span; resolve symbol mentions through SCIP when unambiguous.

## 4. Ecosystem & Post-v1 Extensions

- **Anti-duplication / Similarity Radar:** Optional embedding-based `similar_to` edges (explicitly tagged with provenance/confidence) surfacing conceptually overlapping existing symbols when new functions are added.
- **Non-code & Cross-boundary Glue:** First-class adapters for SQL migrations, CSS style definitions, OpenAPI/Protobuf/GraphQL schemas, and Terraform/YAML configs.

## 5. Reftable & Ref-Metadata Parity

- **Reftable HEAD resolution without `git`:** replace the `git rev-parse`/`symbolic-ref` fallback in `read_head_identity` with direct reftable table parsing (or a vendored reader) so request-boundary checks stop spawning a subprocess. Watch out for reftable write patterns (table appends, `tables.list` rewrite, compaction) and confirm the watcher stays in sync under `git gc` / `git repack` compaction.
- **Refresh button removal follow-up:** the UI Refresh button was removed now that the reftable watcher covers HEAD changes; verify end-to-end (reftable branch switch updates the delta pane without interaction) and consider a periodic/focus refetch as a belt-and-braces safety net for missed watcher events on exotic platforms.
