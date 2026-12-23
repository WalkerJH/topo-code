import type { SymbolDelta, SystemDelta, TaskAnchorFields } from "../../types";
import { symbolFile } from "../../types";
import { type Coordinate, fileBasename } from "../navigation/trail";

export type { TaskAnchorFields };

export function hasTaskAnchor(item: TaskAnchorFields): boolean {
  return Boolean(
    item.surface ||
      item.file ||
      item.symbol ||
      item.line_start != null ||
      item.line_end != null,
  );
}

export function cleanAnchor(anchor: TaskAnchorFields): TaskAnchorFields | null {
  const surface = anchor.surface?.trim() || null;
  const file = anchor.file?.trim() || null;
  const symbol = anchor.symbol?.trim() || null;
  const lineStart =
    typeof anchor.line_start === "number" && Number.isFinite(anchor.line_start)
      ? Math.max(1, Math.trunc(anchor.line_start))
      : null;
  const lineEnd =
    typeof anchor.line_end === "number" && Number.isFinite(anchor.line_end)
      ? Math.max(1, Math.trunc(anchor.line_end))
      : null;
  const cleaned: TaskAnchorFields = {
    surface,
    file,
    line_start: lineStart,
    line_end: lineEnd,
    symbol,
  };
  return hasTaskAnchor(cleaned) ? cleaned : null;
}

export function formatTaskAnchor(item: TaskAnchorFields): string {
  const file = item.file?.trim();
  if (file) {
    const base = fileBasename(file);
    if (item.line_start != null) {
      const end =
        item.line_end != null && item.line_end !== item.line_start
          ? `-${item.line_end}`
          : "";
      return `${base}:${item.line_start}${end}`;
    }
    return base;
  }
  if (item.symbol?.trim()) return item.symbol.trim();
  if (item.surface?.trim()) return item.surface.trim();
  return "";
}

export function anchorFromCoordinate(
  coordinate: Coordinate | undefined | null,
): TaskAnchorFields | null {
  if (!coordinate || coordinate.kind === "task") return null;
  switch (coordinate.kind) {
    case "symbol":
      return cleanAnchor({
        surface: coordinate.surface ?? "changes",
        file: coordinate.file ?? null,
        line_start: coordinate.line ?? null,
        line_end: null,
        symbol: coordinate.id,
      });
    case "hunk":
      return cleanAnchor({
        surface: coordinate.surface ?? "changes",
        file: coordinate.file,
        line_start: coordinate.lineStart,
        line_end: coordinate.lineEnd ?? coordinate.lineStart,
        symbol: coordinate.symbolId ?? null,
      });
    case "file":
      return cleanAnchor({
        surface: coordinate.surface ?? "changes",
        file: coordinate.file,
        line_start: coordinate.line ?? 1,
        line_end: coordinate.endLine ?? coordinate.line ?? 1,
      });
    case "file_section":
      return cleanAnchor({
        surface: coordinate.surface ?? "changes",
        file: coordinate.file,
        line_start: 1,
        line_end: 1,
      });
    case "group":
    case "section":
      return cleanAnchor({ surface: coordinate.surface ?? "changes" });
  }
}

function symbolMatches(symbol: SymbolDelta, anchor: TaskAnchorFields): boolean {
  if (anchor.file && symbolFile(symbol) !== anchor.file) return false;
  if (!anchor.symbol) return true;
  return (
    symbol.id === anchor.symbol ||
    symbol.qualified_name === anchor.symbol ||
    symbol.name === anchor.symbol ||
    symbol.qualified_name.endsWith(`::${anchor.symbol}`) ||
    symbol.qualified_name.endsWith(`.${anchor.symbol}`)
  );
}

export function findSymbolForAnchor(
  delta: SystemDelta | null,
  anchor: TaskAnchorFields,
): SymbolDelta | null {
  if (!delta || !anchor.symbol) return null;
  const matches = delta.symbols.filter((symbol) =>
    symbolMatches(symbol, anchor),
  );
  if (matches.length === 0) return null;
  if (anchor.line_start != null) {
    const containing = matches.find((symbol) => {
      const span = symbol.after_span ?? symbol.before_span;
      if (!span) return false;
      const end = anchor.line_end ?? anchor.line_start;
      return (
        span.start_line <= (anchor.line_start ?? 0) &&
        (end ?? 0) <= span.end_line
      );
    });
    if (containing) return containing;
  }
  return matches[0];
}

export function findSymbolAtLine(
  delta: SystemDelta | null,
  file: string | undefined,
  line: number,
): SymbolDelta | null {
  if (!delta || !file) return null;
  const containing = delta.symbols.filter((symbol) => {
    if (symbolFile(symbol) !== file) return false;
    const span = symbol.after_span ?? symbol.before_span;
    return Boolean(span && span.start_line <= line && line <= span.end_line);
  });
  if (containing.length === 0) return null;
  containing.sort((a, b) => {
    const aSpan = a.after_span ?? a.before_span;
    const bSpan = b.after_span ?? b.before_span;
    const aSize = aSpan ? aSpan.end_line - aSpan.start_line : Number.MAX_VALUE;
    const bSize = bSpan ? bSpan.end_line - bSpan.start_line : Number.MAX_VALUE;
    return aSize - bSize;
  });
  return containing[0];
}

export function anchorCoordinate(
  delta: SystemDelta | null,
  anchor: TaskAnchorFields,
  currentChangesMode: "group" | "file",
): Coordinate | null {
  const surface = anchor.surface === "code" ? "code" : "changes";
  const file = anchor.file?.trim() || undefined;
  const line = anchor.line_start ?? undefined;
  const endLine = anchor.line_end ?? undefined;
  if (surface === "code") {
    if (!file) return null;
    return {
      kind: "file",
      file,
      line: line ?? 1,
      endLine,
      label: file
        ? `${fileBasename(file)}${line ? `:${line}${endLine && endLine > line ? `-${endLine}` : ""}` : ""}`
        : (anchor.symbol ?? "Task"),
      surface: "code",
    };
  }
  const symbol = findSymbolForAnchor(delta, anchor);
  if (symbol) {
    const symFile = symbolFile(symbol) || file;
    const span = symbol.after_span ?? symbol.before_span;
    return {
      kind: "symbol",
      id: symbol.id,
      label: symFile
        ? `${fileBasename(symFile)}:${span?.start_line ?? line ?? 1}`
        : symbol.name,
      file: symFile,
      line: span?.start_line ?? line,
      surface: "changes",
      changesMode: currentChangesMode,
    };
  }
  if (file) {
    return {
      kind: "file",
      file,
      line: line ?? 1,
      endLine,
      label: `${fileBasename(file)}${line ? `:${line}${endLine && endLine > line ? `-${endLine}` : ""}` : ""}`,
      surface: "changes",
      changesMode: "file",
    };
  }
  return null;
}
