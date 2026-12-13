#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'EOF'
Usage: scripts/probe-tools.sh [OPTIONS]

Run a 5-probe behavioral suite against `topos run` to validate whether agents
use Topos-specific capabilities (`read(symbol)`, `grep(symbol: true)`,
truncated `File symbols` outlines, `repo_outline`, and `<boundary_warning>`).

Probes:
  read-symbol     Symbol lookup without file path
  grep-symbol     Import-scoped callers/references on a noisy symbol
  truncated-read  Jumping to a symbol past line 400 in a large file
  outline-arch    Cross-crate architecture trace using <repo_outline>/repo_outline
  boundary-edit   Signature change in a temp worktree to trigger <boundary_warning>

Options:
  --repo <path>       Target git repository (default: current git repo)
  --model <id>        OpenRouter model ID without "openrouter/" prefix
                      (default: anthropic/claude-sonnet-4.5)
  --max-turns <n>     Max turns per probe (default: 20)
  --only <probe>      Run only the named probe
  --no-outline        Disable spawn-time <repo_outline>
  -h, --help          Show this help message
EOF
}

REPO_ROOT="$(git rev-parse --show-toplevel)"
TARGET_REPO="$REPO_ROOT"
MODEL="anthropic/claude-sonnet-4.5"
MAX_TURNS=20
ONLY_PROBE=""
NO_OUTLINE=0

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
    --only)
      ONLY_PROBE="$2"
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
      echo "Unexpected argument: $1" >&2
      usage >&2
      exit 1
      ;;
  esac
done

TOPOS_BIN="$REPO_ROOT/target/release/topos"
echo "Building release topos binary..."
CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}" cargo build --release -p topos-cli --manifest-path "$REPO_ROOT/Cargo.toml" >/dev/null

RUN_ID="$(date +%Y%m%d-%H%M%S)"
OUT_DIR="/tmp/opencode/topos-probes-$RUN_ID"
mkdir -p "$OUT_DIR"

WT_EDIT="$OUT_DIR/wt-boundary-edit"
cleanup() {
  if [ -d "$WT_EDIT" ]; then
    git -C "$TARGET_REPO" worktree remove --force "$WT_EDIT" 2>/dev/null || true
  fi
}
trap cleanup EXIT

export CARGO_TARGET_DIR="$TARGET_REPO/target"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"

PROBE_NAMES=(
  "read-symbol"
  "grep-symbol"
  "truncated-read"
  "outline-arch"
  "boundary-edit"
)

probe_prompt() {
  case "$1" in
    read-symbol)
      echo "Explain how \`extract_boundary_warnings\` decides when to emit a warning, and list its callers. Do not modify any files."
      ;;
    grep-symbol)
      echo "Find all callers and type references of \`NodeKind\` across the repository, grouped by file. Do not modify any files."
      ;;
    truncated-read)
      echo "In \`crates/topos-agent/src/tools.rs\`, inspect \`tool_repo_outline\` and explain what options it supports and how it handles line budgets. Do not modify any files."
      ;;
    outline-arch)
      echo "How does a \`SystemDelta\` flow from \`topos-core\` to the \`topo-code\` UI? Cite exact files and symbols. Do not modify any files."
      ;;
    boundary-edit)
      echo "In \`crates/topos-agent/src/hooks.rs\`, add a \`min_callers: usize\` parameter to \`extract_boundary_warnings\` so callers can skip warnings below that threshold, and update any affected callers so \`cargo check -p topos-agent\` passes."
      ;;
  esac
}

echo "=== Topos Tool Adoption Probes ($RUN_ID) ==="
echo "Repo:   $TARGET_REPO"
echo "Model:  $MODEL"
echo "Output: $OUT_DIR"
echo ""

RAN_ANY=0
for name in "${PROBE_NAMES[@]}"; do
  if [ -n "$ONLY_PROBE" ] && [ "$name" != "$ONLY_PROBE" ]; then
    continue
  fi
  RAN_ANY=1

  PROBE_REPO="$TARGET_REPO"
  if [ "$name" = "boundary-edit" ]; then
    git -C "$TARGET_REPO" worktree add --detach "$WT_EDIT" HEAD >/dev/null
    PROBE_REPO="$WT_EDIT"
  fi

  PROMPT="$(probe_prompt "$name")"
  ARGS=(
    run
    --repo "$PROBE_REPO"
    --model "$MODEL"
    --max-turns "$MAX_TURNS"
    --json
  )
  if [ "$NO_OUTLINE" -eq 1 ]; then
    ARGS+=(--no-outline)
  fi

  echo "--- Running probe: $name ---"
  "$TOPOS_BIN" "${ARGS[@]}" "$PROMPT" > "$OUT_DIR/$name.json" 2> "$OUT_DIR/$name.err.txt" || true

  if [ "$name" = "boundary-edit" ]; then
    git -C "$WT_EDIT" diff --stat > "$OUT_DIR/$name.diffstat.txt" 2>/dev/null || true
    git -C "$TARGET_REPO" worktree remove --force "$WT_EDIT" 2>/dev/null || true
  fi
done

if [ "$RAN_ANY" -eq 0 ]; then
  echo "Unknown probe: $ONLY_PROBE" >&2
  exit 1
fi

echo ""
python3 - "$OUT_DIR" <<'PY'
import glob
import json
import os
import sys

out_dir = sys.argv[1]
files = sorted(glob.glob(os.path.join(out_dir, "*.json")))

header = (
    f"{'Probe':<15} | {'Status':<9} | {'Turns':>5} | {'Time':>6} | "
    f"{'read(sym)':>9} | {'read(path)':>10} | {'find_refs':>9} | {'grep(txt)':>9} | "
    f"{'outline':>7} | {'shell':>5} | {'Cost':>8}"
)
sep = "-" * len(header)
lines = [header, sep]

for path in files:
    probe = os.path.basename(path)[:-5]
    status = "parse_err"
    turns = 0
    dur_s = 0.0
    cost = 0.0
    read_sym = 0
    read_path = 0
    find_refs = 0
    grep_txt = 0
    outline = 0
    shell = 0

    try:
        with open(path, "r", encoding="utf-8", errors="replace") as f:
            data = json.load(f)
        dur_s = float(data.get("duration_ms", 0) or 0) / 1000.0
        sess = data.get("session") or {}
        status = str(sess.get("status", "unknown"))
        turns = int(sess.get("turn", 0) or 0)
        usage = sess.get("usage") or {}
        cost = float(usage.get("cost_usd", 0.0) or 0.0)

        for msg in sess.get("messages") or []:
            if msg.get("role") != "assistant":
                continue
            for tc in msg.get("tool_calls") or []:
                fn = tc.get("function") or {}
                name = fn.get("name", "")
                raw_args = fn.get("arguments") or "{}"
                try:
                    args = json.loads(raw_args) if isinstance(raw_args, str) else (raw_args or {})
                except Exception:
                    args = {}

                if name == "read":
                    if isinstance(args.get("symbol"), str) and args["symbol"].strip():
                        read_sym += 1
                    else:
                        read_path += 1
                elif name == "find_references":
                    find_refs += 1
                elif name == "grep":
                    if args.get("symbol") is True:
                        find_refs += 1
                    else:
                        grep_txt += 1
                elif name == "repo_outline":
                    outline += 1
                elif name == "shell":
                    shell += 1
    except Exception:
        pass

    lines.append(
        f"{probe:<15} | {status:<9} | {turns:>5} | {dur_s:>5.1f}s | "
        f"{read_sym:>9} | {read_path:>10} | {find_refs:>9} | {grep_txt:>9} | "
        f"{outline:>7} | {shell:>5} | ${cost:>7.4f}"
    )

report = "\n".join(lines)
print(report)
with open(os.path.join(out_dir, "summary.txt"), "w", encoding="utf-8") as f:
    f.write(report + "\n")
print(f"\nTraces & summary saved in: {out_dir}")
PY
