import {
  ArrowDown,
  ArrowUp,
  ArrowUpRight,
  ChevronsUpDown,
  Ellipsis,
} from "lucide-react";
import React, { useMemo, useState } from "react";
import styles from "./DiffPane.module.css";
import { Button } from "./primitives/Button";
import { Chevron } from "./primitives/Chevron";
import { CodeBlock } from "./primitives/CodeBlock";
import { EmptyState } from "./primitives/EmptyState";
import { Pill } from "./primitives/Pill";
import shared from "./shared.module.css";
import { languageFromPath, renderHighlightedCode } from "./syntaxHighlight";
import { ICON_SIZE } from "./tokens";
import {
  type NodeDelta,
  nodeExtractedFrom,
  nodeFile,
  type RawFileDiff,
  type StructuralHunk,
} from "./types";

export type LoadContextFn = (
  file: string,
  startLine: number,
  endLine: number,
) => Promise<string[]>;

export interface SymbolLineSpan {
  file: string;
  startLine: number;
  endLine: number;
}

interface DiffPaneProps {
  node: NodeDelta | null;
  unmapped: RawFileDiff | null;
  impactedCallerCount: number;
  nodeById?: Map<string, NodeDelta>;
  onJumpToNode?: (nodeId: string) => void;
  onOpenNeighborhood: (nodeId: string) => void;
  onLoadContext?: LoadContextFn;
}

export const DiffPane: React.FC<DiffPaneProps> = ({
  node,
  unmapped,
  impactedCallerCount,
  onJumpToNode,
  onOpenNeighborhood,
  onLoadContext,
}) => {
  const [forceRaw, setForceRaw] = useState(false);

  if (unmapped) {
    return (
      <main className={shared.main}>
        <div className={styles.nodeHeader}>
          <div>
            <h2>{unmapped.file}</h2>
            <Pill>unmapped: {unmapped.reason}</Pill>
            <Pill>
              +{unmapped.added_lines} / -{unmapped.removed_lines}
            </Pill>
          </div>
        </div>
        <UnifiedDiffBlock
          diff={unmapped.unified_diff}
          filePath={unmapped.file}
        />
      </main>
    );
  }

  if (!node) {
    return (
      <EmptyState as="main" className={shared.main}>
        <p>Select a symbol from the sidebar to inspect its diff.</p>
      </EmptyState>
    );
  }

  const isReplacement = node.recommended_view === "replacement";
  const hasViewToggle =
    isReplacement ||
    (node.recommended_view === "structural" &&
      (node.structural_hunks?.length ?? 0) > 0);

  const file = nodeFile(node);
  const extractedFrom = nodeExtractedFrom(node);
  const visibleOps = extractedFrom
    ? node.ops.filter((op) => op !== "extracted_from")
    : node.ops;

  return (
    <main className={shared.main}>
      <div className={styles.nodeHeader}>
        <div>
          <div className={styles.nodeTitleRow}>
            <h2>{node.qualified_name}</h2>
            <Pill>{node.visibility}</Pill>
            <Pill>{node.subkind ?? node.kind}</Pill>
          </div>
          <div className={styles.metaRow}>
            <span className={shared.filepath}>{file}</span>
            {visibleOps.map((op) => (
              <Pill key={op} tone="amber">
                {op}
              </Pill>
            ))}
            {extractedFrom &&
              (extractedFrom.in_delta && onJumpToNode ? (
                <button
                  type="button"
                  className={`${styles.extractedFromBadge} ${styles.extractedFromClickable}`}
                  onClick={() => onJumpToNode(extractedFrom.id)}
                  title={`Jump to ${extractedFrom.name}`}
                >
                  <span>
                    Extracted from <strong>{extractedFrom.name}</strong>
                  </span>
                  <ArrowUpRight size={ICON_SIZE.md} aria-hidden="true" />
                </button>
              ) : (
                <span
                  className={styles.extractedFromBadge}
                  title={
                    extractedFrom.in_delta
                      ? `Extracted from ${extractedFrom.name}`
                      : `Extracted from ${extractedFrom.name} (not in delta)`
                  }
                >
                  Extracted from <strong>{extractedFrom.name}</strong>
                </span>
              ))}
          </div>
        </div>

        <div className={styles.headerActions}>
          <Button onClick={() => onOpenNeighborhood(node.id)}>
            Neighbors{" "}
            {impactedCallerCount > 0 ? `(${impactedCallerCount} callers)` : ""}
          </Button>
          {hasViewToggle && (
            <Button
              variant={forceRaw ? "active" : "default"}
              onClick={() => setForceRaw((v) => !v)}
            >
              {isReplacement
                ? forceRaw
                  ? "Split View"
                  : "Unified"
                : forceRaw
                  ? "Auto View"
                  : "Raw Diff"}
            </Button>
          )}
        </div>
      </div>

      <NodeDiffContent
        node={node}
        useRaw={forceRaw}
        onLoadContext={onLoadContext}
      />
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

function structuralHunkKey(hunk: StructuralHunk): string {
  switch (hunk.op) {
    case "wrapper":
      return `wrapper-${hunk.wrapper_kind}-${hunk.outer_lines[0]}-${hunk.outer_lines[1]}`;
    case "unwrapper":
      return `unwrapper-${hunk.removed_wrapper_kind}-${hunk.preserved_before_lines[0]}-${hunk.preserved_after_lines[0]}`;
    case "unchanged_block":
      return `unchanged-${hunk.before_lines[0]}-${hunk.before_lines[1]}-${hunk.after_lines[0]}-${hunk.after_lines[1]}`;
    case "inserted":
      return `inserted-${hunk.after_lines[0]}-${hunk.after_lines[1]}`;
    case "deleted":
      return `deleted-${hunk.before_lines[0]}-${hunk.before_lines[1]}`;
    case "literal_diff":
      return `literal-${hunk.node_kind}-${hunk.before_lines[0]}-${hunk.after_lines[0]}-${hunk.after_lines[1]}`;
  }
}

export const NodeDiffContent: React.FC<{
  node: NodeDelta;
  useRaw: boolean;
  onLoadContext?: LoadContextFn;
}> = React.memo(function NodeDiffContent({ node, useRaw, onLoadContext }) {
  const hunks = node.structural_hunks;
  const file = nodeFile(node);
  const hasStructural =
    !useRaw &&
    node.recommended_view === "structural" &&
    (hunks?.length ?? 0) > 0;
  const useSplit = !useRaw && node.recommended_view === "replacement";
  const afterSpan = node.after_span;
  const symbolSpan: SymbolLineSpan | undefined = useMemo(
    () =>
      afterSpan
        ? {
            file: afterSpan.file,
            startLine: afterSpan.start_line,
            endLine: afterSpan.end_line,
          }
        : undefined,
    [afterSpan],
  );
  const foldedRanges = useMemo(
    () => (hasStructural && hunks ? extractFoldedRanges(hunks) : undefined),
    [hasStructural, hunks],
  );

  if (useSplit) {
    return (
      <SplitDiffBlock
        diff={node.text_diff ?? "(no text diff available)"}
        filePath={file}
      />
    );
  }

  if (!hasStructural || !hunks) {
    return (
      <UnifiedDiffBlock
        diff={node.text_diff ?? "(no text diff available)"}
        filePath={file}
        foldReindents={!useRaw}
        symbolSpan={symbolSpan}
        onLoadContext={onLoadContext}
      />
    );
  }

  return (
    <div className={styles.structuralList}>
      {hunks.map((hunk) => (
        <StructuralHunkCard
          key={structuralHunkKey(hunk)}
          hunk={hunk}
          filePath={file}
        />
      ))}
      {!hunksEmbedFullDiff(hunks) && node.text_diff && (
        <UnifiedDiffBlock
          diff={node.text_diff}
          filePath={file}
          foldedRanges={foldedRanges}
          foldReindents={true}
          symbolSpan={symbolSpan}
          onLoadContext={onLoadContext}
        />
      )}
    </div>
  );
});

export const StructuralHunkCard: React.FC<{
  hunk: StructuralHunk;
  filePath?: string;
}> = React.memo(function StructuralHunkCard({ hunk, filePath }) {
  switch (hunk.op) {
    case "wrapper":
      return (
        <div className={`${styles.hunkCard}`}>
          <div className={styles.hunkLabel}>
            <span className={`${styles.hunkBadge} ${styles.hunkBadgeWrapper}`}>
              Wrapped
            </span>
            <span className={styles.hunkMeta}>
              <code>{hunk.wrapper_kind}</code>
              <span>{formatLineRange(hunk.outer_lines)}</span>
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
        <div className={`${styles.hunkCard}`}>
          <div className={styles.hunkLabel}>
            <span className={`${styles.hunkBadge} ${styles.hunkBadgeWrapper}`}>
              Unwrapped
            </span>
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
          <span>Unchanged block</span>
          <span>
            {hunk.line_count} lines (before {hunk.before_lines[0]}–
            {hunk.before_lines[1]} → after {hunk.after_lines[0]}–
            {hunk.after_lines[1]})
          </span>
        </div>
      );
    case "inserted":
      return (
        <div className={`${styles.hunkCard}`}>
          <div className={styles.hunkLabel}>
            <span className={`${styles.hunkBadge} ${styles.hunkBadgeInserted}`}>
              Inserted
            </span>
            <span className={styles.hunkMeta}>
              {formatLineRange(hunk.after_lines)}
            </span>
          </div>
          <CodeBlock code={hunk.snippet} />
        </div>
      );
    case "deleted":
      return (
        <div className={`${styles.hunkCard}`}>
          <div className={styles.hunkLabel}>
            <span className={`${styles.hunkBadge} ${styles.hunkBadgeDeleted}`}>
              Deleted
            </span>
            <span className={styles.hunkMeta}>
              {formatLineRange(hunk.before_lines)}
            </span>
          </div>
          <CodeBlock code={hunk.snippet} />
        </div>
      );
    case "literal_diff":
      return (
        <div className={`${styles.hunkCard}`}>
          <div className={styles.hunkLabel}>
            <span className={`${styles.hunkBadge} ${styles.hunkBadgeLiteral}`}>
              Literal diff
            </span>
            <span className={styles.hunkMeta}>
              <span>{formatLiteralKind(hunk.node_kind)}</span>
              <span>{formatLineRange(hunk.after_lines)}</span>
            </span>
          </div>
          {hunk.context_diff ? (
            <UnifiedDiffBlock diff={hunk.context_diff} filePath={filePath} />
          ) : (
            <CodeBlock code={hunk.diff} />
          )}
        </div>
      );
  }
});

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
      oldStart: number;
      newStart: number;
      newEnd: number;
    };

const HUNK_HEADER_RE = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@(.*)$/;

interface ParsedDiffResult {
  rows: ParsedDiffRow[];
  hasOld: boolean;
  hasNew: boolean;
  isStructured: boolean;
  maxLineDigits: number;
  firstOldLine: number | null;
  firstNewLine: number | null;
  lastOldNext: number;
  lastNewNext: number;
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
  firstOldLine: number | null;
  firstNewLine: number | null;
  lastOldNext: number;
  lastNewNext: number;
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
  let firstOldLine: number | null = null;
  let firstNewLine: number | null = null;
  let maxLine = 0;
  let hasOld = false;
  let hasNew = false;

  for (const line of rawLines) {
    if (!inHunk && (line.startsWith("--- ") || line.startsWith("+++ "))) {
      continue;
    }

    const match = HUNK_HEADER_RE.exec(line);
    if (match) {
      const nextOld = parseInt(match[1], 10);
      const nextNew = parseInt(match[3], 10);
      const trailingContext = match[5]?.trim() ?? "";
      if (hunkCount === 0) {
        firstOldLine = nextOld;
        firstNewLine = nextNew;
      } else {
        rows.push({
          kind: "gap",
          context: trailingContext,
          oldStart: oldLine,
          newStart: newLine,
          newEnd: nextNew - 1,
        });
      }
      oldLine = nextOld;
      newLine = nextNew;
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
    firstOldLine,
    firstNewLine,
    lastOldNext: oldLine,
    lastNewNext: newLine,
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
  language: string | undefined,
): React.ReactNode {
  const inlineCls =
    highlight && kind !== "ctx"
      ? kind === "add"
        ? styles.diffInlineAdd
        : styles.diffInlineDel
      : undefined;
  return renderHighlightedCode(text, language, highlight, inlineCls);
}

type CodeDiffRow = Extract<ParsedDiffRow, { kind: "add" | "del" | "ctx" }>;

interface FoldExpandedRow {
  oldNum: number | null;
  newNum: number | null;
  sign: string;
  text: string;
}

type DisplayItem =
  | {
      type: "row";
      rowIndex: number;
      row: ParsedDiffRow;
      dimmedReindent?: boolean;
    }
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

function findTrimmedSubslice(
  haystack: CodeDiffRow[],
  needle: CodeDiffRow[],
): number {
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
          const nonTrivial = delRows.filter((d) =>
            isNonTrivialLine(d.text),
          ).length;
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
        const nonTrivial = delRows.filter((d) =>
          isNonTrivialLine(d.text),
        ).length;
        const pos =
          nonTrivial >= 2 ? findTrimmedSubslice(addRows, delRows) : -1;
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
        const nonTrivial = addRows.filter((a) =>
          isNonTrivialLine(a.text),
        ).length;
        const pos =
          nonTrivial >= 2 ? findTrimmedSubslice(delRows, addRows) : -1;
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

const CONTEXT_EXPAND_CHUNK = 20;
const CONTEXT_DIRECT_EXPAND_MAX = 25;

export const UnifiedDiffBlock: React.FC<{
  diff: string;
  filePath?: string;
  foldedRanges?: FoldedRange[];
  foldReindents?: boolean;
  symbolSpan?: SymbolLineSpan;
  onLoadContext?: LoadContextFn;
}> = React.memo(function UnifiedDiffBlock({
  diff,
  filePath,
  foldedRanges,
  foldReindents = true,
  symbolSpan,
  onLoadContext,
}) {
  const language = languageFromPath(filePath ?? symbolSpan?.file);
  const {
    rows,
    hasOld,
    hasNew,
    isStructured,
    maxLineDigits,
    firstOldLine,
    firstNewLine,
    lastOldNext,
    lastNewNext,
    inlineHighlights,
  } = getParsedDiff(diff);
  const [foldState, setFoldState] = useState<{
    diff: string;
    open: Record<string, boolean>;
  }>({ diff, open: {} });
  const [contextState, setContextState] = useState<{
    diff: string;
    lines: Record<number, string>;
    loadingKey: string | null;
  }>({ diff, lines: {}, loadingKey: null });

  const expandedFolds = foldState.diff === diff ? foldState.open : {};
  const loadedLines = contextState.diff === diff ? contextState.lines : {};
  const loadingKey =
    contextState.diff === diff ? contextState.loadingKey : null;

  const displayItems = useMemo(
    () =>
      isStructured ? buildDisplayItems(rows, foldedRanges, foldReindents) : [],
    [isStructured, rows, foldedRanges, foldReindents],
  );

  if (!isStructured) {
    return (
      <pre className={`${styles.unifiedDiff} ${styles.unifiedDiffPlain}`}>
        {diff}
      </pre>
    );
  }

  const showOld = hasOld;
  const showNew = hasNew || !hasOld;
  const effectiveMaxDigits = Math.max(
    maxLineDigits,
    symbolSpan ? String(symbolSpan.endLine).length : 0,
  );
  const rowLayoutClass =
    showOld && showNew ? styles.diffRowTwoLn : styles.diffRowOneLn;

  const toggleFold = (id: string) => {
    setFoldState((prev) => {
      const current = prev.diff === diff ? prev.open : {};
      return { diff, open: { ...current, [id]: !current[id] } };
    });
  };

  const loadContextRange = async (
    key: string,
    startLine: number,
    endLine: number,
  ) => {
    if (!onLoadContext || !symbolSpan || startLine > endLine) return;
    setContextState((prev) => ({
      diff,
      lines: prev.diff === diff ? prev.lines : {},
      loadingKey: key,
    }));
    try {
      const fetched = await onLoadContext(symbolSpan.file, startLine, endLine);
      setContextState((prev) => {
        const base = prev.diff === diff ? prev.lines : {};
        const next = { ...base };
        fetched.forEach((line, idx) => {
          next[startLine + idx] = line;
        });
        return { diff, lines: next, loadingKey: null };
      });
    } catch {
      setContextState((prev) => ({
        diff,
        lines: prev.diff === diff ? prev.lines : {},
        loadingKey: null,
      }));
    }
  };

  const renderExpandableGap = (
    gapKey: string,
    newStart: number,
    newEnd: number,
    oldStart: number | null,
    direction: "up" | "down" | "between",
    trailingContext?: string,
  ): React.ReactNode => {
    if (newEnd < newStart) return null;

    // Partition [newStart..newEnd] into contiguous loaded vs unloaded segments.
    const segments: Array<
      | { kind: "loaded"; lines: number[] }
      | { kind: "unloaded"; start: number; end: number }
    > = [];

    let n = newStart;
    while (n <= newEnd) {
      if (Object.hasOwn(loadedLines, n)) {
        const lines: number[] = [];
        while (n <= newEnd && Object.hasOwn(loadedLines, n)) {
          lines.push(n);
          n += 1;
        }
        segments.push({ kind: "loaded", lines });
      } else {
        const start = n;
        while (n <= newEnd && !Object.hasOwn(loadedLines, n)) {
          n += 1;
        }
        segments.push({ kind: "unloaded", start, end: n - 1 });
      }
    }

    const canLoad = Boolean(onLoadContext && symbolSpan);

    return segments.map((seg) => {
      if (seg.kind === "loaded") {
        return seg.lines.map((lineNum) => {
          const oldNum =
            oldStart !== null ? oldStart + (lineNum - newStart) : null;
          return (
            <div
              key={`${gapKey}-ctx-${lineNum}`}
              className={`${styles.diffRow} ${rowLayoutClass} ${styles.diffExpandedCtx}`}
            >
              {showOld && <span className={styles.diffLn}>{oldNum ?? ""}</span>}
              {showNew && <span className={styles.diffLn}>{lineNum}</span>}
              <span className={styles.diffSign}> </span>
              <span className={styles.diffCode}>
                {renderDiffCode(
                  loadedLines[lineNum] ?? "",
                  undefined,
                  "ctx",
                  language,
                )}
              </span>
            </div>
          );
        });
      }

      const count = seg.end - seg.start + 1;
      const subKey = `${gapKey}-${seg.start}-${seg.end}`;
      const isLoading = loadingKey === subKey;

      if (!canLoad) {
        if (direction !== "between") return null;
        return (
          <div key={subKey} className={styles.diffGapCell}>
            <Ellipsis
              size={ICON_SIZE.md}
              className={styles.diffGapDots}
              aria-hidden="true"
            />
            {trailingContext && (
              <span className={styles.diffGapContext}>{trailingContext}</span>
            )}
          </div>
        );
      }

      const icon =
        direction === "up" ? (
          <ArrowUp size={ICON_SIZE.md} aria-hidden="true" />
        ) : direction === "down" ? (
          <ArrowDown size={ICON_SIZE.md} aria-hidden="true" />
        ) : (
          <ChevronsUpDown size={ICON_SIZE.md} aria-hidden="true" />
        );
      const noun = count === 1 ? "line" : "lines";

      if (count <= CONTEXT_DIRECT_EXPAND_MAX) {
        const label =
          direction === "up"
            ? `Show ${count} ${noun} above`
            : direction === "down"
              ? `Show ${count} ${noun} below`
              : `Show ${count} ${noun}`;
        return (
          <div key={subKey} className={styles.diffExpandBar}>
            <button
              type="button"
              className={styles.diffExpandBtn}
              disabled={isLoading}
              onClick={() => loadContextRange(subKey, seg.start, seg.end)}
            >
              <span className={styles.diffExpandIcon}>{icon}</span>
              <span>{isLoading ? "Loading…" : label}</span>
              <span className={styles.diffExpandRange}>
                ({formatLineRange([seg.start, seg.end])})
              </span>
            </button>
            {trailingContext && (
              <span className={styles.diffGapContext}>{trailingContext}</span>
            )}
          </div>
        );
      }

      const chunkStart =
        direction === "up"
          ? Math.max(seg.start, seg.end - CONTEXT_EXPAND_CHUNK + 1)
          : seg.start;
      const chunkEnd =
        direction === "up"
          ? seg.end
          : Math.min(seg.end, seg.start + CONTEXT_EXPAND_CHUNK - 1);

      const chunkLabel =
        direction === "up"
          ? `Show ${CONTEXT_EXPAND_CHUNK} lines above`
          : direction === "down"
            ? `Show ${CONTEXT_EXPAND_CHUNK} lines below`
            : `Show ${CONTEXT_EXPAND_CHUNK} lines`;

      return (
        <div key={subKey} className={styles.diffExpandBar}>
          <button
            type="button"
            className={styles.diffExpandBtn}
            disabled={isLoading}
            onClick={() => loadContextRange(subKey, chunkStart, chunkEnd)}
          >
            <span className={styles.diffExpandIcon}>{icon}</span>
            <span>{isLoading ? "Loading…" : chunkLabel}</span>
          </button>
          <button
            type="button"
            className={styles.diffExpandBtnSecondary}
            disabled={isLoading}
            onClick={() => loadContextRange(subKey, seg.start, seg.end)}
          >
            Show all {count}
          </button>
          {trailingContext && (
            <span className={styles.diffGapContext}>{trailingContext}</span>
          )}
        </div>
      );
    });
  };

  const leadingGap =
    symbolSpan &&
    onLoadContext &&
    firstNewLine !== null &&
    firstNewLine > symbolSpan.startLine
      ? (() => {
          const count = firstNewLine - symbolSpan.startLine;
          const oldStart =
            hasOld && firstOldLine !== null && firstOldLine > count
              ? firstOldLine - count
              : null;
          return renderExpandableGap(
            "leading",
            symbolSpan.startLine,
            firstNewLine - 1,
            oldStart,
            "up",
          );
        })()
      : null;

  const trailingGap =
    symbolSpan &&
    onLoadContext &&
    lastNewNext > 0 &&
    symbolSpan.endLine >= lastNewNext
      ? renderExpandableGap(
          "trailing",
          lastNewNext,
          symbolSpan.endLine,
          hasOld ? lastOldNext : null,
          "down",
        )
      : null;

  const expandedContextCount = Object.keys(loadedLines).length;
  const hasOpenFolds = Object.values(expandedFolds).some(Boolean);
  const hasExpandedState = expandedContextCount > 0 || hasOpenFolds;

  const resetExpanded = () => {
    setContextState({ diff, lines: {}, loadingKey: null });
    setFoldState({ diff, open: {} });
  };

  return (
    <div className={styles.unifiedDiff}>
      {hasExpandedState && (
        <div className={styles.diffResetBar}>
          <span className={styles.diffResetMeta}>
            {expandedContextCount > 0
              ? `${expandedContextCount} context ${expandedContextCount === 1 ? "line" : "lines"} expanded`
              : "Expanded"}
          </span>
          <button
            type="button"
            className={styles.diffExpandBtn}
            onClick={resetExpanded}
          >
            Collapse
          </button>
        </div>
      )}
      <div
        className={styles.unifiedDiffRows}
        style={{ "--ln-ch": effectiveMaxDigits } as React.CSSProperties}
      >
        {leadingGap}
        {displayItems.map((item) => {
          if (item.type === "fold") {
            const isExpanded = Boolean(expandedFolds[item.id]);
            const rangeMeta =
              item.beforeLines && item.afterLines ? (
                <span>
                  lines {item.beforeLines[0]}–{item.beforeLines[1]} →{" "}
                  {item.afterLines[0]}–{item.afterLines[1]}
                </span>
              ) : null;
            return (
              <React.Fragment key={item.id}>
                <button
                  type="button"
                  className={styles.diffFoldBtn}
                  onClick={() => toggleFold(item.id)}
                  aria-expanded={isExpanded}
                >
                  <Chevron
                    open={isExpanded}
                    className={styles.diffFoldChevron}
                  />
                  <span className={styles.diffFoldCount}>
                    {item.lineCount} unchanged{" "}
                    {item.lineCount === 1 ? "line" : "lines"}
                  </span>
                  <span className={styles.diffFoldLabel}>
                    <span>{item.label}</span>
                    {rangeMeta}
                  </span>
                </button>
                {isExpanded &&
                  item.expandedRows.map((er) => (
                    <div
                      key={`${item.id}-${er.oldNum ?? "x"}-${er.newNum ?? "x"}-${er.sign}`}
                      className={`${styles.diffRow} ${rowLayoutClass} ${styles.diffReindent}`}
                    >
                      {showOld && (
                        <span className={styles.diffLn}>{er.oldNum ?? ""}</span>
                      )}
                      {showNew && (
                        <span className={styles.diffLn}>{er.newNum ?? ""}</span>
                      )}
                      <span className={styles.diffSign}>{er.sign}</span>
                      <span className={styles.diffCode}>
                        {renderDiffCode(er.text, undefined, "ctx", language)}
                      </span>
                    </div>
                  ))}
              </React.Fragment>
            );
          }

          const { row, rowIndex, dimmedReindent } = item;

          if (row.kind === "gap") {
            return (
              <React.Fragment key={rowIndex}>
                {renderExpandableGap(
                  `gap-${rowIndex}`,
                  row.newStart,
                  row.newEnd,
                  hasOld ? row.oldStart : null,
                  "between",
                  row.context,
                )}
              </React.Fragment>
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
                : "";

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
                  language,
                )}
              </span>
            </div>
          );
        })}
        {trailingGap}
      </div>
    </div>
  );
});

type SplitRow =
  | {
      key: string;
      type: "pair";
      left: {
        num: number | null;
        text: string;
        kind: "del" | "ctx";
        highlight?: [number, number];
      } | null;
      right: {
        num: number | null;
        text: string;
        kind: "add" | "ctx";
        highlight?: [number, number];
      } | null;
    }
  | { key: string; type: "gap"; context: string }
  | { key: string; type: "meta"; text: string };

function buildSplitRows(
  rows: ParsedDiffRow[],
  inlineHighlights: Map<number, [number, number]>,
): SplitRow[] {
  const out: SplitRow[] = [];
  let i = 0;

  while (i < rows.length) {
    const row = rows[i];
    if (row.kind === "gap") {
      out.push({ key: `gap-${i}`, type: "gap", context: row.context });
      i += 1;
      continue;
    }
    if (row.kind === "meta") {
      out.push({ key: `meta-${i}`, type: "meta", text: row.text });
      i += 1;
      continue;
    }
    if (row.kind === "ctx") {
      out.push({
        key: `ctx-${row.oldNum ?? "x"}-${row.newNum ?? "x"}-${i}`,
        type: "pair",
        left: { num: row.oldNum, text: row.text, kind: "ctx" },
        right: { num: row.newNum, text: row.text, kind: "ctx" },
      });
      i += 1;
      continue;
    }

    const delRows: Array<{ idx: number; row: CodeDiffRow }> = [];
    while (i < rows.length && rows[i].kind === "del") {
      delRows.push({
        idx: i,
        row: rows[i] as CodeDiffRow,
      });
      i += 1;
    }

    const addRows: Array<{ idx: number; row: CodeDiffRow }> = [];
    while (i < rows.length && rows[i].kind === "add") {
      addRows.push({
        idx: i,
        row: rows[i] as CodeDiffRow,
      });
      i += 1;
    }

    const len = Math.max(delRows.length, addRows.length);
    for (let k = 0; k < len; k += 1) {
      const d = delRows[k];
      const a = addRows[k];
      out.push({
        key: `pair-${d?.idx ?? "x"}-${a?.idx ?? "x"}`,
        type: "pair",
        left: d
          ? {
              num: d.row.oldNum,
              text: d.row.text,
              kind: "del",
              highlight: inlineHighlights.get(d.idx),
            }
          : null,
        right: a
          ? {
              num: a.row.newNum,
              text: a.row.text,
              kind: "add",
              highlight: inlineHighlights.get(a.idx),
            }
          : null,
      });
    }
  }

  return out;
}

export const SplitDiffBlock: React.FC<{
  diff: string;
  filePath?: string;
}> = React.memo(function SplitDiffBlock({ diff, filePath }) {
  const language = languageFromPath(filePath);
  const { rows, isStructured, maxLineDigits, inlineHighlights } =
    getParsedDiff(diff);

  const splitRows = useMemo(
    () => (isStructured ? buildSplitRows(rows, inlineHighlights) : []),
    [isStructured, rows, inlineHighlights],
  );

  if (!isStructured) {
    return (
      <pre className={`${styles.unifiedDiff} ${styles.unifiedDiffPlain}`}>
        {diff}
      </pre>
    );
  }

  return (
    <div
      className={`${styles.unifiedDiff} ${styles.splitDiff}`}
      style={{ "--ln-ch": maxLineDigits } as React.CSSProperties}
    >
      <div className={styles.splitHeader}>
        <span className={styles.splitHeaderCell}>Before</span>
        <span className={styles.splitHeaderCell}>After</span>
      </div>
      <div className={styles.splitBody}>
        {splitRows.map((item) => {
          if (item.type === "gap") {
            return (
              <div key={item.key} className={styles.diffGapCell}>
                <Ellipsis
                  size={ICON_SIZE.md}
                  className={styles.diffGapDots}
                  aria-hidden="true"
                />
                {item.context && (
                  <span className={styles.diffGapContext}>{item.context}</span>
                )}
              </div>
            );
          }

          if (item.type === "meta") {
            return (
              <div key={item.key} className={styles.diffMetaCell}>
                {item.text}
              </div>
            );
          }

          const leftCls = item.left
            ? item.left.kind === "del"
              ? styles.diffDel
              : ""
            : styles.splitEmpty;
          const rightCls = item.right
            ? item.right.kind === "add"
              ? styles.diffAdd
              : ""
            : styles.splitEmpty;

          return (
            <div key={item.key} className={styles.splitRow}>
              <div className={`${styles.splitSide} ${leftCls}`}>
                <span className={styles.diffLn}>{item.left?.num ?? ""}</span>
                <span className={styles.diffSign}>
                  {item.left ? (item.left.kind === "del" ? "-" : " ") : ""}
                </span>
                <span className={styles.splitCode}>
                  {item.left
                    ? renderDiffCode(
                        item.left.text,
                        item.left.highlight,
                        item.left.kind,
                        language,
                      )
                    : " "}
                </span>
              </div>
              <div
                className={`${styles.splitSide} ${styles.splitRight} ${rightCls}`}
              >
                <span className={styles.diffLn}>{item.right?.num ?? ""}</span>
                <span className={styles.diffSign}>
                  {item.right ? (item.right.kind === "add" ? "+" : " ") : ""}
                </span>
                <span className={styles.splitCode}>
                  {item.right
                    ? renderDiffCode(
                        item.right.text,
                        item.right.highlight,
                        item.right.kind,
                        language,
                      )
                    : " "}
                </span>
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
});
