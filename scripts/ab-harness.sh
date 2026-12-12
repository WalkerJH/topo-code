#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'EOF'
Usage: scripts/ab-harness.sh [OPTIONS] "<prompt>"

Controlled A/B benchmark comparing:
  Arm A: Vanilla OpenCode (`opencode run`, no Topos MCP)
  Arm B: Topo Code (`topos run`, native agent loop + <repo_outline> + structural tools)

Options:
  --repo <path>          Target git repository (default: current git repo)
  --model <id>           OpenRouter model ID without "openrouter/" prefix
                         (default: anthropic/claude-sonnet-4.5)
  --max-turns <n>        Max turns for topos run (default: 30)
  --no-outline           Disable spawn-time <repo_outline> in Arm B
  -h, --help             Show this help message

Environment:
  OPENROUTER_API_KEY     Required for Arm B (topos run)
  CARGO_BUILD_JOBS       Defaults to 4 for thermal/CPU safety
EOF
}

REPO_ROOT="$(git rev-parse --show-toplevel)"
TARGET_REPO="$REPO_ROOT"
MODEL="anthropic/claude-sonnet-4.5"
MAX_TURNS=30
NO_OUTLINE=0
PROMPT=""

while [ $# -gt 0 ]; do
  case "$1" in
    --repo)
      TARGET_REPO="$(cd "$2" && pwd)"
      shift 2
      ;;
    --model)
      MODEL="$2"
      shift 2
      ;;
    --max-turns)
      MAX_TURNS="$2"
      shift 2
      ;;
    --no-outline)
      NO_OUTLINE=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      if [ -n "$PROMPT" ]; then
        echo "Unexpected argument: $1" >&2
        usage >&2
        exit 1
      fi
      PROMPT="$1"
      shift
      ;;
  esac
done

if [ -z "$PROMPT" ]; then
  usage >&2
  exit 1
fi

TOPOS_BIN="$REPO_ROOT/target/release/topos"
echo "Ensuring release topos binary is up to date..."
cargo build --release -p topos-cli --manifest-path "$REPO_ROOT/Cargo.toml" >/dev/null

RUN_ID="$(date +%Y%m%d-%H%M%S)"
OUT_DIR="/tmp/opencode/harness-ab-$RUN_ID"
mkdir -p "$OUT_DIR"

WT_A="$OUT_DIR/wt-opencode"
WT_B="$OUT_DIR/wt-topos"

cleanup() {
  git -C "$TARGET_REPO" worktree remove --force "$WT_A" 2>/dev/null || true
  git -C "$TARGET_REPO" worktree remove --force "$WT_B" 2>/dev/null || true
}
trap cleanup EXIT

git -C "$TARGET_REPO" worktree add --detach "$WT_A" HEAD >/dev/null
git -C "$TARGET_REPO" worktree add --detach "$WT_B" HEAD >/dev/null

# Share Cargo target cache across worktrees and cap parallel build jobs
export CARGO_TARGET_DIR="$TARGET_REPO/target"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"

# Ensure Arm A uses openrouter/<model> unless already prefixed
if [[ "$MODEL" == */*/* ]]; then
  OPENCODE_MODEL="$MODEL"
else
  OPENCODE_MODEL="openrouter/$MODEL"
fi

echo "=== Topo Code vs Vanilla OpenCode A/B ($RUN_ID) ==="
echo "Repo:   $TARGET_REPO"
echo "Model:  $MODEL"
echo "Output: $OUT_DIR"
echo ""

echo "--- Arm A: Vanilla OpenCode ---"
START_A=$(date +%s%3N)
(
  cd "$WT_A"
  opencode run \
    --auto \
    --archived \
    --standalone \
    --format json \
    --model "$OPENCODE_MODEL" \
    "$PROMPT"
) > "$OUT_DIR/arm-a.jsonl" 2> "$OUT_DIR/arm-a.err.txt" || true
END_A=$(date +%s%3N)
DUR_A_MS=$((END_A - START_A))
git -C "$WT_A" add -N . >/dev/null 2>&1 || true
git -C "$WT_A" diff > "$OUT_DIR/arm-a.patch"
git -C "$WT_A" diff --stat > "$OUT_DIR/arm-a.diffstat.txt"
echo "Arm A finished in ${DUR_A_MS}ms"

echo "--- Arm B: Topo Code (topos run) ---"
TOPOS_ARGS=(
  run
  --repo "$WT_B"
  --model "$MODEL"
  --max-turns "$MAX_TURNS"
  --json
)
if [ "$NO_OUTLINE" -eq 1 ]; then
  TOPOS_ARGS+=(--no-outline)
fi

START_B=$(date +%s%3N)
"$TOPOS_BIN" "${TOPOS_ARGS[@]}" "$PROMPT" > "$OUT_DIR/arm-b.json" 2> "$OUT_DIR/arm-b.err.txt" || true
END_B=$(date +%s%3N)
DUR_B_MS=$((END_B - START_B))
git -C "$WT_B" add -N . >/dev/null 2>&1 || true
git -C "$WT_B" diff > "$OUT_DIR/arm-b.patch"
git -C "$WT_B" diff --stat > "$OUT_DIR/arm-b.diffstat.txt"
echo "Arm B finished in ${DUR_B_MS}ms"
echo ""

python3 - "$OUT_DIR" "$DUR_A_MS" "$DUR_B_MS" <<'PY'
import json
import os
import sys

out_dir = sys.argv[1]
dur_a_ms = int(sys.argv[2])
dur_b_ms = int(sys.argv[3])

# Parse Arm A (OpenCode JSONL)
a_turns = 0
a_tools = 0
a_in = 0
a_out = 0
a_cost = 0.0
a_status = "ok"
a_error = None
a_text_parts = []

jsonl_path = os.path.join(out_dir, "arm-a.jsonl")
if os.path.exists(jsonl_path):
    with open(jsonl_path, "r", encoding="utf-8", errors="replace") as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            try:
                ev = json.loads(line)
            except json.JSONDecodeError:
                continue
            ev_type = ev.get("type", "")
            part = ev.get("part") if isinstance(ev.get("part"), dict) else {}
            if ev_type == "error":
                a_status = "error"
                err_obj = ev.get("error") if isinstance(ev.get("error"), dict) else {}
                a_error = err_obj.get("message") or str(ev.get("error") or "unknown error")
            elif ev_type == "step_start":
                a_turns += 1
            elif ev_type == "tool_use":
                a_tools += 1
            elif ev_type == "text":
                txt = part.get("text") or ev.get("text")
                if isinstance(txt, str):
                    a_text_parts.append(txt)
            elif ev_type == "step_finish":
                tokens = part.get("tokens") if isinstance(part.get("tokens"), dict) else {}
                a_in += int(tokens.get("input", 0) or 0) + int(
                    (tokens.get("cache") or {}).get("read", 0) or 0
                )
                a_out += int(tokens.get("output", 0) or 0)
                a_cost += float(part.get("cost", 0.0) or 0.0)

with open(os.path.join(out_dir, "arm-a.answer.txt"), "w", encoding="utf-8") as f:
    f.write("\n".join(a_text_parts).strip() + "\n")

# Parse Arm B (topos run --json)
b_turns = 0
b_tools = 0
b_in = 0
b_out = 0
b_cost = 0.0
b_status = "unknown"
b_answer = ""

json_path = os.path.join(out_dir, "arm-b.json")
if os.path.exists(json_path):
    try:
        with open(json_path, "r", encoding="utf-8", errors="replace") as f:
            data = json.load(f)
        dur_b_ms = int(data.get("duration_ms", dur_b_ms) or dur_b_ms)
        sess = data.get("session") or {}
        b_status = str(sess.get("status", "unknown"))
        b_turns = int(sess.get("turn", 0) or 0)
        usage = sess.get("usage") or {}
        b_in = int(usage.get("prompt_tokens", 0) or 0)
        b_out = int(usage.get("completion_tokens", 0) or 0)
        b_cost = float(usage.get("cost_usd", 0.0) or 0.0)
        for msg in sess.get("messages") or []:
            if msg.get("role") == "assistant":
                tcs = msg.get("tool_calls") or []
                b_tools += len(tcs)
                if msg.get("content"):
                    b_answer = msg["content"]
    except Exception:
        pass

with open(os.path.join(out_dir, "arm-b.answer.txt"), "w", encoding="utf-8") as f:
    f.write(b_answer.strip() + "\n")

summary = f"""=== Summary ===
| Metric        | Arm A (OpenCode) | Arm B (Topo Code) |
|---------------|------------------|-------------------|
| Status        | {a_status:<16} | {b_status:<17} |
| Duration      | {dur_a_ms/1000:>14.1f}s | {dur_b_ms/1000:>15.1f}s |
| Turns         | {a_turns:>16} | {b_turns:>17} |
| Tool calls    | {a_tools:>16} | {b_tools:>17} |
| Input tokens  | {a_in:>16,} | {b_in:>17,} |
| Output tokens | {a_out:>16,} | {b_out:>17,} |
| Cost (USD)    | ${a_cost:>15.4f} | ${b_cost:>16.4f} |
"""
if a_error:
    summary += f"\nArm A error: {a_error}\n"
b_err_path = os.path.join(out_dir, "arm-b.err.txt")
if os.path.exists(b_err_path):
    with open(b_err_path, "r", encoding="utf-8", errors="replace") as f:
        b_err = f.read().strip()
    if b_err:
        summary += f"\nArm B stderr:\n{b_err}\n"
print(summary)
with open(os.path.join(out_dir, "summary.md"), "w", encoding="utf-8") as f:
    f.write(summary)

print(f"Artifacts saved in: {out_dir}")
print("  - arm-a.answer.txt / arm-b.answer.txt (final responses)")
print("  - arm-a.diffstat.txt / arm-b.diffstat.txt (if edits were made)")
print("  - arm-a.jsonl / arm-b.json (full event & message traces)")
PY
