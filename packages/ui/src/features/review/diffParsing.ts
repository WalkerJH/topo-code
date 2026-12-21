import type { StructuralHunk } from "../../types";

export interface FoldedRange {
  id: string;
  label: string;
  beforeLines: [number, number];
  afterLines: [number, number];
}

export function hunksEmbedFullDiff(hunks: StructuralHunk[]): boolean {
  return (
    hunks.length > 0 &&
    hunks.every((h) => h.op === "literal_diff" && Boolean(h.context_diff))
  );
}

export function extractFoldedRanges(hunks: StructuralHunk[]): FoldedRange[] {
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

export function structuralHunkKey(hunk: StructuralHunk): string {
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

export function formatLiteralKind(kind: string): string {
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

export function formatLineRange([start, end]: [number, number]): string {
  return start === end ? `line ${start}` : `lines ${start}–${end}`;
}

export type ParsedDiffRow =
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

export interface ParsedDiffResult {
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

export function getParsedDiff(diff: string): ParsedDiffResult {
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

type CodeDiffRow = Extract<ParsedDiffRow, { kind: "add" | "del" | "ctx" }>;

export interface FoldExpandedRow {
  oldNum: number | null;
  newNum: number | null;
  sign: string;
  text: string;
}

export type DisplayItem =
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

export function buildDisplayItems(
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

export type SplitRow =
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

export function buildSplitRows(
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
