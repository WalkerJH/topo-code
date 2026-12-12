# M4 Plan — 12-Language Coverage, Semantic Fidelity & Extensions

## Goal
Expand `topos-core` from TypeScript/JS/Rust to all **12 v1 target languages**, add optional compiler-grade **SCIP semantic fidelity**, and validate accuracy directly inside the **Topo Code** agent harness built in M3.

## Pillar 1: 12-Language Coverage & Core Accuracy

### Target Languages (12)
1. **TypeScript / TSX** *(implemented)*
2. **Rust** *(implemented)*
3. **JavaScript / JSX** (`.js`, `.mjs`, `.cjs`, `.jsx`) *(implemented / harden `.mjs` & re-exports)*
4. **Python** (`.py`)
5. **Go** (`.go`)
6. **Java** (`.java`)
7. **Kotlin** (`.kt`, `.kts`)
8. **C** (`.c`, `.h`)
9. **C++** (`.cpp`, `.cc`, `.cxx`, `.hpp`, `.hh`)
10. **PHP** (`.php`)
11. **Swift** (`.swift`)
12. **Ruby** (`.rb`)

### Declarative Query Packs (`crates/topos-core/queries/<lang>/`)
For each remaining language, add:
- `symbols.scm` — capture declarations mapped to `NodeKind` + `subkind` (`struct`, `interface`, `trait`, `protocol`, `enum`, `class`, `method`, `function`, `macro`, `module`, `variable`).
- `imports.scm` — capture module/package/header imports (`import`, `from ... import`, `#include`, `use`, `require`, `require_relative`).
- `calls.scm` — capture function calls, method calls, and scoped/static calls (preserving qualifiers).

### Language-Specific Adapter Hooks (`crates/topos-core/src/lang/`)
Keep all diffing, matching, and clustering algorithms language-agnostic; isolate language differences behind per-language adapter rules:
- **Visibility mapping:**
  - Go: exported (uppercase first letter) vs. package-private.
  - Python / Ruby: `_` / `__` private conventions + Ruby `private`/`protected` sections.
  - Java / Kotlin / Swift / PHP / C++: explicit access modifiers (`public`, `internal`, `protected`, `private`, package-private).
  - C: `static` → `private`, non-static / header declarations → `public`.
- **Owner linking (`member_of`):**
  - Go receiver methods (`func (s *Server) Handle()`), Swift `extension Foo`, Kotlin extension functions (`fun Foo.bar()`), C++ out-of-line definitions (`Foo::bar()`).
- **Import & barrel resolution:**
  - Expand grouped imports (Python `from x import a, b`, JS/TS `import { a, b } from './x'`, Go grouped `import ( ... )`, Java/Kotlin/PHP package paths), TypeScript `.js` ESM import specifiers, barrel re-exports (`index.ts`), and top-level test blocks.
- **Cosmetic normalization & wrapper node kinds:**
  - Language-aware ignorable punctuation and wrapper blocks (`with_statement` in Python, `defer`/`select` in Go, `do_statement` in Swift, `begin`/`rescue` in Ruby, `try_with_resources_statement` in Java).

### Golden Test Suite (`crates/topos-core/tests/`)
For every language, verify:
1. Symbol & visibility extraction (including methods/extensions).
2. Wrapper detection (`EditOp::Wrapped` → `RecommendedView::Structural`).
3. Full rewrite fallback (`EditOp::BodyRewritten` → `RecommendedView::Replacement`).
4. Cosmetic-only collapsing (`EditOp::CosmeticOnly` → `ClusterCategory::Mechanical`).
5. Import/qualifier-scoped unchanged caller enrichment via `RepoIndex`, with strict **conservation of diff**.

## Pillar 2: Progressive Semantic Fidelity (SCIP Adapters)
Upgrade `fidelity` from `syntax` to `semantic` incrementally without changing the `SystemDelta` protocol:
- Define a `SemanticEnricher` trait in `topos-core` that upgrades `EdgeDelta.resolution` from `Approximate` → `Exact` and adds compiler-resolved edges:
  - Resolved method dispatch (`account.save()` → exact `BillingAccount.save`).
  - Re-exports, barrel files, and path aliases (`@/utils`).
  - Type-propagation blast radius (`EdgeKind::ReferencesType`, `EdgeKind::Implements`).
- Start with **SCIP** index ingestion (e.g., `scip-typescript`, `rust-analyzer scip`, `scip-python`, `scip-go`) so compiler-grade resolution works cleanly without keeping multiple live IDE servers running.
- Gracefully degrade back to Tree-sitter `syntax` fidelity on WIP/uncompilable branches (never block agent feedback or UI review on a compile error).

## Pillar 3: Ecosystem & Post-v1 Extensions
- **Anti-duplication / Similarity Radar:** optional embedding-based `similar_to` edges (explicitly tagged with provenance/confidence) surfacing conceptually overlapping existing symbols when new functions are added.
- **GitHub / GitLab Integration:** browser extension / PR tab augmentation reusing `@topos/ui`, with line-span anchoring back to GitHub/GitLab review comments.
- **Non-code & Cross-boundary Glue:** first-class adapters for SQL migrations, OpenAPI/Protobuf/GraphQL schemas, and Terraform/YAML configs.

## Exit Criteria
- All 12 languages supported in `topos diff`, `topos mcp`, and **Topo Code** with golden tests passing.
- Optional SCIP semantic enrichment verified on Rust and TypeScript repos inside **Topo Code** agent sessions.
