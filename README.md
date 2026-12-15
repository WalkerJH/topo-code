# topos & Topo Code

**System Graph Delta** protocol, Rust core engine, coding agent harness, and **Topo Code** UI — an alternative to raw line diffs for both humans and AI agents.

Instead of projecting software changes down to flat `File -> Line` hunks, `topos` models `Δ(SystemBefore, SystemAfter)` as a deterministic **System Graph Delta**: entities with identity across moves/renames, structural AST edit ops with a text-diff fallback, dependency & call-graph edges, repo-wide unchanged caller blast radius, impact-ordered clusters, and conservation of diff.

See [Guiding Principles](docs/PRINCIPLES.md) and the [Roadmap](docs/ROADMAP.md) for project direction and remaining work.

## Monorepo Layout

- `crates/topos-protocol` — `SystemDelta` v0.1 types, JSON Schema export, and the Compact Manifest renderer.
- `crates/topos-core` — Git snapshot reader (staged + unstaged + untracked), declarative Tree-sitter `.scm` query packs (TypeScript/JS & Rust), SQLite-backed `RepoIndex` & cold-start `prime` context builder, AST structural differ, entity identity matcher, and graph clusterer.
- `crates/topos-agent` — Streaming AI coding agent loop, session persistence, git checkpoint/revert, and on-demand structural review via `review_changes`.
- `crates/topos-server` — Shared live async HTTP + SSE server powering the Topo Code browser dev workflow and Tauri desktop app, including a minimal `topos-server` dev binary.
- `packages/topos-ui` — Reusable React UI components (`ImpactOutline`, `ClusterView`, `ModuleView`, `DiffPane`, `NeighborhoodDrawer`) speaking the `SystemDelta` protocol.
- `apps/topo-code` — **Topo Code** workspace app (Vite + React + Tauri v2 desktop shell, also runnable in any browser via the dev server) combining a live AI agent session pane with the real-time Topos Inspector.

## Usage

### Topo Code Workspace UI (dev)

```bash
npm run dev
```

This starts both the live Rust API/SSE server (`topos-server`) and the Vite dev server in one terminal,
with the Vite dev proxy (`/api` → `:4780`) for HMR. Open http://localhost:5173.

For a production-like static build served directly from the Rust server:
```bash
npm run build:ui
cargo run -p topos-server -- --repo . --port 4780 --dist apps/topo-code/dist
# then open http://127.0.0.1:4780
```
*(For native desktop packaging via Tauri v2, install OS WebKit/GTK dev packages and run from `apps/topo-code/src-tauri`.)*

## Git metadata tracking

The server tracks `HEAD` by reading `HEAD`, branch refs, `packed-refs`, and linked-worktree
`commondir` metadata directly, with a metadata watcher for immediate UI refresh and a cheap
ref-fingerprint check at request boundaries as a missed-event safety net. Git reftable ref storage
(`extensions.refStorage=reftable`, `reftable/`) is intentionally not watched yet; reftable
repositories fall back to request-boundary `git` resolution for `HEAD` changes.
