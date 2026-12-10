# topos

**System Graph Delta** protocol and engine — an alternative to raw line diffs for both humans and AI agents.

Instead of projecting software changes down to flat `File -> Line` hunks, `topos` models `Δ(SystemBefore, SystemAfter)` as a deterministic **System Graph Delta**: entities with identity across moves/renames, structural AST edit ops with a clean text-diff fallback heuristic, dependency & call-graph edges, impact-ordered clusters, and strict conservation of diff.

## Workspace Layout

- `crates/topos-protocol` — `SystemDelta` v0.1 types, JSON Schema export, and the self-describing Compact Manifest renderer.
- `crates/topos-core` — Git snapshot reader (staged + unstaged + untracked), declarative Tree-sitter `.scm` query packs (TypeScript & Rust in M1), AST structural differ + 3-part fallback heuristic, entity identity matcher, and graph clusterer.
- `crates/topos-cli` — CLI (`topos diff`, `topos inspect`, `topos schema`).

## Usage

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
