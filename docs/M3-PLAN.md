# M3 Plan — 12-Language Coverage & Core Accuracy

## Goal
Expand `topos-core` from the initial 2 languages (**TypeScript**, **Rust**) to all **12 v1 target languages** using the declarative Tree-sitter `.scm` query-pack architecture, while hardening structural diff accuracy and cross-language entity matching.

## Target Languages (12)
1. **TypeScript / TSX** *(implemented in M1)*
2. **Rust** *(implemented in M1)*
3. **JavaScript / JSX** (`.js`, `.mjs`, `.cjs`, `.jsx`)
4. **Python** (`.py`)
5. **Go** (`.go`)
6. **Java** (`.java`)
7. **Kotlin** (`.kt`, `.kts`)
8. **C** (`.c`, `.h`)
9. **C++** (`.cpp`, `.cc`, `.cxx`, `.hpp`, `.hh`)
10. **PHP** (`.php`)
11. **Swift** (`.swift`)
12. **Ruby** (`.rb`)

## Architecture & Implementation Tasks

### 1. Declarative Query Packs (`crates/topos-core/queries/<lang>/`)
For each of the 10 remaining languages, add:
- `symbols.scm` — capture declarations mapped to `NodeKind` + `subkind` (`struct`, `interface`, `trait`, `protocol`, `enum`, `class`, `method`, `function`, `macro`, `module`, `variable`).
- `imports.scm` — capture module/package/header imports (`import`, `from ... import`, `#include`, `use`, `require`, `require_relative`).
- `calls.scm` — capture function calls, method calls, and scoped/static calls.

### 2. Language-Specific Adapter Hooks (`crates/topos-core/src/lang.rs`)
Keep all diffing, matching, and clustering algorithms 100% language-agnostic; isolate language differences behind small per-language rules:
- **Visibility mapping:**
  - Go: exported (uppercase first letter) vs. package-private.
  - Python / Ruby: `_` / `__` private conventions + Ruby `private`/`protected` sections.
  - Java / Kotlin / Swift / PHP / C++: explicit access modifiers (`public`, `internal`, `protected`, `private`, package-private).
  - C: `static` → `private`, non-static / header declarations → `public`.
- **Owner linking (`member_of`):**
  - Go receiver methods (`func (s *Server) Handle()`), Swift `extension Foo`, Kotlin extension functions (`fun Foo.bar()`), C++ out-of-line definitions (`Foo::bar()`).
- **Import normalization:**
  - Expand grouped imports where applicable (Python `from x import a, b`, JS/TS `import { a, b } from './x'`, Go grouped `import ( ... )`, Java/Kotlin/PHP package paths).
- **Cosmetic normalization:**
  - Language-aware ignorable punctuation (optional semicolons in JS/TS/Kotlin/Swift, trailing commas, docstrings vs. comments).
- **Wrapper node kinds:**
  - Extend `is_wrapper_kind` in `ast_diff.rs` for language-specific blocks (`with_statement` in Python, `defer`/`select` in Go, `do_statement` in Swift, `begin`/`rescue` in Ruby, `try_with_resources_statement` in Java).

### 3. Golden Test Suite (`crates/topos-core/tests/`)
For every language, add focused unit tests verifying:
1. Symbol & visibility extraction (including methods/extensions).
2. Wrapper detection (`EditOp::Wrapped` → `RecommendedView::Structural`).
3. Full rewrite fallback (`EditOp::BodyRewritten` → `RecommendedView::Replacement`).
4. Cosmetic-only collapsing (`EditOp::CosmeticOnly` → `ClusterCategory::Mechanical`).
5. Import-scoped unchanged caller enrichment via `RepoIndex`.

### 4. Accuracy Polish
- **Extracted-function detection (`EditOp::ExtractedFrom`):** detect when a newly created helper's body matches a substantial deleted subtree from a modified caller that now calls it.
- **Type-reference edges (`EdgeKind::ReferencesType`):** emit edges when a public struct/interface/type changes so downstream consumers surface in blast radius.

## Exit Criteria
- All 12 languages supported in `topos diff`, `topos mcp`, and **Topo Code**.
- Golden tests passing for all 12 languages with strict **conservation of diff** verified.
