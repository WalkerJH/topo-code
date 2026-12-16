# Architecture Refactor Plan

Status: **implemented**

Companion to: `docs/PRINCIPLES.md`, `docs/ROADMAP.md`, `docs/FUNCTIONAL_DELTA_MIGRATION.md`.

Historical note: references to `topos-protocol` and `topos-core` below describe pre-refactor crate names; they have been replaced by the role-based crates in the target architecture.

This plan covers three related changes:

1. Generate the TypeScript change-model contract from Rust and trim the change-model wire surface; keep agent/server API shapes app-local and hand-maintained.
2. Consolidate shared change information so agents and the UI present the same facts.
3. Replace the `topos-protocol`/`topos-core` split with role-based `change-model`, `repo-git`, `code-analysis`, `change-analysis`, and `analysis-cache` boundaries.

## Goals and constraints

- One source of truth for the change model: wire types and shared change facts.
- Agent/server API shapes are app-local and may be defined independently in Rust and TypeScript. They are not part of the generated contract.
- Agents and the UI may use different representations, but must not independently compute the same semantic facts.
- Display labels are owned by the two renderers (TypeScript UI and agent-facing text generation), not by the shared model. Periodic manual audits are sufficient.
- Clear dependency direction and ownership between codebase analysis and change analysis.
- No CI pipeline; generation and drift checks must fit local development workflows.
- No external consumers or backwards-compatibility requirements. Old caches and serialized formats may be discarded.
- No new backend service or monolith requirement: consistency comes from shared models and computations, not shared deployment.

---

## Target architecture

```
                 change-model                  repo-git
            (pure data + schema)        (git layout, refs, I/O)
               ↑              ↑            ↑               ↑
      code-analysis ← change-analysis ─────+               │
               ↑              ↑                            │
               +── analysis-cache ─────────────────────────+
                          ↑
          (agent harness / app server / UI)
```

- **`change-model`** (renamed from `topos-protocol`): pure change data model and schema. No rendering, labels, analysis, or I/O.
- **`repo-git`** (new leaf crate split from `topos-core`): shared git repository layout, ref/HEAD identity (`HeadIdentity`, `is_reftable_repo`, `resolve_sha`, `resolve_delta_key`), `canonical_git_repo`, `resolve_git_layout`/`resolve_git_dirs`, `read_file_lines`, and git diff reading (`ChangedFile`, `read_changed_files`). No AST/parsing or delta semantics.
- **`code-analysis`** (split from `topos-core`): pure, in-memory static codebase parsing, indexing, snapshots, and code queries. No `rusqlite`/disk persistence.
- **`change-analysis`** (split from `topos-core`): differential analysis and shared review facts. Depends on `code-analysis`, `change-model`, and `repo-git`, never the reverse.
- **`analysis-cache`** (new thin facade): owns the per-repo state that composes `code-analysis` snapshot state with `change-analysis` projection/delta state, plus all stateful caching, disk hydration/persistence (`IndexDiskStore`, `HeadIdentity`), warmup/reconcile orchestration, and the existing `RepoIndexCache` surface. Depends on both analysis crates; contains no parsing, diffing, or change semantics itself.
- **Agent/server/UI**: render the shared model differently. Manifest/tool text rendering and agent-facing display labels live on the agent side; UI display labels live in the TypeScript UI. The shared model carries structured values, not preformatted labels.

`agent` and `server` can retain their current names for this refactor; only the model/engine boundaries change.

---

## 1. Generate the change-model TypeScript contract

### Current state

- `packages/ui/src/types.ts` manually mirrors `crates/topos-protocol/src/lib.rs`.
- `apps/topo-code/src/client.ts` manually declares agent/server types (`SessionSnapshot`, `AgentEvent`, settings, model/search providers, etc.). These are app-local and intentionally hand-maintained.
- `server` constructs several responses with `json!` and private serializable structs. These are also app-local; named DTOs are optional cleanup, not a contract-generation requirement.
- `schemars` is already a dependency, the change-model types already derive `JsonSchema`, and `SystemDelta::json_schema()` exists, but the generated schema is unused.
- Display labels are duplicated between Rust and TypeScript (`ClusterArchetype::label()` vs `archetypeLabel()`). This is accepted: each renderer owns its own labels.

### Approach

Rust is the source of truth for the change model (`change-model`). Agent/server API shapes are app-local and may be declared independently on each side.

1. **Keep `JsonSchema` on the change model only**
   - Change-model types: `SystemDelta`, `NodeDelta`, `Cluster`, `StructuralHunk`, enums, and new shared review facts.
   - Do **not** derive `JsonSchema` on agent/server API types, and do not create a cross-crate contract crate for them. Keep session snapshots, agent events, prompt requests, settings, model/search provider DTOs, health/status payloads, and SSE payloads app-local.
   - Introduce named Rust DTOs where it improves server clarity, but not as a schema-generation exercise.

2. **Generate TypeScript for the change model without adding dependencies**
   - Keep the existing `schemars` dependency and convert its in-memory `RootSchema` directly to TypeScript in a generator binary owned by `change-model`. Do not add `json-schema-to-typescript`, `ts-rs`, or another generator dependency.
   - Implement the conversion as a narrow, type-driven printer over schemars' `RootSchema` model, not a general JSON Schema parser. It only handles the constructs the change model actually emits: `$ref`, objects (`properties`/`required`), string enums, arrays/fixed-size tuples, `additionalProperties` maps, nullable unions (`anyOf` / `["T", "null"]`), and serde internally tagged enums (`oneOf` objects with a const tag). Unknown constructs must fail generation with the schema path instead of emitting approximate types.
   - Put schema generation in a small, fast generator binary owned by `change-model` (e.g. `crates/topos-protocol/src/bin/emit-ts.rs`, later `change-model`) so it does not compile the full engine when regenerating. Support writing the committed output and a `--check` mode that regenerates and compares without modifying source.
   - Generate a change-model TypeScript module (or per-domain modules within the change model). Do not generate agent/server API modules.
   - Treat optional fields as omitted on the wire: schemars reports `Option<T>` as both nullable and non-required, but change-model optional fields use `skip_serializing_if` and are omitted when `None`. Emit `field?: T` for those fields, document that convention for change-model types, and verify it with a serialization test.
   - Verify string enums and serde-tagged enums (`StructuralHunk`, etc.) generate usable discriminated unions; cover tagged enums, tuple arrays, maps, and optional/omitted-field behavior with golden generation tests.
   - If the printer ever needs to grow beyond this narrow schema subset or requires general JSON Schema semantics, stop and reconsider a dedicated generator dependency (e.g. `ts-rs`, which could replace `schemars` since it is only used by the change model) rather than expanding the custom converter.

3. **Commit generated TypeScript**
   - Generated change-model modules are checked into the repo so typechecking and editor support work on a fresh clone without compiling Rust.
   - `packages/ui/src/types.ts` re-exports generated change-model types instead of declaring them.
   - `apps/topo-code/src/client.ts` remains hand-written for agent/server API types.
   - Keep API fetch/SSE wrappers hand-written initially; generating typed routes is optional follow-up work.

4. **Local workflow without CI**
   - `npm run contract:gen` regenerates the committed change-model TypeScript.
   - `npm run contract:check` regenerates to a temporary location and fails if the committed output differs.
   - Keep npm glue dependency-free by using Node built-ins or the generator binary's `--check` mode.
   - `npm run dev` / `predev` runs generation so local development self-heals.
   - `npm run build:ui` / `prebuild` runs the check so a production build cannot ship a stale contract.
   - Optionally invoke `contract:check` from a local git pre-commit hook.
   - Do not generate from `build.rs` or during `cargo build`; source-mutating build scripts are surprising and slow down normal Rust builds.

5. **No protocol versioning ceremony**
   - External consumers are not a requirement, so do not build compatibility negotiation.
   - If anything consumes `PROTOCOL_VERSION` / `SystemDelta.version`, keep them informational only; otherwise remove them. They do not drive compatibility logic.
   - Breaking changes to wire shapes are allowed; regenerate TypeScript and clear old caches.

6. **Display labels stay with the renderers**
   - Wire enum values come from generated change-model types.
   - User/agent-facing labels (e.g. cluster archetype names) are owned independently by the TypeScript UI and agent-facing text generation. Do not generate a shared label table; periodic manual audits suffice.
   - The change model carries structured values (`Cluster.archetype`, `Cluster.scope`, etc.), not preformatted labels or titles.

7. **Trim the change-model wire surface**
   - Remove internal projection cache keys (`NodeDelta.before_content_hash` / `after_content_hash`) from the serialized wire model; keep them internal to `change-analysis` / `analysis-cache` (e.g. as an internal projection-key side-table or metadata returned alongside `SystemDelta`) so `ProjectionCache` keeps its content-hash keys without leaking them into `change-model`.
   - Remove the derived `Cluster.title` field; renderers format titles from `archetype` + `scope`.
   - Drop informational `SystemDelta.version` / `PROTOCOL_VERSION` if nothing consumes them.
   - Consider separating lazily materialized `structural_hunks` / `text_diff` from the delta summary rather than continuing to add optional fields to `NodeDelta`.
   - Consolidate repeated agent/server response envelopes only as optional cleanup, not contract work.

### Acceptance criteria

- No hand-maintained duplication of change-model types in `packages/ui`; `types.ts` re-exports generated types.
- The change-model contract generator adds no new Cargo or npm dependencies and uses a narrow printer over schemars' `RootSchema`, not a general JSON Schema parser.
- Agent/server API types remain app-local in `apps/topo-code` and Rust; no contract crate or `JsonSchema` derivation is required for them.
- `contract:check` fails when Rust change-model types change without regenerated TypeScript.
- `npm run dev` and `npm run build:ui` work with the generated change-model contract.
- The change-model wire surface is trimmed: internal content hashes and `Cluster.title` are removed, and the model carries no preformatted display labels.

---

## 2. Consolidate shared change information

### Decision

Do **not** add a separate `ChangeSummary` layer. Enrich `SystemDelta` and its existing structures (`NodeDelta`, `Cluster`, etc.) with the shared semantic facts. Keep only presentation-specific derivation in the UI.

`SystemDelta` is already an interpreted change model (clusters, archetypes, stats, `recommended_view`, context callers, edges), so shared change interpretation belongs there.

### Shared facts to compute once

Move semantic derivations that both surfaces need into `change-analysis` and represent them structurally in the change model:

- Change signals:
  - visibility widened,
  - public signature/contract change,
  - function growth/bloat,
  - unchanged-caller impact,
  - added-import coupling.
- Impact/caller counts and coupling counts where not already covered by `Cluster.stats`.
- Extracted-from and related-symbol relationships (canonicalize and expose consistently, not as two independent interpretations of `related_ids`).
- Cross-cluster/cross-module references needed by both the agent manifest and UI.
- Canonical flow/cluster membership and ordering. Shared hub/foundation classification only if both surfaces treat it as a fact; otherwise keep it presentational.

Prefer structured facts (kinds, counts, relationships) over preformatted strings. Each surface formats them for its audience and owns its own display labels.

### Presentation stays in the UI

Keep these in `packages/ui`:

- grouping consecutive steps by file,
- visual depth caps and layout density,
- chapter/module narrative layout,
- anchor IDs and scroll targets,
- CSS tone classes,
- tooltip/interaction wording that is specific to the UI.

The UI's `flowLayout` becomes a pure view-model builder over the shared delta facts rather than a second change analyzer.

### Rendering

- Agent manifest text is a renderer over the shared model (`change-model` + shared facts).
- React views are renderers over the same model (consumed from generated TypeScript types).
- Each renderer owns its display labels; shared wording across surfaces is not required (periodic manual audits suffice).
- Different representations are expected and acceptable; duplicated semantic computation and duplicate fact definitions are not.

### Caching note

`SystemDelta` is serialized and cached. Since the project is early and backwards compatibility is not required, adding/changing shared facts may invalidate or clear existing caches rather than requiring migration logic. If cache staleness becomes an issue during development, include a model/derivation version in cache keys.

### Acceptance criteria

- `computeNodeSignals`, `aggregateSignals`, extracted-from resolution, and other shared semantic derivations are implemented once in `change-analysis`, not independently in TypeScript and Rust.
- The manifest renderer and UI read the same fact fields for the same node/cluster.
- The shared model carries structured enum values; display labels are owned by the TypeScript UI and agent text renderer (no shared label table).
- UI-only layout/presentation logic remains in the UI package and does not leak into Rust.

---

## 3. Update architectural boundaries

### 3.1 `topos-protocol` → `change-model`

`topos-protocol` currently mixes the data model, schema/versioning, and an agent-facing text renderer. Split by role:

**`change-model` contains:**
- `SystemDelta`, `NodeDelta`, `Cluster` (without the derived `title`), `StructuralHunk`, edges, enums, spans,
- shared change facts and review signal types,
- shared primitive types needed by the analysis crates (`SourceSpan`, `NodeKind`, `Visibility`, etc.),
- `JsonSchema` definitions.

**`change-model` does not contain:**
- `render_manifest`, `format_node_diff`, `format_summary`, `ClusterArchetype::label`, `Cluster.title`, or `SystemDelta::to_manifest`,
- display strings/formatting policy,
- parsing, indexing, or analysis logic.

**Move to agent/tool side (or a future render crate if multiple non-UI consumers emerge):**
- manifest rendering for `review_changes`,
- per-node diff formatting,
- LLM-facing text formatting and agent-facing display labels.

UI display labels live in `packages/ui`. The two renderers own their labels independently; no shared label table is generated. `Cluster` carries `archetype` and `scope`; renderers format titles from those fields.

If an external agent/CLI contract is ever needed, a real versioned protocol facade can be introduced then. It is not part of this plan.

### 3.2 Split `topos-core` into `repo-git`, `code-analysis`, `change-analysis`, and `analysis-cache`

**`repo-git` owns shared git repository & ref helpers (new leaf crate):**
- `canonical_git_repo`, `resolve_git_layout`, `resolve_git_dirs`,
- `HeadIdentity`, `read_head_identity`, `is_reftable_repo`, `resolve_sha`, `resolve_delta_key`,
- `read_file_lines` (working tree and git-ref line reading),
- `FileStatus`, `ChangedFile`, `read_changed_files` (raw git diff/status reading).

No AST parsing, symbol indexing, or delta semantics in `repo-git`.

**`code-analysis` owns static codebase understanding:**
- language adapters, tree-sitter queries, parsing and AST helpers,
- `ParsedFile`, `ExtractedSymbol`/`Import`/`Call`/`TypeRef`, `LanguageId`, `ParseOptions`,
- `ParsedStateCache` / `ParsedOutcome`,
- workspace/package discovery,
- file classification, ignore rules, supported-language checks, content hashing, working manifest,
- static index: `IndexedFile`, `RepoIndex`, inverted lookup,
- static code queries: `repo_outline`, `find_symbol`, `read_symbol`, `symbol_neighborhood`,
- static snapshot state and in-memory lifecycle primitives: manifest verification, batched refresh, `sync_paths`.

No `rusqlite` or `dirs` disk persistence in `code-analysis`; keep it purely in-memory.

**`change-analysis` owns differential understanding:**
- working-tree change detection (changed files/status/sides),
- before/after symbol matching,
- AST diffing and structural hunk extraction,
- projection/materialization logic and `ProjectionCache` type,
- delta engine: nodes, edges, clustering, archetypes/stats, review facts/signals,
- delta queries (`find_node`, `get_neighborhood` over `SystemDelta`),
- enrichment of deltas with unchanged-caller/context information.

**`analysis-cache` owns stateful composition & persistence (new, thin crate):**
- the per-repository state object combining the `code-analysis` snapshot state and the `change-analysis` projection cache,
- disk hydration and persistence (`IndexDiskStore`, SQLite/`rusqlite`, `HeadIdentity` persistence),
- the mutex/facade exposing the existing `RepoIndexCache` operations (warmup, refresh/sync, `record_touched_paths`, `compute_snapshot_delta`, `materialize_delta_projections`, `materialize_node_projection`),
- orchestration that borrows both sides under one lock, delegating parsing/indexing to `code-analysis` and delta/projection logic to `change-analysis`.

**Boundary moves required:**
- Move `RepoIndex::enrich_delta*` out of `code-analysis`; implement enrichment in `change-analysis` over a small read-only `RepoIndex` query API.
- Move `IndexDiskStore` (`index_store.rs`) and disk hydration/persistence out of `code-analysis` into `analysis-cache`.
- Move `RepoIndexCache::compute_snapshot_delta`, `materialize_delta_projections`, and `materialize_node_projection` out of the static snapshot logic; orchestrate them in `analysis-cache`.
- Move `RepoIndexCache`/`CachedRepo` state composition, locking, and warmup/reconcile orchestration into `analysis-cache`; keep in-memory snapshot/refresh primitives in `code-analysis` and delta/projection logic in `change-analysis`.
- Move `manifest.rs` and presentation labels out of `change-model`.
- Keep `query.rs` (delta neighborhood) in `change-analysis` and `explore.rs` (code queries) in `code-analysis`.
- Move `git.rs` and git-layout helpers (`canonical_git_repo`, `resolve_git_layout`, `resolve_git_dirs`) into `repo-git` so `code-analysis`, `change-analysis`, `analysis-cache`, and `server` share one git layer.

### 3.3 Dependency rule

```
analysis-cache → change-analysis → code-analysis → change-model
analysis-cache → code-analysis
code-analysis, change-analysis, analysis-cache, server → repo-git
```

No edge from `code-analysis` to `change-analysis` or `analysis-cache`, no edge from `change-analysis` to `analysis-cache`, and no edges out of `change-model` or `repo-git` into the analysis/cache crates. Both analysis crates may depend on `change-model` and `repo-git`. `analysis-cache` may depend on both analysis crates; `agent` and `server` depend on `analysis-cache` (and directly on `repo-git` or the analysis crates as needed).

Expose a focused public API from `code-analysis` for parsing/AST helpers, `ParsedStateCache`, and read-only `RepoIndex` queries. Do not leak private index internals.

---

## 4. Preserve performance and runtime invariants

The crate split is a compile-time organization change. It must not change the runtime dataflow or introduce extra parsing, locking, or copying.

### Shared parsed state

- `code-analysis` defines `ParsedStateCache` and its parsing operations; `analysis-cache` owns the per-repository instance inside its per-repo state object.
- `change-analysis` borrows it (`&mut ParsedStateCache`) and reuses `Arc<ParsedFile>` entries keyed by `(path, content hash)`.
- Do not give `change-analysis` a separate parsed cache, and do not clone parsed trees/source across the boundary.
- The edit loop must still parse each touched file once: watcher/agent sync parses the after side, and delta/projection computation reuses that entry.
- `change-analysis` defines the `ProjectionCache` type; `analysis-cache` owns the per-repository instance. No extra parse pass.

### Per-repo state and locking

- Keep the per-repository state object (the successor of `CachedRepo`, owned by `analysis-cache`) as one struct behind the existing mutex. It owns the code snapshot/index/manifest/parsed cache and the change projection cache, and exposes operations borrowing both internally under one lock.
- The crate split must not split those per-repo fields into independently locked structures or force cloning/extra parsing. Preserve existing lock ordering/ownership for this state; do not introduce cross-crate lock cycles or a window where delta state refers to a different snapshot generation.
- The server-level worktree-delta cache (`latest_worktree_delta`) and active-repo state remain separate locks as today. Their `(repo, head_oid, working_generation)` invalidation and lock ordering are unchanged. Do not introduce per-repository locks or merge unrelated server locks into this state.
- Server, watcher, safety net, and agent code acquire the per-repo state lock for snapshot/parsed/projection operations; the server-level delta cache remains keyed and invalidated as today.

### Zero-copy across crate boundaries

- Pass `&RepoIndex`, `&mut ParsedStateCache`, and other references across crate boundaries.
- Never serialize/deserialize between in-process crates.
- Do not clone `RepoIndex`, `ParsedFile`, or extracted symbol collections merely to satisfy module visibility.
- Avoid intermediate mirror structs for the index or parsed state.

### Hot paths to keep unchanged

1. Warmup: manifest verification + batched parsing.
2. File watcher: debounce → `sync_paths` → invalidate delta cache.
3. Delta fetch: HEAD check → `compute_snapshot_delta` (including enrichment) → projection materialization.
4. Agent edit loop: `record_touched_paths` → reconcile → `review_changes` delta computation.
5. Reftable/git-metadata watcher and safety-net reconcile.

Returning a delta and cloning it at the server cache boundary already exists and is not changed by this refactor.

---

## 5. Validation and rollout order

### Suggested implementation order

1. **Change-model contract first (independent, low risk)**
   - Ensure change-model types derive schemas and add golden tests for tagged enums and optional/omitted fields.
   - Add the change-model generator, npm scripts, generated TS module, and `types.ts` re-exports.
   - Trim the wire surface (remove internal content hashes and `Cluster.title`).
   - Keep agent/server API types hand-written in `apps/topo-code/src/client.ts`; named Rust DTOs are optional cleanup.

2. **Clean up the model boundary**
   - Rename `topos-protocol` to `change-model`.
   - Move manifest/text rendering and agent-facing display labels to the agent/render side.
   - Keep pure data types and schema in the model crate; UI display labels stay in `packages/ui`.

3. **Consolidate shared change facts**
   - Move shared derivations from `flowLayout.ts` into Rust and add structured fields to the change model.
   - Update the manifest renderer and UI to consume them; remove duplicate derivations.
   - Keep only presentation logic and display labels in the UI.

4. **Split `topos-core` into `repo-git`, `code-analysis`, `change-analysis`, and `analysis-cache`**
   - Create crates and move module ownership.
   - Move the stateful facade (`RepoIndexCache` successor, `IndexDiskStore` disk persistence, per-repo state, locking, warmup/reconcile orchestration) into `analysis-cache`.
   - Move enrichment/delta/projection logic to `change-analysis`; keep `ParsedStateCache` and in-memory snapshot primitives in `code-analysis` and composed in `analysis-cache`.
   - Update agent/server/Tauri imports and move tests with their modules.

Because the project is early, do not build migration shims for old caches or serialized deltas. Bump/clear caches as needed.

### Tests and checks

- Keep and update existing Rust tests, especially:
  - `parsed_parse_count` assertions verifying touched files are parsed once,
  - projection cache reuse assertions,
  - `sync_paths` incremental/full equivalence tests,
  - watcher/HEAD change/working-tree readiness tests,
  - agent edit/reconcile and delta tests.
- Run `cargo test --workspace`.
- Run `npm run contract:check` and `npm run build:ui`.
- Run a warm-edit timing sanity check (sync + delta fetch) before/after the split; it should be effectively unchanged. A regression indicates accidental copying or duplicated parsing/locking.

### Non-goals

- No external protocol/API compatibility guarantees.
- No backwards compatibility for old disk caches or serialized deltas.
- No cross-language schema generation for agent/server API DTOs; they remain app-local and hand-maintained.
- No shared display-label table across surfaces; the TypeScript UI and agent text renderer own their labels, with periodic manual audits.
- No `ChangeSummary`/`ReviewModel` parallel layer unless shared semantics later become independently versioned or expensive enough to justify it.
- No generic UI package redesign; only remove duplicated change analysis from the UI.
- No new runtime service/process boundary.
