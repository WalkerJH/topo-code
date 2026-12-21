import { ArrowDown, ArrowUp, ChevronsUpDown, Ellipsis } from "lucide-react";
import React, { useMemo, useState } from "react";
import { Chevron } from "../../primitives/Chevron";
import { CodeBlock } from "../../primitives/CodeBlock";
import { languageFromPath, renderHighlightedCode } from "../../syntaxHighlight";
import { ICON_SIZE } from "../../tokens";
import { type StructuralHunk, type SymbolDelta, symbolFile } from "../../types";
import styles from "./DiffBlocks.module.css";
import {
  buildDisplayItems,
  buildSplitRows,
  extractFoldedRanges,
  type FoldedRange,
  formatLineRange,
  formatLiteralKind,
  getParsedDiff,
  hunksEmbedFullDiff,
  structuralHunkKey,
} from "./diffParsing";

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

export const SymbolDiffContent: React.FC<{
  symbol: SymbolDelta;
  useRaw: boolean;
  onLoadContext?: LoadContextFn;
}> = React.memo(function SymbolDiffContent({ symbol, useRaw, onLoadContext }) {
  const hunks = symbol.structural_hunks;
  const file = symbolFile(symbol);
  const hasStructural =
    !useRaw &&
    symbol.recommended_view === "structural" &&
    (hunks?.length ?? 0) > 0;
  const useSplit = !useRaw && symbol.recommended_view === "replacement";
  const afterSpan = symbol.after_span;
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
        diff={symbol.text_diff ?? "(no text diff available)"}
        filePath={file}
      />
    );
  }

  if (!hasStructural || !hunks) {
    return (
      <UnifiedDiffBlock
        diff={symbol.text_diff ?? "(no text diff available)"}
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
      {!hunksEmbedFullDiff(hunks) && symbol.text_diff && (
        <UnifiedDiffBlock
          diff={symbol.text_diff}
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
