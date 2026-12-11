# M4 Plan — Incremental Daemon, Semantic Fidelity & Topo Code Evolution

## Goal
Turn `topos` from a fast on-demand analyzer into a **sub-50ms live engine** with optional compiler-grade semantic resolution, and evolve **Topo Code** from a read-only Inspector into the foundation of an agentic coding assistant (while keeping `packages/topos-ui` reusable for future GitHub/GitLab integrations).

## Pillar 1: Incremental File-Watcher Daemon (<50ms Updates)
- Add a persistent `RepoState` cache in `topos-core` holding the hot `RepoIndex` in memory.
- Watch the working tree (`notify` crate, respecting `.gitignore`) and incrementally re-parse *only* modified files instead of rescanning the whole repo.
- Push live `SystemDelta` updates to **Topo Code** over WebSocket / Tauri events so the Inspector refreshes automatically as an AI agent edits files.
- Keep stateless CLI mode (`topos diff`) intact for CI and one-off scripts.

## Pillar 2: Progressive Semantic Fidelity (SCIP / LSP Adapters)
Upgrade `fidelity` from `syntax` to `semantic` incrementally without changing the `SystemDelta` protocol:
- Define a `SemanticEnricher` trait in `topos-core` that upgrades `EdgeDelta.resolution` from `Approximate` → `Exact` and adds compiler-resolved edges:
  - Resolved method dispatch (`account.save()` → exact `BillingAccount.save`).
  - Re-exports, barrel files, and path aliases (`@/utils`).
  - Type-propagation blast radius (`EdgeKind::ReferencesType`, `EdgeKind::Implements`).
- Start with **SCIP** index ingestion (e.g., `scip-typescript`, `rust-analyzer scip`, `scip-python`, `scip-go`) so compiler-grade resolution works cleanly without keeping 12 live IDE servers running.
- Gracefully degrade back to Tree-sitter `syntax` fidelity on WIP/uncompilable branches (never block review on a compile error).

## Pillar 3: Topo Code Desktop App & Agentic Workflow
- **Native Tauri v2 packaging:** finalize desktop builds (Linux/macOS/Windows), native folder picker dialog, and keyboard-first navigation (`j`/`k` across nodes, `n` for Neighbors drawer, `r` for Raw Diff toggle).
- **In-app Diff & Review Ergonomics:**
  - Side-by-side view for `RecommendedView::Replacement`.
  - Expandable inline unchanged blocks inside `Structural` view (click *"45 unchanged lines"* to expand in place).
  - Clickable jump-to-neighbor navigation inside the Neighborhood drawer.
- **Agentic Coding Assistant Foundation:**
  - Integrate an agent session loop where the coding agent automatically calls `topos` MCP (`get_manifest`, `get_node_diff`, `get_neighborhood`) to self-review before handing changes back to the human in **Topo Code**.

## Post-M4 / Future Extensions
- **Anti-duplication / Similarity Radar:** optional embedding-based `similar_to` edges (explicitly tagged with provenance/confidence) surfacing conceptually overlapping existing symbols when new functions are added.
- **GitHub / GitLab Integration:** browser extension / PR tab augmentation reusing `@topos/ui`, with line-span anchoring back to GitHub/GitLab review comments.
- **Non-code & Cross-boundary Glue:** first-class adapters for SQL migrations, OpenAPI/Protobuf/GraphQL schemas, and Terraform/YAML configs.
