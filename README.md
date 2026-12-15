# Topo Code

Topo Code is an open-source AI coding workspace.

>  **Build Faster.** Give your agents precise, powerful tools, allowing them to build fast while using minimal context.

> **Review with Confidence.** See exactly what your agents are building in a UI built to make code review actually intuitive. Your agents get the same tools.

> **Build, Review, and Edit, All in One.** Prompt your agents, review changes, and edit code by hand, all in the same interface, with seamless integration.


See [Guiding Principles](docs/PRINCIPLES.md) for the project direction, and see the [Roadmap](docs/ROADMAP.md) for upcoming feature work.

## Monorepo Layout

- `crates/topos-protocol` — `SystemDelta` v0.1 types, JSON Schema export, and the Compact Manifest renderer.
- `crates/topos-core` — Git snapshot reader (staged + unstaged + untracked), declarative Tree-sitter `.scm` query packs (TypeScript/JS & Rust), SQLite-backed `RepoIndex` & cold-start `prime` context builder, AST structural differ, entity identity matcher, and graph clusterer.
- `crates/topos-agent` — Streaming AI coding agent loop, session persistence, git checkpoint/revert, and on-demand structural review via `review_changes`.
- `crates/topos-server` — Shared live async HTTP + SSE server powering the Topo Code browser dev workflow and Tauri desktop app, including a minimal `topos-server` dev binary.
- `packages/topos-ui` — Reusable React UI components (`ImpactOutline`, `ClusterView`, `ModuleView`, `DiffPane`, `NeighborhoodDrawer`) speaking the `SystemDelta` protocol.
- `apps/topo-code` — **Topo Code** workspace app (Vite + React + Tauri v2 desktop shell, also runnable in any browser via the dev server) combining a live AI agent session pane with the real-time Topos Inspector.
