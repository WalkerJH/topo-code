# Roadmap

This document tracks the upcoming work planned for **Topo Code**, aligning the technical roadmap with the product and interaction direction in [`docs/design/INTERACTION_MODEL.md`](./design/INTERACTION_MODEL.md) and [`docs/design/UI_DESIGN.md`](./design/UI_DESIGN.md).

## 1. 11-Language Coverage & Core Accuracy *(Parallel Backend Track)*

Expand `code-analysis` with **8 additional languages** (11 total alongside existing Rust, Go, and TypeScript):

1. **JavaScript/JSX** (`.js`, `.jsx`, `.mjs`, `.cjs`)
2. **Python** (`.py`)
3. **Java** (`.java`)
4. **Kotlin** (`.kt`, `.kts`)
5. **C** (`.c`, `.h`)
6. **C++** (`.cpp`, `.cc`, `.cxx`, `.hpp`, `.hh`)
7. **C#** (`.cs`)
8. **Ruby** (`.rb`)

### Per-Language Implementation
- **Declarative query packs (`crates/code-analysis/queries/<lang>/`):**
  - `symbols.scm` - declarations mapped to `NodeKind` + `subkind` (`struct`, `interface`, `trait`, `protocol`, `enum`, `class`, `method`, `function`, `macro`, `module`, `variable`).
  - `imports.scm` - module/package/header imports (`import`, `from ... import`, `#include`, `use`, `require`, `require_relative`).
  - `calls.scm` - function calls, method calls, and scoped/static calls (preserving qualifiers).
- **Language-specific adapter hooks (`crates/code-analysis/src/lang/`):**
  Keep diffing, matching, and grouping language-agnostic while isolating language rules:
  - **Visibility mapping:** Go exported vs. package-private; Python/Ruby `_`/`__` conventions and Ruby `private`/`protected` sections; Java/Kotlin/C#/C++ access modifiers; C `static` vs. header declarations.
  - **Owner linking (`member_of`):** Go receiver methods, Kotlin extension functions, C++ out-of-line definitions (`Foo::bar()`).
  - **Import extraction & conservative fallback resolution:** Extract imports sufficiently for file signals and syntax scoping. Do not build deep per-language grouped-import, barrel/re-export, path-alias, or dispatch-resolution heuristics ahead of LSP; keep syntax resolution minimal and shared, marked `Approximate`, and let persistent LSP sessions upgrade it to `Exact` where available.
  - **Cosmetic normalization & wrapper node kinds:** Language-aware ignorable punctuation and wrapper blocks (`with_statement` in Python, `defer`/`select` in Go, `begin`/`rescue` in Ruby, `try_with_resources_statement` in Java).
- **Golden test suite (`crates/code-analysis/tests/`):** Verify symbol/visibility extraction, wrapper detection (`EditOp::Wrapped`), full rewrite fallback (`EditOp::BodyRewritten`), cosmetic-only collapsing (`EditOp::CosmeticOnly`), and fallback caller enrichment with strict conservation of diff. Exact semantic resolution is tested through the LSP adapters in section 5.

## 2. Reftable & Ref-Metadata Parity *(Parallel Backend Track)*

- **Reftable HEAD resolution without `git`:** replace the `git rev-parse`/`symbolic-ref` fallback in `read_head_identity` with direct reftable table parsing (or a vendored reader) so request-boundary checks stop spawning a subprocess. Watch out for reftable write patterns (table appends, `tables.list` rewrite, compaction) and confirm the watcher stays in sync under `git gc` / `git repack` compaction.
- **Reftable watcher follow-up:** The `reftable/` metadata watcher, request-boundary HEAD fingerprint check, and removal of the UI Refresh button are implemented and covered by server tests for branch switches and commits. Remaining: verify end-to-end that a reftable branch switch updates the delta pane without interaction (especially in the desktop app), and consider a periodic/focus refetch as a belt-and-braces safety net for missed watcher events on exotic platforms.

## 3. Future Interaction Explorations *(Post-v1 / Deferred)*

Intentionally excluded from the current [Interaction Model](./design/INTERACTION_MODEL.md) until real usage traces show what earns its complexity:

- **Evidence-based cross-Task context sharing:** Pull-based `task_read`/`task_search` tools over SQLite/FTS5, explicit `@` task references, or Seed Packets / topology-matched task injection.
- **Change Group provenance tags & `Verify` latches:** Attaching Task provenance and fold-on-verify latches once hunk-level attribution is reliable across multi-agent and manual edits.
- **Tucked margin markers & richer Task lifecycle:** Folding Pinned Tasks to quiet `◎` margin markers or adding other `active`/`tucked` lifecycle states once real usage shows multiple open plates need it.
- **Targeting & quoting inside Tasks:** Highlighting text inside an AI Task to quote-reply or fork a branched Task.
- **Concurrent read-only forks:** Parallel side-queries branching from a cached Task session prefix without blocking an in-flight turn.
- **Agent-placed secondary tasks (`flag_seam`):** Signal-red warning pins dropped onto unanchored files or symbols noticed during a run.
- **Multi-pin chaining (`Shift + Click` → `① ② ③`):** Tying multiple cross-file coordinates into one relational Task.
- **Annotated screenshot markup:** Drawing boxes/callouts directly on captured desktop/web UI renders.
- **Push-to-talk voice + cursor targeting:** Speaking while pointing to bypass typing.

## 4. Ecosystem Extensions *(Post-v1 / Deferred)*

- **Anti-duplication / Similarity Radar:** Optional embedding-based `similar_to` edges (explicitly tagged with provenance/confidence) surfacing conceptually overlapping existing symbols when new functions are added.
- **Non-code & Cross-boundary Glue:** First-class adapters for SQL migrations, CSS style definitions, OpenAPI/Protobuf/GraphQL schemas, and Terraform/YAML configs.
