#!/usr/bin/env bash
set -euo pipefail

if [ $# -lt 1 ]; then
  echo "Usage: $0 \"<task prompt>\" [max_symbols=5]"
  exit 1
fi

TASK_PROMPT="$1"
MAX_SYMBOLS="${2:-5}"
REPO_ROOT="$(git rev-parse --show-toplevel)"
TOPOS_BIN="$REPO_ROOT/target/release/topos"

if [ ! -x "$TOPOS_BIN" ]; then
  echo "Building release topos binary..."
  cargo build --release -p topos-cli --manifest-path "$REPO_ROOT/Cargo.toml"
fi

RUN_ID="$(date +%Y%m%d-%H%M%S)"
OUT_DIR="/tmp/opencode/topos-ab-$RUN_ID"
mkdir -p "$OUT_DIR"

WT_BASE="$OUT_DIR/wt-baseline"
WT_TOPOS="$OUT_DIR/wt-topos"

cleanup() {
  git -C "$REPO_ROOT" worktree remove --force "$WT_BASE" 2>/dev/null || true
  git -C "$REPO_ROOT" worktree remove --force "$WT_TOPOS" 2>/dev/null || true
}
trap cleanup EXIT

git -C "$REPO_ROOT" worktree add --detach "$WT_BASE" HEAD >/dev/null
git -C "$REPO_ROOT" worktree add --detach "$WT_TOPOS" HEAD >/dev/null

# Copy untracked opencode config + release binary access into worktrees
mkdir -p "$WT_BASE/.opencode/agents" "$WT_TOPOS/.opencode/agents"
cp "$REPO_ROOT/opencode.jsonc" "$WT_BASE/opencode.jsonc"
cp "$REPO_ROOT/opencode.jsonc" "$WT_TOPOS/opencode.jsonc"
cp "$REPO_ROOT/.opencode/agents/baseline.md" "$WT_BASE/.opencode/agents/baseline.md"
cp "$REPO_ROOT/.opencode/agents/topos-explorer.md" "$WT_TOPOS/.opencode/agents/topos-explorer.md"

# Ensure target/release/topos resolves inside each worktree
mkdir -p "$WT_BASE/target/release" "$WT_TOPOS/target/release"
ln -sf "$TOPOS_BIN" "$WT_BASE/target/release/topos"
ln -sf "$TOPOS_BIN" "$WT_TOPOS/target/release/topos"

# Generate spawn-time context for Arm B
OUTLINE="$("$TOPOS_BIN" outline --repo "$WT_TOPOS" --max-symbols "$MAX_SYMBOLS")"
SEEDED_PROMPT="$(cat <<EOF
<repo_outline>
$OUTLINE
</repo_outline>

Task:
$TASK_PROMPT
EOF
)"

# Share Cargo target cache across worktrees and cap parallel build jobs to avoid thermal spikes
export CARGO_TARGET_DIR="$REPO_ROOT/target"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"

echo "=== A/B Eval ($RUN_ID) ==="
echo "Output dir: $OUT_DIR"
echo ""

echo "--- Running Arm A: baseline ---"
START_A=$(date +%s)
(cd "$WT_BASE" && opencode run --auto --archived --format json --agent baseline "$TASK_PROMPT") > "$OUT_DIR/baseline.jsonl" 2> "$OUT_DIR/baseline.err.txt" || true
END_A=$(date +%s)
git -C "$WT_BASE" add -N . >/dev/null 2>&1 || true
git -C "$WT_BASE" diff > "$OUT_DIR/baseline.patch"
git -C "$WT_BASE" diff --stat > "$OUT_DIR/baseline.diffstat.txt"
echo "Arm A finished in $((END_A - START_A))s"

echo "--- Running Arm B: topos-explorer (with spawn-time outline) ---"
START_B=$(date +%s)
(cd "$WT_TOPOS" && opencode run --auto --archived --format json --agent topos-explorer "$SEEDED_PROMPT") > "$OUT_DIR/topos.jsonl" 2> "$OUT_DIR/topos.err.txt" || true
END_B=$(date +%s)
git -C "$WT_TOPOS" add -N . >/dev/null 2>&1 || true
git -C "$WT_TOPOS" diff > "$OUT_DIR/topos.patch"
git -C "$WT_TOPOS" diff --stat > "$OUT_DIR/topos.diffstat.txt"
echo "Arm B finished in $((END_B - START_B))s"

echo ""
echo "=== Summary ==="
echo "Baseline diff:"
cat "$OUT_DIR/baseline.diffstat.txt"
echo "Topos diff:"
cat "$OUT_DIR/topos.diffstat.txt"
echo "Full outputs saved in: $OUT_DIR"
