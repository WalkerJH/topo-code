import React, { useState } from "react";
import styles from "./DiffPane.module.css";
import shared from "./shared.module.css";
import { nodeFile, type NodeDelta, type RawFileDiff, type StructuralHunk } from "./types";

interface DiffPaneProps {
  node: NodeDelta | null;
  unmapped: RawFileDiff | null;
  impactedCallerCount: number;
  onOpenNeighborhood: (nodeId: string) => void;
}

export const DiffPane: React.FC<DiffPaneProps> = ({
  node,
  unmapped,
  impactedCallerCount,
  onOpenNeighborhood,
}) => {
  const [forceRaw, setForceRaw] = useState(false);

  if (unmapped) {
    return (
      <main className={shared.main}>
        <div className={styles.nodeHeader}>
          <div>
            <h2>{unmapped.file}</h2>
            <span className={shared.pill}>unmapped: {unmapped.reason}</span>
            <span className={shared.pill}>
              +{unmapped.added_lines} / -{unmapped.removed_lines}
            </span>
          </div>
        </div>
        <UnifiedDiffBlock diff={unmapped.unified_diff} />
      </main>
    );
  }

  if (!node) {
    return (
      <main className={`${shared.main} ${shared.empty}`}>
        <p>Select a symbol from the sidebar to inspect its diff.</p>
      </main>
    );
  }

  const hasStructural =
    !forceRaw &&
    node.recommended_view === "structural" &&
    (node.structural_hunks?.length ?? 0) > 0;

  const file = nodeFile(node);

  return (
    <main className={shared.main}>
      <div className={styles.nodeHeader}>
        <div>
          <div className={styles.nodeTitleRow}>
            <h2>{node.qualified_name}</h2>
            <span className={shared.pill}>{node.visibility}</span>
            <span className={shared.pill}>{node.subkind ?? node.kind}</span>
          </div>
          <div className={styles.metaRow}>
            <span className={shared.filepath}>{file}</span>
            {node.ops.map((op) => (
              <span key={op} className={`${shared.pill} ${shared.pillOp}`}>
                {op}
              </span>
            ))}
          </div>
        </div>

        <div className={styles.headerActions}>
          <button
            className={`${shared.btn} ${shared.btnSecondary}`}
            onClick={() => onOpenNeighborhood(node.id)}
          >
            Neighbors{" "}
            {impactedCallerCount > 0 ? `(${impactedCallerCount} callers)` : ""}
          </button>
          <button
            className={`${shared.btn} ${forceRaw ? shared.btnActive : shared.btnSecondary}`}
            onClick={() => setForceRaw((v) => !v)}
          >
            {forceRaw ? "Auto View" : "Raw Diff"}
          </button>
        </div>
      </div>

      {hasStructural ? (
        <div className={styles.structuralList}>
          {node.structural_hunks!.map((hunk, i) => (
            <StructuralHunkCard key={i} hunk={hunk} />
          ))}
        </div>
      ) : (
        <UnifiedDiffBlock diff={node.text_diff ?? "(no text diff available)"} />
      )}
    </main>
  );
};

export const StructuralHunkCard: React.FC<{ hunk: StructuralHunk }> = ({ hunk }) => {
  switch (hunk.op) {
    case "wrapper":
      return (
        <div className={`${styles.hunkCard} ${styles.hunkWrapper}`}>
          <div className={styles.hunkLabel}>
            <span className={`${styles.hunkBadge} ${styles.hunkBadgeWrapper}`}>Wrapped</span>
            <span className={styles.hunkMeta}>
              <code>{hunk.wrapper_kind}</code> · {formatLineRange(hunk.outer_lines)}
            </span>
          </div>
          <div className={styles.hunkUnchangedPill}>
            Preserved {hunk.preserved_line_count} unchanged lines (before{" "}
            {hunk.preserved_before_lines[0]}–{hunk.preserved_before_lines[1]} →
            after {hunk.preserved_after_lines[0]}–
            {hunk.preserved_after_lines[1]})
          </div>
        </div>
      );
    case "unwrapper":
      return (
        <div className={`${styles.hunkCard} ${styles.hunkWrapper}`}>
          <div className={styles.hunkLabel}>
            <span className={`${styles.hunkBadge} ${styles.hunkBadgeWrapper}`}>Unwrapped</span>
            <span className={styles.hunkMeta}>
              <code>{hunk.removed_wrapper_kind}</code>
            </span>
          </div>
          <div className={styles.hunkUnchangedPill}>
            Preserved {hunk.preserved_line_count} unchanged lines
          </div>
        </div>
      );
    case "unchanged_block":
      return (
        <div className={`${styles.hunkCard} ${styles.hunkUnchanged}`}>
          Unchanged block · {hunk.line_count} lines (before{" "}
          {hunk.before_lines[0]}–{hunk.before_lines[1]} → after{" "}
          {hunk.after_lines[0]}–{hunk.after_lines[1]})
        </div>
      );
    case "inserted":
      return (
        <div className={`${styles.hunkCard} ${styles.hunkInserted}`}>
          <div className={styles.hunkLabel}>
            <span className={`${styles.hunkBadge} ${styles.hunkBadgeInserted}`}>Inserted</span>
            <span className={styles.hunkMeta}>{formatLineRange(hunk.after_lines)}</span>
          </div>
          <pre className={shared.codeBlock}>{hunk.snippet}</pre>
        </div>
      );
    case "deleted":
      return (
        <div className={`${styles.hunkCard} ${styles.hunkDeleted}`}>
          <div className={styles.hunkLabel}>
            <span className={`${styles.hunkBadge} ${styles.hunkBadgeDeleted}`}>Deleted</span>
            <span className={styles.hunkMeta}>{formatLineRange(hunk.before_lines)}</span>
          </div>
          <pre className={shared.codeBlock}>{hunk.snippet}</pre>
        </div>
      );
    case "literal_diff":
      return (
        <div className={`${styles.hunkCard} ${styles.hunkLiteral}`}>
          <div className={styles.hunkLabel}>
            <span className={`${styles.hunkBadge} ${styles.hunkBadgeLiteral}`}>Literal diff</span>
            <span className={styles.hunkMeta}>
              {formatLiteralKind(hunk.node_kind)} · {formatLineRange(hunk.after_lines)}
            </span>
          </div>
          {hunk.context_diff ? (
            <UnifiedDiffBlock diff={hunk.context_diff} />
          ) : (
            <pre className={shared.codeBlock}>{hunk.diff}</pre>
          )}
        </div>
      );
  }
};

function formatLiteralKind(kind: string): string {
  switch (kind) {
    case "string_literal":
      return "string";
    case "raw_string_literal":
      return "raw string";
    case "template_string":
      return "template";
    default:
      return kind;
  }
}

function formatLineRange([start, end]: [number, number]): string {
  return start === end ? `line ${start}` : `lines ${start}–${end}`;
}

type ParsedDiffRow =
  | {
      kind: "add" | "del" | "ctx";
      oldNum: number | null;
      newNum: number | null;
      sign: "+" | "-" | " ";
      text: string;
    }
  | {
      kind: "meta";
      text: string;
    }
  | {
      kind: "gap";
      context: string;
    };

const HUNK_HEADER_RE = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@(.*)$/;

interface ParsedDiffResult {
  rows: ParsedDiffRow[];
  hasOld: boolean;
  hasNew: boolean;
  isStructured: boolean;
  maxLineDigits: number;
  inlineHighlights: Map<number, [number, number]>;
}

const DIFF_CACHE_LIMIT = 1500;
const parsedDiffCache = new Map<string, ParsedDiffResult>();

function getParsedDiff(diff: string): ParsedDiffResult {
  const cached = parsedDiffCache.get(diff);
  if (cached) return cached;

  const parsed = parseUnifiedDiff(diff);
  const inlineHighlights = parsed.isStructured
    ? computeInlineHighlights(parsed.rows)
    : new Map<number, [number, number]>();

  const result: ParsedDiffResult = {
    ...parsed,
    inlineHighlights,
  };

  if (parsedDiffCache.size >= DIFF_CACHE_LIMIT) {
    const oldestKey = parsedDiffCache.keys().next().value;
    if (oldestKey !== undefined) {
      parsedDiffCache.delete(oldestKey);
    }
  }
  parsedDiffCache.set(diff, result);
  return result;
}

function parseUnifiedDiff(diff: string): {
  rows: ParsedDiffRow[];
  hasOld: boolean;
  hasNew: boolean;
  isStructured: boolean;
  maxLineDigits: number;
} {
  const rawLines = diff.split("\n");
  // Drop single trailing empty element produced by a final newline.
  if (rawLines.length > 0 && rawLines[rawLines.length - 1] === "") {
    rawLines.pop();
  }

  const rows: ParsedDiffRow[] = [];
  let inHunk = false;
  let hunkCount = 0;
  let oldLine = 0;
  let newLine = 0;
  let maxLine = 0;
  let hasOld = false;
  let hasNew = false;

  for (const line of rawLines) {
    if (!inHunk && (line.startsWith("--- ") || line.startsWith("+++ "))) {
      continue;
    }

    const match = HUNK_HEADER_RE.exec(line);
    if (match) {
      oldLine = parseInt(match[1], 10);
      newLine = parseInt(match[3], 10);
      const trailingContext = match[5]?.trim() ?? "";
      if (hunkCount > 0) {
        rows.push({ kind: "gap", context: trailingContext });
      }
      hunkCount += 1;
      inHunk = true;
      continue;
    }

    if (!inHunk) {
      continue;
    }

    if (line.startsWith("+")) {
      rows.push({
        kind: "add",
        oldNum: null,
        newNum: newLine,
        sign: "+",
        text: line.slice(1),
      });
      if (newLine > maxLine) maxLine = newLine;
      newLine += 1;
      hasNew = true;
    } else if (line.startsWith("-")) {
      rows.push({
        kind: "del",
        oldNum: oldLine,
        newNum: null,
        sign: "-",
        text: line.slice(1),
      });
      if (oldLine > maxLine) maxLine = oldLine;
      oldLine += 1;
      hasOld = true;
    } else if (line.startsWith(" ")) {
      rows.push({
        kind: "ctx",
        oldNum: oldLine,
        newNum: newLine,
        sign: " ",
        text: line.slice(1),
      });
      if (oldLine > maxLine) maxLine = oldLine;
      if (newLine > maxLine) maxLine = newLine;
      oldLine += 1;
      newLine += 1;
      hasOld = true;
      hasNew = true;
    } else if (line.startsWith("\\")) {
      rows.push({ kind: "meta", text: line });
    } else {
      rows.push({
        kind: "ctx",
        oldNum: oldLine,
        newNum: newLine,
        sign: " ",
        text: line,
      });
      if (oldLine > maxLine) maxLine = oldLine;
      if (newLine > maxLine) maxLine = newLine;
      oldLine += 1;
      newLine += 1;
      hasOld = true;
      hasNew = true;
    }
  }

  return {
    rows,
    hasOld,
    hasNew,
    isStructured: hunkCount > 0,
    maxLineDigits: Math.max(3, String(maxLine).length),
  };
}

function computeInlineHighlights(
  rows: ParsedDiffRow[],
): Map<number, [number, number]> {
  const highlights = new Map<number, [number, number]>();
  let i = 0;

  while (i < rows.length) {
    if (rows[i].kind !== "del") {
      i += 1;
      continue;
    }

    const delStart = i;
    while (i < rows.length && rows[i].kind === "del") {
      i += 1;
    }
    const delCount = i - delStart;

    const addStart = i;
    while (i < rows.length && rows[i].kind === "add") {
      i += 1;
    }
    const addCount = i - addStart;

    if (delCount > 0 && delCount === addCount) {
      for (let k = 0; k < delCount; k += 1) {
        const delRow = rows[delStart + k];
        const addRow = rows[addStart + k];
        if (delRow.kind !== "del" || addRow.kind !== "add") continue;

        const oldText = delRow.text;
        const newText = addRow.text;
        if (oldText === newText) continue;

        let prefix = 0;
        const minLen = Math.min(oldText.length, newText.length);
        while (prefix < minLen && oldText[prefix] === newText[prefix]) {
          prefix += 1;
        }

        let suffix = 0;
        while (
          suffix < minLen - prefix &&
          oldText[oldText.length - 1 - suffix] ===
            newText[newText.length - 1 - suffix]
        ) {
          suffix += 1;
        }

        // Skip highlighting when the entire line changed with no shared context.
        if (prefix === 0 && suffix === 0) continue;

        const delEnd = oldText.length - suffix;
        const addEnd = newText.length - suffix;
        if (delEnd > prefix) {
          highlights.set(delStart + k, [prefix, delEnd]);
        }
        if (addEnd > prefix) {
          highlights.set(addStart + k, [prefix, addEnd]);
        }
      }
    }
  }

  return highlights;
}

function renderDiffCode(
  text: string,
  highlight: [number, number] | undefined,
  kind: "add" | "del" | "ctx",
): React.ReactNode {
  if (!text) return " ";
  if (!highlight || kind === "ctx") return text;

  const [start, end] = highlight;
  const cls = kind === "add" ? styles.diffInlineAdd : styles.diffInlineDel;
  return (
    <>
      {text.slice(0, start)}
      <span className={cls}>{text.slice(start, end)}</span>
      {text.slice(end)}
    </>
  );
}

export const UnifiedDiffBlock: React.FC<{ diff: string }> = React.memo(({ diff }) => {
  const { rows, hasOld, hasNew, isStructured, maxLineDigits, inlineHighlights } =
    getParsedDiff(diff);

  if (!isStructured) {
    return <pre className={`${styles.unifiedDiff} ${styles.unifiedDiffPlain}`}>{diff}</pre>;
  }

  const showOld = hasOld;
  const showNew = hasNew || !hasOld;
  const rowLayoutClass =
    showOld && showNew ? styles.diffRowTwoLn : styles.diffRowOneLn;

  return (
    <div className={styles.unifiedDiff}>
      <div
        className={styles.unifiedDiffRows}
        style={{ "--ln-ch": maxLineDigits } as React.CSSProperties}
      >
        {rows.map((row, i) => {
          if (row.kind === "gap") {
            return (
              <div key={i} className={styles.diffGapCell}>
                <span className={styles.diffGapDots}>···</span>
                {row.context && (
                  <span className={styles.diffGapContext}>{row.context}</span>
                )}
              </div>
            );
          }

          if (row.kind === "meta") {
            return (
              <div key={i} className={styles.diffMetaCell}>
                {row.text}
              </div>
            );
          }

          const cls =
            row.kind === "add"
              ? styles.diffAdd
              : row.kind === "del"
                ? styles.diffDel
                : styles.diffCtx;

          return (
            <div key={i} className={`${styles.diffRow} ${rowLayoutClass} ${cls}`}>
              {showOld && (
                <span className={styles.diffLn}>{row.oldNum ?? ""}</span>
              )}
              {showNew && (
                <span className={styles.diffLn}>{row.newNum ?? ""}</span>
              )}
              <span className={styles.diffSign}>{row.sign}</span>
              <span className={styles.diffCode}>
                {renderDiffCode(row.text, inlineHighlights.get(i), row.kind)}
              </span>
            </div>
          );
        })}
      </div>
    </div>
  );
});
