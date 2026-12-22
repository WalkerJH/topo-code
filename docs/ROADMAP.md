# Roadmap

This document tracks the upcoming work planned for **Topo Code**, aligning the technical roadmap with the product and interaction direction in [`docs/design/INTERACTION_MODEL.md`](./design/INTERACTION_MODEL.md) and [`docs/design/UI_DESIGN.md`](./design/UI_DESIGN.md).

## Track & Ordering Overview

- **Product Track (Sequential, Phases 1–4):** Build the two-panel workbench, code editor, `1 Note = 1 Session` Notebook, and floating Note gestures in order so each layer rests on stable surfaces without double-building navigation or anchoring.
- **Parallel Backend Tracks (Sections 5–6):** Language coverage and reftable parity do not block Phases 1–4 and can proceed independently (structural symbols and wrappers from Section 5 also improve Aim Mode targeting).
- **Post-v1 / Deferred (Sections 7–8):** Explicitly deferred until the v1 workbench and Note loop feel great.

Existing backend foundations to reuse rather than rebuild: SQLite `agent_sessions` and `session_messages` (`crates/agent/src/store.rs`), concurrent sessions via `running_session_ids()` and boundary-only `compact_in_memory()` (`crates/agent/src/session.rs`), `session_id`-scoped `/api/agent/*` routes and `/api/semantic/position` (`crates/server/src/lib.rs`), and Optical Functionalism tokens (`packages/ui/src/tokens.css`).

---

## 1. Workbench Shell & Shared Navigation

Establish the two-panel spatial foundation before layering in the code editor and Notes.

- **Two-panel layout flip (`apps/topo-code/src/App.tsx`):** Move from left `AgentPane` + right `inspectorPane` to **Main panel (`Changes` / `Code`)** + **collapsible right panel (`Notebook`, initially wrapping existing `AgentPane`)** with no permanent third sidebar, preserving generous horizontal room on 13–16" laptops.
- **Shared coordinate sync & bottom Trail:** Focus a symbol, hunk, or Change Group across connected views and record multi-hop jumps (`Notebook N01 → Group 01 → solver.rs:44 → wal.rs:88`) in a compact bottom **Trail** so `Alt + ←` springs back non-destructively. Build this once so both `Code` and `Notes` emit jumps through the same history.
- **Agent prompt update (`crates/agent/system_prompt.md`):** Nudge agents globally for concise prose and `path:line` references (no bespoke structured output schema and no secondary summarizer LLM).
- **Note-layer token hygiene (`packages/ui/src/tokens.css`):** Keep existing matte carbon / archival vellum surfaces and flat enamel accents; add semantic Note/viridian aliases where `--purple` currently carries optical viridian so Note styling stays clear and separated from syntax highlighting, calm diff washes, and LSP diagnostics.

## 2. Code Editing & Navigation View

Add a code editing view to **Topo Code**, opened in place of the diff viewer, allowing users to make manual edits and explore the codebase independently of AI agents as needed.

- **Main-panel views & navigation:** Add a `Changes` / `Code` switch in the main panel. Remove the `NeighborhoodDrawer` overlay and route its jump/inspect actions into the Code view instead; keep caller/callee and reference browsing available from LSP-backed semantic data.
- **Collapsible file picker & tabs:** Nested file tree respecting `.gitignore` with lazy loading or response caps for large repos, kept **collapsible/toggleable within `Code`** so it never becomes a permanent third sidebar squeezing laptop viewports; multiple open files in tabs with dirty indicators, per-tab cursor/undo/scroll state, save shortcuts, and close confirmation.
- **Editor surface:** Integrate a CodeMirror-based editor with syntax highlighting for supported languages, plain-text fallback for unindexed files, binary/large-file guards, and read-only handling where editing is unsafe. Show **lightweight gutter markers for changed lines** and preserve exact symbol/line focus across `Changes ↔ Code` transitions (**no inline diff overlay** inside editable `Code`).
- **File I/O, conflict safety & dirty-buffer guard:** Add repo file-tree, full-file read, and save endpoints to `server` (shared by browser and Tauri) with atomic writes, repo-containment checks, size/binary validation, and optimistic concurrency (hash/mtime) so external or agent edits prompt `reload` / `keep-mine` on the `Code` buffer instead of silently clobbering open files. Have agent `edit`/`write` tools fail with a clean error when targeting a dirty editor buffer so Notes surface a signal-red blocked state rather than duplicating file-level conflict UI.
- **Live `<human-edits>` sync:** Track concise deltas for manual edits made in `Code` between turns of an ongoing Note session and append a `<human-edits>` delta at the end of the next turn (preserving KV prompt cache prefixes).
- **Debounced diff recomputation:** Debounce structural delta refreshes during multi-edit agent bursts so `Changes` and `Code` stay calm and spatially stable.
- **LSP-backed goto definition & references:** Wire the existing `/api/semantic/position` backend (persistent LSP `definition`/`references`/`hover` with live workspace buffers) into the editor so resolving the token under the cursor jumps to exact definitions and inspects references; degrade gracefully while servers warm up, on missing prerequisites, or when a language's Language Server is uninstalled/unsupported (fall back to local/approximate navigation or show a lightweight inline prompt to install in Settings rather than erroring). Keep unsaved-buffer synchronization through `didChange` as the editor lands. Keep LSP diagnostics inside `Changes`/`Code`, not in Notes.
- **Shared LSP UX in the diff viewer (deferred until after the Code view):** Bring the same token-level LSP interactions—hover tooltips, go-to-definition opening a Code tab, reference inspection, and inline diagnostics on changed lines—into the diff viewer once the Code view establishes them, rather than maintaining separate per-symbol Language Server cards in the diff view.
- **Clickable AI code links:** Make paths in agent tool cards and parsed `path:line` / `path:line-line` references in assistant markdown open the target file in a Code tab at the relevant span via the shared bottom **Trail** (cyanotype jump chips); resolve symbol mentions through LSP when unambiguous. Non-matching formats stay plain text without breaking rendering.

## 3. Note Data Model & Two-State Repo-Scoped Notebook (`1 Note = 1 Session`)

Turn existing multi-session agent persistence into the repo-scoped Notebook described in [`INTERACTION_MODEL.md`](./design/INTERACTION_MODEL.md). Each Note maps 1:1 to a persisted `AgentSession` with no cross-Note context injection in v1.

- **Extend `agent_sessions` (`crates/agent/src/store.rs`, `crates/server/src/lib.rs`):**
  - Repo-local display ID (`N01`, `N02`, …).
  - Optional anchor metadata for Pinned Notes (`surface`, `file`, `line_start`, `line_end`, optional `symbol` / `quote`).
  - Visual lifecycle state (`active` | `tucked` | `resolved`).
  - Deterministic **Scope Receipts** (`Edited N files · +X −Y`) computed strictly from observed `edit`/`write` tool calls and persisted per turn/session (no LSP diagnostic state, no automatic test-runner badges, and no per-turn Revert action).
- **Prefix-stable single-mode runtime (`crates/agent/src/session.rs`):** Keep one unified agent mode with all tools (no `Ask` | `Change` toggle) so the tool schema prefix stays byte-identical across turns. Keep in-flight history untouched while the KV prefix is live, pruning/compacting only at the existing `compact_in_memory()` boundary.
- **Two-state Notebook UI (replaces `AgentPane` session switcher):**
  - **Notebook Index (default):** Repo-scoped Open Notes list (both **Pinned** `⌖ solver.rs:44` and **Non-Pinned**, with live running/error status and concise previews), folded **`Resolved / Earlier`** history sorted by recency (no branch scoping, no git commit dividers), and a pinned **`New Note…`** composer at the bottom that creates and opens a Non-Pinned Note immediately. Clicking a Pinned Note jumps the main panel via Trail to its anchor and expands its floating plate while keeping the Notebook on the Index; clicking a Non-Pinned Note opens it in the Focused view without moving the main panel.
  - **Focused Non-Pinned Note view:** Full-height conversation view (`← Notes`, Note ID/title, `Done ✓` archive latch, `+ New`, scrollable transcript with collapsible inline tool traces, and `Reply…`). Show a **conditional live activity strip** under the header only when other Notes are running or errored, letting users jump to pinned pills or switch non-pinned threads without losing background runs or unsent drafts.
  - **Unanchored fallback:** Use straightforward obvious anchors (no fuzzy re-anchoring heuristics). If a Pinned Note's anchor or file no longer exists, unanchor it and render a read-only transcript in the Notebook with an `"Anchor no longer exists"` notice.

## 4. Global Targeting Gestures & Floating Pinned Notes

Build ambient targeting and floating Notes once both `Changes` and `Code` surfaces are stable.

- **Command Aperture (`Target → Steer`):** Compact floating input snapped near the target with attached anchor pills, dispatching directly to the unified single-mode agent.
- **Universal text selection:** Highlighting any text in `Changes` or `Code` surfaces a quiet **`⌖ Note`** trigger at the **selected line's left margin** (overlapping the line-number gutter), paired with global shortcut `Ctrl/⌘ + .` (also anchoring at the cursor without requiring a selection).
- **Aim Mode (double-tap `Shift` / top-bar `⌖ Aim`):** Non-colliding toggle (`Esc` exits) with a hairline viridian bracket snapping semantically across `Changes` and `Code` (`line → hunk → Change Group`, `symbol`), `↑` / `↓` scope stepping, and single-click to open the Command Aperture.
- **Floating Pinned Notes on the main canvas:**
  - Strictly **1-level-deep** elevated plates floating over `Changes` and `Code` without reflowing text or disturbing CodeMirror virtualization/scroll (no nesting a Note onto another Note in v1).
  - **At most one Active floating plate at a time:** opening or focusing a Pinned Note automatically tucks any other open plate down to its quiet viridian `◎` margin marker.
  - Compact scrollable conversation body with local expand/collapse size toggle, collapsible inline tool trace (`▸ 5 tool calls · 6.2s`), inline `Reply…` box, tabular in-flight status line with `Cancel`, cyanotype `path:line` jump chips, deterministic Scope Receipts, and signal-red error/blocked states (never switching views or hijacking scroll).
- **Lifecycle & master layer toggle:** Full `Active` / `Tucked` (`◎`) / `Resolved` clutter-control lifecycle plus a single top-bar **`Notes`** switch that lifts or restores the entire Note layer off the canvas instantly.

---

## 5. 11-Language Coverage & Core Accuracy *(Parallel Backend Track)*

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

## 6. Reftable & Ref-Metadata Parity *(Parallel Backend Track)*

- **Reftable HEAD resolution without `git`:** replace the `git rev-parse`/`symbolic-ref` fallback in `read_head_identity` with direct reftable table parsing (or a vendored reader) so request-boundary checks stop spawning a subprocess. Watch out for reftable write patterns (table appends, `tables.list` rewrite, compaction) and confirm the watcher stays in sync under `git gc` / `git repack` compaction.
- **Reftable watcher follow-up:** The `reftable/` metadata watcher, request-boundary HEAD fingerprint check, and removal of the UI Refresh button are implemented and covered by server tests for branch switches and commits. Remaining: verify end-to-end that a reftable branch switch updates the delta pane without interaction (especially in the desktop app), and consider a periodic/focus refetch as a belt-and-braces safety net for missed watcher events on exotic platforms.

---

## 7. Future Interaction Explorations *(Post-v1 / Deferred)*

Intentionally excluded from v1 (see [`INTERACTION_MODEL.md` §8](./design/INTERACTION_MODEL.md#future-explorations-defer-until-v1-feels-great)) until real usage traces show what earns its complexity:

- **Evidence-based cross-Note context sharing:** Pull-based `notebook_read`/`notebook_search` tools over SQLite/FTS5, explicit `@N01` references, or Seed Packets / topology-matched note injection.
- **Change Group provenance tags & `Verify` latches:** Attaching `N01` provenance and fold-on-verify latches once hunk-level attribution is reliable across multi-agent and manual edits.
- **Targeting & quoting inside Notes:** Highlighting text inside an AI Note to quote-reply or fork a branched Note, and targeting note cards in Aim Mode.
- **Concurrent read-only forks:** Parallel side-queries branching from a cached Note session prefix without blocking an in-flight turn.
- **Agent-placed secondary notes (`flag_seam`):** Signal-red warning pins dropped onto unanchored files or symbols noticed during a run.
- **Multi-pin chaining (`Shift + Click` → `① ② ③`):** Tying multiple cross-file coordinates into one relational Note.
- **Annotated screenshot markup:** Drawing boxes/callouts directly on captured desktop/web UI renders.
- **Push-to-talk voice + cursor targeting:** Speaking while pointing to bypass typing.

## 8. Ecosystem Extensions *(Post-v1 / Deferred)*

- **Anti-duplication / Similarity Radar:** Optional embedding-based `similar_to` edges (explicitly tagged with provenance/confidence) surfacing conceptually overlapping existing symbols when new functions are added.
- **Non-code & Cross-boundary Glue:** First-class adapters for SQL migrations, CSS style definitions, OpenAPI/Protobuf/GraphQL schemas, and Terraform/YAML configs.
