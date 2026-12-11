import React, { useMemo, useState } from "react";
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

  const hasStructuralToggle =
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
          {hasStructuralToggle && (
            <button
              className={`${shared.btn} ${forceRaw ? shared.btnActive : shared.btnSecondary}`}
              onClick={() => setForceRaw((v) => !v)}
            >
              {forceRaw ? "Auto View" : "Raw Diff"}
            </button>
          )}
        </div>
      </div>

      <NodeDiffContent node={node} useRaw={forceRaw} />
    </main>
  );
};

export interface FoldedRange {
  id: string;
  label: string;
  beforeLines: [number, number];
  afterLines: [number, number];
}

function hunksEmbedFullDiff(hunks: StructuralHunk[]): boolean {
  return (
    hunks.length > 0 &&
    hunks.every((h) => h.op === "literal_diff" && Boolean(h.context_diff))
  );
}

function extractFoldedRanges(hunks: StructuralHunk[]): FoldedRange[] {
  const ranges: FoldedRange[] = [];
  hunks.forEach((hunk, i) => {
    if (hunk.op === "wrapper") {
      ranges.push({
        id: `wrapper-${i}`,
        label: `re-indented inside ${hunk.wrapper_kind}`,
        beforeLines: hunk.preserved_before_lines,
        afterLines: hunk.preserved_after_lines,
      });
    } else if (hunk.op === "unwrapper") {
      ranges.push({
        id: `unwrapper-${i}`,
        label: `unwrapped from ${hunk.removed_wrapper_kind}`,
        beforeLines: hunk.preserved_before_lines,
        afterLines: hunk.preserved_after_lines,
      });
    }
  });
  return ranges;
}

export const NodeDiffContent: React.FC<{
  node: NodeDelta;
  useRaw: boolean;
}> = ({ node, useRaw }) => {
  const hunks = node.structural_hunks ?? [];
  const hasStructural =
    !useRaw && node.recommended_view === "structural" && hunks.length > 0;

  if (!hasStructural) {
    return (
      <UnifiedDiffBlock
        diff={node.text_diff ?? "(no text diff available)"}
        foldReindents={!useRaw}
      />
    );
  }

  const foldedRanges = extractFoldedRanges(hunks);

  return (
    <div className={styles.structuralList}>
      {hunks.map((hunk, i) => (
        <StructuralHunkCard key={i} hunk={hunk} />
      ))}
      {!hunksEmbedFullDiff(hunks) && node.text_diff && (
        <UnifiedDiffBlock
          diff={node.text_diff}
          foldedRanges={foldedRanges}
          foldReindents={true}
        />
      )}
    </div>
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

type CodeDiffRow = Extract<ParsedDiffRow, { kind: "add" | "del" | "ctx" }>;

interface FoldExpandedRow {
  oldNum: number | null;
  newNum: number | null;
  sign: string;
  text: string;
}

type DisplayItem =
  | { type: "row"; rowIndex: number; row: ParsedDiffRow; dimmedReindent?: boolean }
  | {
      type: "fold";
      id: string;
      label: string;
      lineCount: number;
      beforeLines: [number, number] | null;
      afterLines: [number, number] | null;
      expandedRows: FoldExpandedRow[];
    };

function isNonTrivialLine(text: string): boolean {
  const trimmed = text.trim();
  return trimmed.length > 0 && !/^[{}()[\];,]+$/.test(trimmed);
}

function findTrimmedSubslice(haystack: CodeDiffRow[], needle: CodeDiffRow[]): number {
  if (needle.length === 0 || needle.length > haystack.length) return -1;
  for (let start = 0; start <= haystack.length - needle.length; start += 1) {
    let matches = true;
    for (let k = 0; k < needle.length; k += 1) {
      if (haystack[start + k].text.trim() !== needle[k].text.trim()) {
        matches = false;
        break;
      }
    }
    if (matches) return start;
  }
  return -1;
}

function buildPairedExpandedRows(
  beforeRows: CodeDiffRow[],
  afterRows: CodeDiffRow[],
): FoldExpandedRow[] {
  if (beforeRows.length === afterRows.length) {
    return afterRows.map((a, k) => ({
      oldNum: beforeRows[k].oldNum,
      newNum: a.newNum,
      sign: "~",
      text: a.text,
    }));
  }
  return afterRows.map((a) => ({
    oldNum: a.oldNum,
    newNum: a.newNum,
    sign: "~",
    text: a.text,
  }));
}

function lineSpanOf(
  rows: CodeDiffRow[],
  pick: (r: CodeDiffRow) => number | null,
): [number, number] | null {
  let min: number | null = null;
  let max: number | null = null;
  for (const r of rows) {
    const n = pick(r);
    if (n === null) continue;
    if (min === null || n < min) min = n;
    if (max === null || n > max) max = n;
  }
  return min !== null && max !== null ? [min, max] : null;
}

function buildDisplayItems(
  rows: ParsedDiffRow[],
  foldedRanges: FoldedRange[] | undefined,
  foldReindents: boolean,
): DisplayItem[] {
  const suppressed = new Set<number>();
  const dimmed = new Set<number>();
  const foldAtIndex = new Map<number, Extract<DisplayItem, { type: "fold" }>>();

  // 1. Fold explicit preserved ranges (wrapper / unwrapper).
  if (foldedRanges && foldedRanges.length > 0) {
    for (const range of foldedRanges) {
      const [bStart, bEnd] = range.beforeLines;
      const [aStart, aEnd] = range.afterLines;
      const beforeIndices: number[] = [];
      const afterIndices: number[] = [];

      rows.forEach((row, idx) => {
        if (suppressed.has(idx) || foldAtIndex.has(idx)) return;
        if (
          row.kind === "del" &&
          row.oldNum !== null &&
          row.oldNum >= bStart &&
          row.oldNum <= bEnd
        ) {
          beforeIndices.push(idx);
        } else if (
          (row.kind === "add" || row.kind === "ctx") &&
          row.newNum !== null &&
          row.newNum >= aStart &&
          row.newNum <= aEnd
        ) {
          afterIndices.push(idx);
        }
      });

      if (afterIndices.length === 0) continue;

      const beforeRows = beforeIndices.map((idx) => rows[idx] as CodeDiffRow);
      const afterRows = afterIndices.map((idx) => rows[idx] as CodeDiffRow);

      for (const idx of beforeIndices) suppressed.add(idx);
      const anchor = afterIndices[0];
      for (let k = 1; k < afterIndices.length; k += 1) {
        suppressed.add(afterIndices[k]);
      }

      foldAtIndex.set(anchor, {
        type: "fold",
        id: range.id,
        label: range.label,
        lineCount: afterRows.length,
        beforeLines: range.beforeLines,
        afterLines: range.afterLines,
        expandedRows: buildPairedExpandedRows(beforeRows, afterRows),
      });
    }
  }

  // 2. Detect whitespace-only re-indented blocks in remaining del/add runs.
  if (foldReindents) {
    let i = 0;
    let autoFoldSeq = 0;

    while (i < rows.length) {
      if (rows[i].kind !== "del" || suppressed.has(i) || foldAtIndex.has(i)) {
        i += 1;
        continue;
      }

      const delIndices: number[] = [];
      while (
        i < rows.length &&
        rows[i].kind === "del" &&
        !suppressed.has(i) &&
        !foldAtIndex.has(i)
      ) {
        delIndices.push(i);
        i += 1;
      }

      const addIndices: number[] = [];
      while (
        i < rows.length &&
        rows[i].kind === "add" &&
        !suppressed.has(i) &&
        !foldAtIndex.has(i)
      ) {
        addIndices.push(i);
        i += 1;
      }

      if (delIndices.length === 0 || addIndices.length === 0) continue;

      const delRows = delIndices.map((idx) => rows[idx] as CodeDiffRow);
      const addRows = addIndices.map((idx) => rows[idx] as CodeDiffRow);

      if (delRows.length === addRows.length) {
        const allTrimmedEqual = delRows.every(
          (d, k) => d.text.trim() === addRows[k].text.trim(),
        );
        if (allTrimmedEqual) {
          const nonTrivial = delRows.filter((d) => isNonTrivialLine(d.text)).length;
          if (delRows.length >= 3 && nonTrivial >= 2) {
            for (const idx of delIndices) suppressed.add(idx);
            const anchor = addIndices[0];
            for (let k = 1; k < addIndices.length; k += 1) {
              suppressed.add(addIndices[k]);
            }
            foldAtIndex.set(anchor, {
              type: "fold",
              id: `reindent-${autoFoldSeq++}`,
              label: "re-indented",
              lineCount: addRows.length,
              beforeLines: lineSpanOf(delRows, (r) => r.oldNum),
              afterLines: lineSpanOf(addRows, (r) => r.newNum),
              expandedRows: buildPairedExpandedRows(delRows, addRows),
            });
          } else {
            for (const idx of delIndices) dimmed.add(idx);
            for (const idx of addIndices) dimmed.add(idx);
          }
        }
      } else if (delRows.length >= 3 && addRows.length > delRows.length) {
        const nonTrivial = delRows.filter((d) => isNonTrivialLine(d.text)).length;
        const pos = nonTrivial >= 2 ? findTrimmedSubslice(addRows, delRows) : -1;
        if (pos !== -1) {
          const matchedAddIndices = addIndices.slice(pos, pos + delRows.length);
          const matchedAddRows = addRows.slice(pos, pos + delRows.length);
          for (const idx of delIndices) suppressed.add(idx);
          const anchor = matchedAddIndices[0];
          for (let k = 1; k < matchedAddIndices.length; k += 1) {
            suppressed.add(matchedAddIndices[k]);
          }
          foldAtIndex.set(anchor, {
            type: "fold",
            id: `reindent-${autoFoldSeq++}`,
            label: "re-indented (whitespace only)",
            lineCount: matchedAddRows.length,
            beforeLines: lineSpanOf(delRows, (r) => r.oldNum),
            afterLines: lineSpanOf(matchedAddRows, (r) => r.newNum),
            expandedRows: buildPairedExpandedRows(delRows, matchedAddRows),
          });
        }
      } else if (addRows.length >= 3 && delRows.length > addRows.length) {
        const nonTrivial = addRows.filter((a) => isNonTrivialLine(a.text)).length;
        const pos = nonTrivial >= 2 ? findTrimmedSubslice(delRows, addRows) : -1;
        if (pos !== -1) {
          const matchedDelIndices = delIndices.slice(pos, pos + addRows.length);
          const matchedDelRows = delRows.slice(pos, pos + addRows.length);
          for (const idx of matchedDelIndices) suppressed.add(idx);
          const anchor = addIndices[0];
          for (let k = 1; k < addIndices.length; k += 1) {
            suppressed.add(addIndices[k]);
          }
          foldAtIndex.set(anchor, {
            type: "fold",
            id: `reindent-${autoFoldSeq++}`,
            label: "re-indented (whitespace only)",
            lineCount: addRows.length,
            beforeLines: lineSpanOf(matchedDelRows, (r) => r.oldNum),
            afterLines: lineSpanOf(addRows, (r) => r.newNum),
            expandedRows: buildPairedExpandedRows(matchedDelRows, addRows),
          });
        }
      }
    }
  }

  const items: DisplayItem[] = [];
  rows.forEach((row, idx) => {
    const fold = foldAtIndex.get(idx);
    if (fold) {
      items.push(fold);
      return;
    }
    if (suppressed.has(idx)) return;
    items.push({
      type: "row",
      rowIndex: idx,
      row,
      dimmedReindent: dimmed.has(idx),
    });
  });

  return items;
}

export const UnifiedDiffBlock: React.FC<{
  diff: string;
  foldedRanges?: FoldedRange[];
  foldReindents?: boolean;
}> = React.memo(({ diff, foldedRanges, foldReindents = true }) => {
  const { rows, hasOld, hasNew, isStructured, maxLineDigits, inlineHighlights } =
    getParsedDiff(diff);
  const [foldState, setFoldState] = useState<{
    diff: string;
    open: Record<string, boolean>;
  }>({ diff, open: {} });
  const expandedFolds = foldState.diff === diff ? foldState.open : {};

  const displayItems = useMemo(
    () =>
      isStructured
        ? buildDisplayItems(rows, foldedRanges, foldReindents)
        : [],
    [isStructured, rows, foldedRanges, foldReindents],
  );

  if (!isStructured) {
    return <pre className={`${styles.unifiedDiff} ${styles.unifiedDiffPlain}`}>{diff}</pre>;
  }

  const showOld = hasOld;
  const showNew = hasNew || !hasOld;
  const rowLayoutClass =
    showOld && showNew ? styles.diffRowTwoLn : styles.diffRowOneLn;

  const toggleFold = (id: string) => {
    setFoldState((prev) => {
      const current = prev.diff === diff ? prev.open : {};
      return { diff, open: { ...current, [id]: !current[id] } };
    });
  };

  return (
    <div className={styles.unifiedDiff}>
      <div
        className={styles.unifiedDiffRows}
        style={{ "--ln-ch": maxLineDigits } as React.CSSProperties}
      >
        {displayItems.map((item) => {
          if (item.type === "fold") {
            const isExpanded = Boolean(expandedFolds[item.id]);
            const rangeMeta =
              item.beforeLines && item.afterLines
                ? ` · lines ${item.beforeLines[0]}–${item.beforeLines[1]} → ${item.afterLines[0]}–${item.afterLines[1]}`
                : "";
            return (
              <React.Fragment key={item.id}>
                <button
                  type="button"
                  className={styles.diffFoldBtn}
                  onClick={() => toggleFold(item.id)}
                  aria-expanded={isExpanded}
                >
                  <span className={styles.diffFoldChevron}>
                    {isExpanded ? "▾" : "▸"}
                  </span>
                  <span className={styles.diffFoldCount}>
                    {item.lineCount} unchanged {item.lineCount === 1 ? "line" : "lines"}
                  </span>
                  <span className={styles.diffFoldLabel}>
                    {item.label}
                    {rangeMeta}
                  </span>
                </button>
                {isExpanded &&
                  item.expandedRows.map((er, k) => (
                    <div
                      key={`${item.id}-${k}`}
                      className={`${styles.diffRow} ${rowLayoutClass} ${styles.diffReindent}`}
                    >
                      {showOld && (
                        <span className={styles.diffLn}>{er.oldNum ?? ""}</span>
                      )}
                      {showNew && (
                        <span className={styles.diffLn}>{er.newNum ?? ""}</span>
                      )}
                      <span className={styles.diffSign}>{er.sign}</span>
                      <span className={styles.diffCode}>{er.text || " "}</span>
                    </div>
                  ))}
              </React.Fragment>
            );
          }

          const { row, rowIndex, dimmedReindent } = item;

          if (row.kind === "gap") {
            return (
              <div key={rowIndex} className={styles.diffGapCell}>
                <span className={styles.diffGapDots}>···</span>
                {row.context && (
                  <span className={styles.diffGapContext}>{row.context}</span>
                )}
              </div>
            );
          }

          if (row.kind === "meta") {
            return (
              <div key={rowIndex} className={styles.diffMetaCell}>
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
            <div
              key={rowIndex}
              className={`${styles.diffRow} ${rowLayoutClass} ${cls} ${dimmedReindent ? styles.diffDimmed : ""}`}
            >
              {showOld && (
                <span className={styles.diffLn}>{row.oldNum ?? ""}</span>
              )}
              {showNew && (
                <span className={styles.diffLn}>{row.newNum ?? ""}</span>
              )}
              <span className={styles.diffSign}>{row.sign}</span>
              <span className={styles.diffCode}>
                {renderDiffCode(
                  row.text,
                  dimmedReindent ? undefined : inlineHighlights.get(rowIndex),
                  row.kind,
                )}
              </span>
            </div>
          );
        })}
      </div>
    </div>
  );
});
