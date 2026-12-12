# topos & Topo Code

**System Graph Delta** protocol, Rust core engine, MCP server, and **Topo Code** Inspector UI — an alternative to raw line diffs for both humans and AI agents.

Instead of projecting software changes down to flat `File -> Line` hunks, `topos` models `Δ(SystemBefore, SystemAfter)` as a deterministic **System Graph Delta**: entities with identity across moves/renames, structural AST edit ops with a text-diff fallback, dependency & call-graph edges, repo-wide unchanged caller blast radius, impact-ordered clusters, and conservation of diff.

## Monorepo Layout

- `crates/topos-protocol` — `SystemDelta` v0.1 types, JSON Schema export, and the Compact Manifest renderer.
- `crates/topos-core` — Git snapshot reader (staged + unstaged + untracked), declarative Tree-sitter `.scm` query packs (TypeScript & Rust), repo-wide index (`rayon`), AST structural differ, entity identity matcher, and graph clusterer.
- `crates/topos-cli` — CLI (`topos diff`, `topos inspect`, `topos schema`), JSON-RPC 2.0 MCP server (`topos mcp`), and local HTTP server (`topos serve`).
- `packages/topos-ui` — Reusable React UI components (`ImpactOutline`, `DiffPane`, `NeighborhoodDrawer`) speaking the `SystemDelta` protocol.
- `apps/topo-code` — **Topo Code** Inspector app (Vite + React + Tauri v2 desktop shell, also runnable directly in any browser via `topos serve`).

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

# Export canonical SystemDelta v0.1 JSON Schema
cargo run -p topos-cli -- schema
```

### MCP Server (for AI Coding Agents)
Point any MCP-compatible agent at:
```bash
topos mcp --repo /path/to/repo
```
Exposes `get_manifest`, `get_node_diff`, `get_neighborhood`, and `get_unmapped_diff`.

### Topo Code Inspector UI (dev)

```bash
npm run dev
```

This starts both the Rust API server (`topos serve`) and the Vite dev server in one terminal,
with the Vite dev proxy (`/api` → `:4780`) for HMR. Open http://localhost:5173.

For a production-like static build served directly from the Rust server:
```bash
npm run build:ui
cargo run -p topos-cli -- serve --repo . --dist apps/topo-code/dist
# then open http://127.0.0.1:4780
```
*(For native desktop packaging via Tauri v2, install OS WebKit/GTK dev packages and run from `apps/topo-code/src-tauri`.)*
