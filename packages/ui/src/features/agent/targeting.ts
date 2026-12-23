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

export type TargetScopeKind =
  "selection" | "line" | "symbol" | "group" | "file";

export interface AnchorScopeOption {
  kind: TargetScopeKind;
  label: string;
  anchor: AnchorDraft;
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

export function groupLabel(delta: SystemDelta | null, groupId: string): string {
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

export function buildGroupAnchor(
  delta: SystemDelta | null,
  groupId: string,
  surface: WorkspaceSurface = "changes",
  fallback?: AnchorDraft,
): AnchorDraft | null {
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
  if (fallback) {
    return {
      ...fallback,
      scopeLabel: groupLabel(delta, groupId),
    };
  }
  return null;
}

export function buildSymbolAnchor(
  symbol: SymbolDelta,
  surface: WorkspaceSurface = "changes",
): AnchorDraft | null {
  const span = spanOf(symbol);
  const file = symbolFile(symbol);
  if (!file) return null;
  return {
    surface,
    file,
    line_start: span?.start_line,
    line_end: span?.end_line,
    symbol: symbol.qualified_name,
    scopeLabel: shortSymbolName(symbol),
  };
}

function findGroupIdForSymbol(
  delta: SystemDelta | null,
  symbolId: string | undefined,
): string | null {
  if (!delta || !symbolId) return null;
  const primary = delta.groups.find(
    (group) =>
      (group.category === "boundary" || group.category === "logic") &&
      group.symbol_ids.length >= 2 &&
      group.symbol_ids.includes(symbolId),
  );
  if (primary) return primary.id;
  const anyGroup = delta.groups.find((group) =>
    group.symbol_ids.includes(symbolId),
  );
  return anyGroup?.id ?? null;
}

export function buildAnchorScopes(
  anchor: AnchorDraft,
  delta: SystemDelta | null,
  options?: {
    baseKind?: TargetScopeKind;
    groupId?: string | null;
    element?: HTMLElement | null;
  },
): AnchorScopeOption[] {
  const inferredKind: TargetScopeKind =
    options?.baseKind ??
    (anchor.scopeLabel === "selection"
      ? "selection"
      : anchor.line_start != null
        ? "line"
        : anchor.symbol
          ? "symbol"
          : "file");

  const baseLabel =
    inferredKind === "selection"
      ? "Selection"
      : inferredKind === "line"
        ? anchor.line_start != null &&
          anchor.line_end != null &&
          anchor.line_end !== anchor.line_start
          ? `Lines ${anchor.line_start}–${anchor.line_end}`
          : anchor.line_start != null
            ? `Line ${anchor.line_start}`
            : "Line"
        : inferredKind === "group"
          ? (anchor.scopeLabel ?? "Change Group")
          : inferredKind === "symbol"
            ? (anchor.scopeLabel ??
              anchor.symbol?.split("::").pop()?.split(".").pop() ??
              "Symbol")
            : (anchor.scopeLabel ??
              (anchor.file ? fileBasename(anchor.file) : "File"));

  const scopes: AnchorScopeOption[] = [
    {
      kind: inferredKind,
      label: baseLabel,
      anchor,
    },
  ];

  const domSymbolId =
    options?.element?.closest<HTMLElement>("[data-task-symbol]")?.dataset
      .taskSymbol;
  const symbolFromDom =
    domSymbolId && delta
      ? (delta.symbols.find((item) => item.id === domSymbolId) ?? null)
      : null;
  const symbolFromAnchor =
    symbolFromDom ??
    findSymbolForAnchor(delta, anchor) ??
    (anchor.line_start != null
      ? findSymbolAtLine(delta, anchor.file ?? undefined, anchor.line_start)
      : null);

  if (
    symbolFromAnchor &&
    inferredKind !== "symbol" &&
    inferredKind !== "group"
  ) {
    const symbolAnchor = buildSymbolAnchor(symbolFromAnchor, anchor.surface);
    if (symbolAnchor) {
      scopes.push({
        kind: "symbol",
        label: shortSymbolName(symbolFromAnchor),
        anchor: symbolAnchor,
      });
    }
  }

  if (anchor.surface === "changes" && inferredKind !== "group") {
    const groupId =
      options?.groupId ??
      options?.element?.closest<HTMLElement>("[data-task-group]")?.dataset
        .taskGroup ??
      findGroupIdForSymbol(delta, symbolFromAnchor?.id);
    if (groupId) {
      const groupAnchor = buildGroupAnchor(delta, groupId, anchor.surface, {
        ...anchor,
        quote: undefined,
      });
      if (groupAnchor) {
        scopes.push({
          kind: "group",
          label: groupLabel(delta, groupId),
          anchor: groupAnchor,
        });
      }
    }
  }

  return scopes;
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
    rect: rectOf(lineElement),
    lineElement,
  };
}

export interface FindAnchorOptions {
  /** Match line-anchored tasks across both Code and Changes surfaces. */
  crossSurface?: boolean;
  /** Do not fall back to a file container when `line_start` is specified. */
  strictLine?: boolean;
}

export function findAnchorElement(
  mainPanel: HTMLElement,
  anchor: TaskAnchorFields,
  delta: SystemDelta | null,
  options?: FindAnchorOptions,
): HTMLElement | null {
  const surface: WorkspaceSurface =
    anchor.surface === "code" ? "code" : "changes";
  const matchesSurface = (element: HTMLElement) => {
    if (options?.crossSurface) return true;
    const elementSurface = surfaceOfElement(element);
    return !elementSurface || elementSurface === surface;
  };
  if (anchor.file && anchor.line_start != null) {
    const file = anchor.file;
    const line = String(anchor.line_start);
    const candidates = Array.from(
      mainPanel.querySelectorAll<HTMLElement>("[data-task-line]"),
    );
    const match = candidates.find((element) => {
      if (!isVisibleElement(element) || !matchesSurface(element)) return false;
      if (element.dataset.taskLine !== line) return false;
      const elFile =
        element.dataset.taskFile ??
        element.closest<HTMLElement>("[data-task-file]")?.dataset.taskFile;
      return elFile === file;
    });
    if (match) return match;
    if (options?.strictLine) return null;
  }
  if (anchor.symbol && (options?.crossSurface || surface === "changes")) {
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
