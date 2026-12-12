# Topos Part 2 A/B Evaluation Results

Controlled A/B tests comparing **Arm A (`baseline`: standard Unix/OpenCode tools only)** vs. **Arm B (`topos-explorer`: spawn-time `topos outline` + Topos MCP tools)** using `scripts/ab-eval.sh` on isolated git worktrees.

## Summary Metrics

| Test | Task | Time (A → B) | Input Tokens (A → B) | Cost (A → B) | Quality Winner |
| --- | --- | --- | --- | --- | --- |
| **1** | Cluster ↔ Module scroll-flash fix | 391s → **327s** (-16%) | 488k → **297k** (-39%) | $1.40 → **$0.94** (-33%) | Arm A (applied) |
| **2** | Task-specific comment audit | 179s → **160s** (-11%) | 508k → **234k** (-54%) | $1.16 → **$0.56** (-52%) | Arm A (applied) |
| **3** | M3 JavaScript/JSX support *(after adding full-file-read rule)* | 361s → **291s** (-19%) | 158k → **140k** (-11%) | $0.76 → **$0.61** (-20%) | **Arm B** |
| **4** | M4 incremental `RepoIndexCache` *(after trimming MCP tools)* | **186s** → 232s | 128k → **120k** (-6%) | $0.49 → **$0.48** (-3%) | **Arm B** (applied) |

## Key Findings

1. **Spawn-time `<repo_outline>` + `topos_get_manifest` drove consistent savings:** Arm B used fewer input/cache tokens and cost less in **4 out of 4** runs, reaching its first edit 3–6 steps earlier in Tests 1–3.
2. **Full-file reads before editing preserve quality:** Early runs (Tests 1–2) showed that skipping file reads can hurt recall/local-context quality. Updating `.opencode/agents/topos-explorer.md` to *"locate with Topos, read full target files before editing, verify with `topos_get_manifest`"* made Arm B win on quality in both Tests 3 and 4.
3. **Minimal, non-overlapping MCP surface works best:** `read_symbol` and `find_symbol` were called 0 times when `<repo_outline>` was injected and were removed from `crates/topos-cli/src/mcp.rs` (kept in `topos-core` for future large-monorepo use). Keeping `repo_outline` + `symbol_neighborhood` (with caller signatures and non-override description) + the 4 delta tools led to Arm B actively using both `topos_symbol_neighborhood` and `topos_get_manifest` in Test 4.
4. **Thermal/CPU safety:** `topos_core::init_thread_pool` caps `rayon` to `clamp(cores / 2, 1, 4)` unless `RAYON_NUM_THREADS` is set, and `scripts/ab-eval.sh` sets `CARGO_TARGET_DIR` + `CARGO_BUILD_JOBS=4`.

## Re-running Evals

```sh
./scripts/ab-eval.sh "<task prompt>"
```

Raw JSONL transcripts and patches from these 4 runs are stored under `/tmp/opencode/topos-ab-{20261211-191719,20261211-192921,20261211-211154,20261211-214052}`.
