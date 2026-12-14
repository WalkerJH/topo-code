# topos & Topo Code

**System Graph Delta** protocol, Rust core engine, coding agent harness, and **Topo Code** UI — an alternative to raw line diffs for both humans and AI agents.

Instead of projecting software changes down to flat `File -> Line` hunks, `topos` models `Δ(SystemBefore, SystemAfter)` as a deterministic **System Graph Delta**: entities with identity across moves/renames, structural AST edit ops with a text-diff fallback, dependency & call-graph edges, repo-wide unchanged caller blast radius, impact-ordered clusters, and conservation of diff.

See [Guiding Principles](docs/PRINCIPLES.md) and the [Roadmap](docs/ROADMAP.md) for project direction and remaining work.

## Monorepo Layout

- `crates/topos-protocol` — `SystemDelta` v0.1 types, JSON Schema export, and the Compact Manifest renderer.
- `crates/topos-core` — Git snapshot reader (staged + unstaged + untracked), declarative Tree-sitter `.scm` query packs (TypeScript/JS & Rust), SQLite-backed `RepoIndex` & cold-start `prime` context builder, AST structural differ, entity identity matcher, and graph clusterer.
- `crates/topos-agent` — Streaming AI coding agent loop, session persistence, git checkpoint/revert, and post-edit structural boundary warnings.
- `crates/topos-server` — Shared live async HTTP + SSE server powering both `topos serve` and the Topo Code Tauri desktop app.
- `crates/topos-cli` — CLI (`diff`, `inspect`, `outline`, `prime`, `run`, `schema`, `serve`).
- `packages/topos-ui` — Reusable React UI components (`ImpactOutline`, `ClusterView`, `ModuleView`, `DiffPane`, `NeighborhoodDrawer`) speaking the `SystemDelta` protocol.
- `apps/topo-code` — **Topo Code** workspace app (Vite + React + Tauri v2 desktop shell, also runnable in any browser via `topos serve`) combining a live AI agent session pane with the real-time Topos Inspector.

## Usage

### CLI
```bash
# Compact Manifest of uncommitted changes vs HEAD
cargo run -p topos-cli -- diff

# Compare against a specific branch or commit range
cargo run -p topos-cli -- diff --base main
cargo run -p topos-cli -- diff --base main --head feature/my-branch --format json

# Inspect a specific node by handle (e.g. n1)
cargo run -p topos-cli -- inspect n1

# Print a structural outline or task-seeded cold-start context packet
cargo run -p topos-cli -- outline --max-lines 120
cargo run -p topos-cli -- prime "fix session persistence"

# Run a headless coding agent session
cargo run -p topos-cli -- run "add tests for ..."

# Export canonical SystemDelta v0.1 JSON Schema
cargo run -p topos-cli -- schema
```

### Topo Code Workspace UI (dev)

```bash
npm run dev
```

This starts both the live Rust API/SSE server (`topos serve`) and the Vite dev server in one terminal,
with the Vite dev proxy (`/api` → `:4780`) for HMR. Open http://localhost:5173.

For a production-like static build served directly from the Rust server:
```bash
npm run build:ui
cargo run -p topos-cli -- serve --repo . --dist apps/topo-code/dist
# then open http://127.0.0.1:4780
```
*(For native desktop packaging via Tauri v2, install OS WebKit/GTK dev packages and run from `apps/topo-code/src-tauri`.)*
