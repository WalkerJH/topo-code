# M3 Plan — Live Engine & Topo Code Agent Harness UI

## Goal
Turn `topos` from an on-demand CLI/MCP analyzer into a **sub-50ms live engine** and evolve **Topo Code** (`apps/topo-code`) from a read-only diff inspector into a **Topos-native AI coding agent harness UI**—giving both humans and agents live structural feedback without raw-diff clutter or MCP tool-duplication overhead.

## Pillar 1: Live `RepoState` & File-Watcher Server (<50ms Updates)
- Share a single persistent `RepoIndexCache` + `SystemDelta` state in `topos-cli` (`server.rs`) across the watcher, the UI API, and the agent loop.
- Watch the working tree (`notify` crate, respecting `.gitignore`) and incrementally re-parse *only* modified/added/deleted files via `RepoIndexCache` + `compute_delta_with_index`.
- Upgrade `topos serve` from synchronous `tiny_http` to async HTTP + **Server-Sent Events (SSE)** (e.g. `axum`) so **Topo Code** receives live `delta_updated` and `agent_event` pushes in both browser mode and Tauri (`apps/topo-code/src-tauri`).
- Keep stateless CLI mode (`topos diff`) and the 3-tool MCP server (`topos mcp`: `repo_outline`, `symbol_neighborhood`, `get_manifest`) intact.

## Pillar 2: Topos-Native Agent Loop & Context Hooks
Design the harness around empirical A/B findings (avoiding the MCP "tool duplication tax"):
- **Push orientation context:** Optionally inject a compact `<repo_outline>` (`max_lines` centrality-ranked) at session start instead of making the model spend a turn pulling it.
- **Minimal, non-overlapping toolset:**
  - Standard editing/search primitives: `read`, `edit`, `write`, `grep`, `glob`, `shell`.
  - Topos exploration primitive: `symbol_neighborhood` (with `file` disambiguation, cross-language isolation, and qualified-path resolution) + `repo_outline` (with `package` filter for drill-down).
- **Automatic post-edit `get_manifest` hook:**
  - Run `compute_delta_with_index` automatically after file edits (or pre-finish).
  - Push live `SystemDelta` to the Topo Code UI for human review.
  - Inject a compact warning into the agent's feedback *only* when a `Boundary` node changes with unchanged `Context` callers—eliminating redundant `get_manifest` + `git diff` calls.
- **Session management & observability:**
  - Streaming LLM client (OpenRouter / Anthropic / OpenAI SSE), cancellation/pause, per-turn token & USD cost tracking, and git checkpoint/revert controls.

## Pillar 3: Topo Code Harness UI & Review Ergonomics
- **Split Workspace Layout (`apps/topo-code`):**
  - **Agent Session Pane:** Prompt input, model/provider selector, streaming assistant reasoning & tool-call timeline, token/cost meter, and Stop/Revert controls.
  - **Live Topos Inspector Pane (`@topos/ui`):** `ImpactOutline`, `ClusterView`, `ModuleView`, `DiffPane`, and `NeighborhoodDrawer` auto-updating in real time as the agent edits files.
- **In-app Diff & Review Ergonomics:**
  - Side-by-side view for `RecommendedView::Replacement`.
  - Expandable inline unchanged blocks inside `Structural` view (click *"45 unchanged lines"* to expand in place).
  - Clickable jump-to-neighbor navigation inside `NeighborhoodDrawer`.
- **Native Tauri v2 packaging:** Finalize desktop builds (Linux/macOS/Windows) and native folder picker dialog.

## Exit Criteria
- `topos serve` and `topo-code` stream live `SystemDelta` updates on file changes without manual refresh.
- Users can run end-to-end coding agent sessions inside **Topo Code**, observe live structural impact as edits happen, and inspect/revert changes cleanly.
- Built-in session token/cost/latency metrics match or beat baseline OpenCode runs on `topos` and `PI-Desktop` benchmarks.
