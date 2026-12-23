import type { SymbolDelta, SystemDelta, TaskAnchorFields } from "../../types";
import { symbolFile } from "../../types";
import { fileBasename, type WorkspaceSurface } from "../navigation/trail";
import { findSymbolAtLine, findSymbolForAnchor } from "./taskAnchor";

export interface RectLike {
  left: number;
  top: number;
  width: number;
  height: number;
  right: number;
  bottom: number;
}

export interface AnchorDraft extends TaskAnchorFields {
  surface: WorkspaceSurface;
  quote?: string;
  scopeLabel?: string;
}

export type TargetScopeKind = "line" | "hunk" | "symbol" | "group" | "file";

export interface TargetScope {
  kind: TargetScopeKind;
  label: string;
  rect: RectLike;
  anchor: AnchorDraft;
}

export interface ResolvedTarget {
  key: string;
  scopes: TargetScope[];
}

export interface SelectionTarget {
  anchor: AnchorDraft;
  rect: RectLike;
  lineElement: HTMLElement;
}

function rectOf(element: HTMLElement): RectLike {
  const rect = element.getBoundingClientRect();
  return {
    left: rect.left,
    top: rect.top,
    width: rect.width,
    height: rect.height,
    right: rect.right,
    bottom: rect.bottom,
  };
}

function unionRects(rects: RectLike[]): RectLike | null {
  if (rects.length === 0) return null;
  let left = rects[0].left;
  let top = rects[0].top;
  let right = rects[0].right;
  let bottom = rects[0].bottom;
  for (const rect of rects.slice(1)) {
    left = Math.min(left, rect.left);
    top = Math.min(top, rect.top);
    right = Math.max(right, rect.right);
    bottom = Math.max(bottom, rect.bottom);
  }
  return {
    left,
    top,
    width: right - left,
    height: bottom - top,
    right,
    bottom,
  };
}

function isVisibleElement(element: HTMLElement): boolean {
  if (!element.isConnected) return false;
  if (element.closest('[aria-hidden="true"]')) return false;
  return element.getClientRects().length > 0;
}

function surfaceOfElement(element: HTMLElement): WorkspaceSurface | null {
  const host = element.closest<HTMLElement>("[data-surface]");
  const value = host?.dataset.surface;
  return value === "changes" || value === "code" ? value : null;
}

function isInsideMainPanel(
  element: HTMLElement,
  mainPanel: HTMLElement,
): boolean {
  return mainPanel.contains(element);
}

function spanOf(symbol: SymbolDelta) {
  return symbol.after_span ?? symbol.before_span;
}

function shortSymbolName(symbol: SymbolDelta): string {
  return (
    symbol.qualified_name.split("::").pop()?.split(".").pop() ||
    symbol.name ||
    symbol.qualified_name
  );
}

function groupLabel(delta: SystemDelta | null, groupId: string): string {
  const idx =
    delta?.groups
      .filter(
        (group) => group.category === "boundary" || group.category === "logic",
      )
      .filter((group) => group.symbol_ids.length >= 2)
      .findIndex((group) => group.id === groupId) ?? -1;
  return idx >= 0
    ? `Group ${String(idx + 1).padStart(2, "0")}`
    : "Change Group";
}

function groupAnchor(
  delta: SystemDelta | null,
  groupId: string,
  surface: WorkspaceSurface,
  fallback: AnchorDraft,
): AnchorDraft {
  const group = delta?.groups.find((item) => item.id === groupId);
  if (group) {
    for (const symbolId of group.symbol_ids) {
      const symbol = delta?.symbols.find((item) => item.id === symbolId);
      const span = symbol ? spanOf(symbol) : undefined;
      const file = symbol ? symbolFile(symbol) : "";
      if (symbol && span && file) {
        return {
          surface,
          file,
          line_start: span.start_line,
          line_end: span.end_line,
          symbol: symbol.qualified_name,
          scopeLabel: groupLabel(delta, groupId),
        };
      }
    }
  }
  return {
    ...fallback,
    scopeLabel: groupLabel(delta, groupId),
  };
}

function symbolCodeRect(
  mainPanel: HTMLElement,
  file: string,
  startLine: number,
  endLine: number,
): RectLike | null {
  const rects: RectLike[] = [];
  mainPanel
    .querySelectorAll<HTMLElement>("[data-task-line]")
    .forEach((element) => {
      if (!isVisibleElement(element)) return;
      if (surfaceOfElement(element) !== "code") return;
      const line = Number.parseInt(element.dataset.taskLine ?? "", 10);
      if (!Number.isFinite(line)) return;
      const elFile =
        element.dataset.taskFile ??
        element.closest<HTMLElement>("[data-task-file]")?.dataset.taskFile;
      if (elFile !== file) return;
      if (line < startLine || line > endLine) return;
      rects.push(rectOf(element));
    });
  return unionRects(rects);
}

function quoteFromLine(element: HTMLElement): string | undefined {
  const text = element.textContent?.trim();
  if (!text) return undefined;
  return text.slice(0, 240);
}

export function resolveTargetFromElement(
  target: EventTarget | null,
  surface: WorkspaceSurface,
  delta: SystemDelta | null,
  mainPanel: HTMLElement,
): ResolvedTarget | null {
  if (!(target instanceof Element)) return null;
  if (!mainPanel.contains(target)) return null;
  const lineElement = target.closest<HTMLElement>("[data-task-line]");
  if (lineElement && mainPanel.contains(lineElement)) {
    if (!isVisibleElement(lineElement)) return null;
    const elementSurface = surfaceOfElement(lineElement);
    if (elementSurface && elementSurface !== surface) return null;
    const lineNo = Number.parseInt(lineElement.dataset.taskLine ?? "", 10);
    if (!Number.isFinite(lineNo)) return null;
    const file =
      lineElement.dataset.taskFile ??
      lineElement.closest<HTMLElement>("[data-task-file]")?.dataset.taskFile;
    const rowElement =
      lineElement.closest<HTMLElement>(".cm-line, .diffRow") ?? lineElement;
    const lineRect = rectOf(rowElement);
    const symbolElement =
      lineElement.closest<HTMLElement>("[data-task-symbol]");
    const domSymbolId = symbolElement?.dataset.taskSymbol;
    const symbolFromDom =
      domSymbolId && delta
        ? (delta.symbols.find((item) => item.id === domSymbolId) ?? null)
        : null;
    const symbol = symbolFromDom ?? findSymbolAtLine(delta, file, lineNo);
    const symbolSpan = symbol ? spanOf(symbol) : undefined;
    const symbolFileValue = symbol ? symbolFile(symbol) : file;

    const scopes: TargetScope[] = [];
    const lineQuote = quoteFromLine(lineElement);
    scopes.push({
      kind: "line",
      label: `line ${lineNo}`,
      rect: lineRect,
      anchor: {
        surface,
        file: file ?? symbolFileValue,
        line_start: lineNo,
        line_end: lineNo,
        symbol: symbol?.qualified_name,
        quote: lineQuote,
      },
    });

    if (surface === "changes") {
      const hunkElement =
        symbolElement ??
        lineElement.closest<HTMLElement>("[data-task-hunk-file]");
      if (hunkElement && isVisibleElement(hunkElement)) {
        if (symbol && symbolSpan && symbolFileValue) {
          scopes.push({
            kind: "hunk",
            label: `hunk ${shortSymbolName(symbol)}`,
            rect: rectOf(hunkElement),
            anchor: {
              surface,
              file: symbolFileValue,
              line_start: symbolSpan.start_line,
              line_end: symbolSpan.end_line,
              symbol: symbol.qualified_name,
              scopeLabel: shortSymbolName(symbol),
            },
          });
        } else {
          const hunkFile =
            hunkElement.dataset.taskHunkFile ?? file ?? undefined;
          if (hunkFile) {
            scopes.push({
              kind: "hunk",
              label: `hunk ${fileBasename(hunkFile)}`,
              rect: rectOf(hunkElement),
              anchor: {
                surface,
                file: hunkFile,
                line_start: lineNo,
                line_end: lineNo,
                scopeLabel: fileBasename(hunkFile),
              },
            });
          }
        }
      }
      const groupElement = (symbolElement ?? lineElement).closest<HTMLElement>(
        "[data-task-group]",
      );
      const groupId = groupElement?.dataset.taskGroup;
      if (groupElement && groupId && isVisibleElement(groupElement)) {
        scopes.push({
          kind: "group",
          label: groupLabel(delta, groupId),
          rect: rectOf(groupElement),
          anchor: groupAnchor(delta, groupId, surface, {
            surface,
            file: file ?? symbolFileValue,
            line_start: symbolSpan?.start_line ?? lineNo,
            line_end: symbolSpan?.end_line ?? lineNo,
            symbol: symbol?.qualified_name,
            scopeLabel: groupLabel(delta, groupId),
          }),
        });
      }
    } else if (symbol && symbolSpan && symbolFileValue) {
      const rect =
        symbolCodeRect(
          mainPanel,
          symbolFileValue,
          symbolSpan.start_line,
          symbolSpan.end_line,
        ) ?? lineRect;
      const name = shortSymbolName(symbol);
      scopes.push({
        kind: "symbol",
        label: `symbol ${name}`,
        rect,
        anchor: {
          surface,
          file: symbolFileValue,
          line_start: symbolSpan.start_line,
          line_end: symbolSpan.end_line,
          symbol: symbol.qualified_name,
          scopeLabel: name,
        },
      });
    }

    const key = [
      surface,
      file ?? symbolFileValue ?? "",
      lineNo,
      symbol?.id ?? "",
      scopes.find((scope) => scope.kind === "group")?.anchor.symbol ?? "",
    ].join("|");
    return { key, scopes };
  }

  const symbolElement = target.closest<HTMLElement>("[data-task-symbol]");
  const groupElement = target.closest<HTMLElement>("[data-task-group]");
  if (symbolElement && isVisibleElement(symbolElement)) {
    const symbolId = symbolElement.dataset.taskSymbol;
    const symbol =
      symbolId && delta
        ? (delta.symbols.find((item) => item.id === symbolId) ?? null)
        : null;
    const symbolSpan = symbol ? spanOf(symbol) : undefined;
    const file =
      symbolElement.dataset.taskFile ??
      (symbol ? symbolFile(symbol) : undefined);
    if (symbol && symbolSpan && file) {
      const scopes: TargetScope[] = [
        {
          kind: "hunk",
          label: `hunk ${shortSymbolName(symbol)}`,
          rect: rectOf(symbolElement),
          anchor: {
            surface,
            file,
            line_start: symbolSpan.start_line,
            line_end: symbolSpan.end_line,
            symbol: symbol.qualified_name,
            scopeLabel: shortSymbolName(symbol),
          },
        },
      ];
      if (groupElement?.dataset.taskGroup) {
        const groupId = groupElement.dataset.taskGroup;
        scopes.push({
          kind: "group",
          label: groupLabel(delta, groupId),
          rect: rectOf(groupElement),
          anchor: groupAnchor(delta, groupId, surface, scopes[0].anchor),
        });
      }
      return { key: `symbol|${surface}|${symbol.id}`, scopes };
    }
  }
  if (groupElement?.dataset.taskGroup && isVisibleElement(groupElement)) {
    const groupId = groupElement.dataset.taskGroup;
    const anchor = groupAnchor(delta, groupId, surface, { surface });
    if (!anchor.file && !anchor.symbol) return null;
    return {
      key: `group|${surface}|${groupId}`,
      scopes: [
        {
          kind: "group",
          label: groupLabel(delta, groupId),
          rect: rectOf(groupElement),
          anchor,
        },
      ],
    };
  }
  return null;
}

function lineElementFromNode(node: Node | null): HTMLElement | null {
  if (!node) return null;
  const element = node instanceof Element ? node : node.parentElement;
  if (!element) return null;
  const direct = element.closest<HTMLElement>("[data-task-line]");
  if (direct) return direct;
  const row = element.closest<HTMLElement>(".diffRow, .cm-line");
  return row?.querySelector<HTMLElement>("[data-task-line]") ?? null;
}

export function readSelectionTarget(
  surface: WorkspaceSurface,
  delta: SystemDelta | null,
  mainPanel: HTMLElement,
): SelectionTarget | null {
  const selection = window.getSelection();
  if (!selection || selection.rangeCount === 0 || selection.isCollapsed) {
    return null;
  }
  const text = selection.toString().trim();
  if (!text) return null;
  const range = selection.getRangeAt(0);
  if (!mainPanel.contains(range.commonAncestorContainer)) return null;
  let lineElement = lineElementFromNode(range.startContainer);
  if (!lineElement) {
    const rect = range.getClientRects()[0];
    if (rect) {
      const element = document.elementFromPoint(
        rect.left + Math.min(4, rect.width / 2),
        rect.top + Math.min(4, rect.height / 2),
      );
      lineElement = element?.closest<HTMLElement>("[data-task-line]") ?? null;
    }
  }
  if (!lineElement || !isInsideMainPanel(lineElement, mainPanel)) return null;
  if (!isVisibleElement(lineElement)) return null;
  const elementSurface = surfaceOfElement(lineElement);
  if (elementSurface && elementSurface !== surface) return null;
  const startLine = Number.parseInt(lineElement.dataset.taskLine ?? "", 10);
  if (!Number.isFinite(startLine)) return null;
  const endElement = lineElementFromNode(range.endContainer);
  let endLine = startLine;
  if (
    endElement &&
    mainPanel.contains(endElement) &&
    surfaceOfElement(endElement) === surface
  ) {
    const parsed = Number.parseInt(endElement.dataset.taskLine ?? "", 10);
    if (Number.isFinite(parsed) && parsed >= startLine) {
      endLine = parsed;
    }
  } else {
    const newlines = (text.match(/\n/g) ?? []).length;
    endLine = startLine + newlines;
  }
  const file =
    lineElement.dataset.taskFile ??
    lineElement.closest<HTMLElement>("[data-task-file]")?.dataset.taskFile;
  const symbolElement = lineElement.closest<HTMLElement>("[data-task-symbol]");
  const domSymbolId = symbolElement?.dataset.taskSymbol;
  const domSymbol =
    domSymbolId && delta
      ? (delta.symbols.find((item) => item.id === domSymbolId) ?? null)
      : null;
  const startSymbol = domSymbol ?? findSymbolAtLine(delta, file, startLine);
  const endSymbol = findSymbolAtLine(delta, file, endLine);
  const symbol =
    startSymbol && endSymbol && startSymbol.id === endSymbol.id
      ? startSymbol
      : null;
  const rowElement =
    lineElement.closest<HTMLElement>(".cm-line, .diffRow") ?? lineElement;
  const anchor: AnchorDraft = {
    surface,
    file: file ?? (symbol ? symbolFile(symbol) : undefined),
    line_start: startLine,
    line_end: endLine,
    symbol: symbol?.qualified_name,
    quote: text.slice(0, 400),
    scopeLabel: "selection",
  };
  return {
    anchor,
    rect: rectOf(rowElement),
    lineElement,
  };
}

export function findAnchorElement(
  mainPanel: HTMLElement,
  anchor: TaskAnchorFields,
  delta: SystemDelta | null,
): HTMLElement | null {
  const surface: WorkspaceSurface =
    anchor.surface === "code" ? "code" : "changes";
  const matchesSurface = (element: HTMLElement) => {
    const elementSurface = surfaceOfElement(element);
    return !elementSurface || elementSurface === surface;
  };
  if (anchor.symbol && surface === "changes") {
    const symbol = findSymbolForAnchor(delta, anchor);
    if (symbol) {
      const candidates = Array.from(
        mainPanel.querySelectorAll<HTMLElement>("[data-task-symbol]"),
      );
      const match = candidates.find(
        (element) =>
          element.dataset.taskSymbol === symbol.id &&
          isVisibleElement(element) &&
          matchesSurface(element),
      );
      if (match) return match;
    }
  }
  if (anchor.file) {
    const file = anchor.file;
    if (anchor.line_start != null) {
      const line = String(anchor.line_start);
      const candidates = Array.from(
        mainPanel.querySelectorAll<HTMLElement>("[data-task-line]"),
      );
      const match = candidates.find((element) => {
        if (!isVisibleElement(element) || !matchesSurface(element))
          return false;
        if (element.dataset.taskLine !== line) return false;
        const elFile =
          element.dataset.taskFile ??
          element.closest<HTMLElement>("[data-task-file]")?.dataset.taskFile;
        return elFile === file;
      });
      if (match) return match;
    }
    const fileMatches = Array.from(
      mainPanel.querySelectorAll<HTMLElement>(
        "[data-task-symbol], [data-task-hunk-file], [data-task-file]",
      ),
    );
    const match = fileMatches.find((element) => {
      if (!isVisibleElement(element) || !matchesSurface(element)) return false;
      return (
        element.dataset.taskFile === file ||
        element.dataset.taskHunkFile === file
      );
    });
    if (match) return match;
  }
  return null;
}

export function buildCursorTarget(
  surface: WorkspaceSurface,
  delta: SystemDelta | null,
  mainPanel: HTMLElement,
  cursor: { file: string; line: number } | null,
  fallback: TaskAnchorFields | null,
): { anchor: AnchorDraft; rect: RectLike | null } | null {
  if (surface === "code" && cursor?.file) {
    const line = Math.max(1, cursor.line);
    const symbol = findSymbolAtLine(delta, cursor.file, line);
    const anchor: AnchorDraft = {
      surface: "code",
      file: cursor.file,
      line_start: line,
      line_end: line,
      symbol: symbol?.qualified_name,
      scopeLabel: `line ${line}`,
    };
    const element = findAnchorElement(mainPanel, anchor, delta);
    return { anchor, rect: element ? rectOf(element) : null };
  }
  if (fallback && (fallback.file || fallback.symbol)) {
    const element = findAnchorElement(mainPanel, fallback, delta);
    const anchor: AnchorDraft = {
      ...fallback,
      surface,
      scopeLabel: "cursor",
    };
    return { anchor, rect: element ? rectOf(element) : null };
  }
  return null;
}

export function rectToLocal(rect: RectLike, mainPanel: HTMLElement): RectLike {
  const panel = mainPanel.getBoundingClientRect();
  return {
    left: rect.left - panel.left,
    top: rect.top - panel.top,
    width: rect.width,
    height: rect.height,
    right: rect.right - panel.left,
    bottom: rect.bottom - panel.top,
  };
}
