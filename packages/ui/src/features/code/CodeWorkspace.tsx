import type { EditorState } from "@codemirror/state";
import {
  ArrowRight,
  ArrowUpRight,
  FileWarning,
  Loader2,
  Save,
  Search,
  X,
} from "lucide-react";
import type React from "react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  FileConflictError,
  type FileReadResponse,
  fetchNeighborhood,
  fetchSemanticPosition,
  type LanguagePackInfo,
  type ReplacedFileEntry,
  readRepoFile,
  type SaveFileResponse,
  type SemanticPositionResponse,
  saveRepoFile,
  updateEditorBuffer,
} from "../../client";
import { Button } from "../../primitives/Button";
import { EmptyState } from "../../primitives/EmptyState";
import { ErrorBanner } from "../../primitives/ErrorBanner";
import { Modal } from "../../primitives/Modal";
import {
  ToggleButton,
  type ToggleButtonOption,
} from "../../primitives/ToggleButton";
import { languageFromPath } from "../../syntaxHighlight";
import { ICON_SIZE } from "../../tokens";
import {
  type NeighborEntry,
  type NeighborhoodResponse,
  type SemanticLocation,
  type SystemDelta,
  symbolFile,
} from "../../types";
import { type Coordinate, formatFileLineLabel } from "../navigation/trail";
import {
  moveItem,
  type TabDropPosition,
  useTabDragReorder,
} from "../tabReorder";
import {
  type ChangedLines,
  CodeMirrorEditor,
  type RevealLineRequest,
} from "./CodeMirrorEditor";
import styles from "./CodeWorkspace.module.css";
import { FileTree } from "./FileTree";
import type { OpenFileEntry } from "./fileJump";
import {
  type OpenTabReplaceQuery,
  ProjectSearchPanel,
} from "./ProjectSearchPanel";

const SIDEBAR_OPTIONS: ToggleButtonOption<"files" | "search">[] = [
  { value: "files", label: "Explore" },
  {
    value: "search",
    label: "Search",
    title: "Search across project (Ctrl/Cmd+Shift+F)",
  },
];

interface TabConflict {
  message: string;
  currentHash: string | null;
  currentMtimeMs: number | null;
  currentContent: string | null;
}

interface FileTab {
  path: string;
  content: string;
  savedContent: string;
  hash: string | null;
  mtimeMs: number | null;
  loading: boolean;
  binary: boolean;
  tooLarge: boolean;
  readOnly: boolean;
  reason: string | null;
  error: string | null;
  generation: number;
  saving: boolean;
  saveError: string | null;
  conflict: TabConflict | null;
}

interface CodeWorkspaceProps {
  repo: string;
  delta: SystemDelta | null;
  active: boolean;
  focusRequest: { coordinate: Coordinate; seq: number } | null;
  neighborhoodRequest: { symbolId: string; seq: number } | null;
  lspRequest: {
    file: string;
    line: number;
    column: number;
    mode: "definitions" | "references";
    seq: number;
  } | null;
  languagePacks: LanguagePackInfo[];
  onNavigate: (coordinate: Coordinate) => void;
  onCursorChange?: (file: string, line: number) => void;
  onActiveFileChange?: (file: string | null) => void;
  onOpenFilesChange?: (entries: OpenFileEntry[]) => void;
  onOpenSettings: () => void;
}

function normalizeRepoPath(file: string): string {
  let rel = file.replace(/\\/g, "/");
  while (rel.startsWith("./")) rel = rel.slice(2);
  return rel.replace(/^\/+/, "");
}

function fileBasename(file: string): string {
  const idx = file.lastIndexOf("/");
  return idx >= 0 ? file.slice(idx + 1) || file : file;
}

function parseUnifiedDiffLines(
  diff: string,
  added: Set<number>,
  removed: Set<number>,
): void {
  let newLine = 1;
  for (const raw of diff.split("\n")) {
    if (raw.startsWith("@@")) {
      const match = /\+(\d+)/.exec(raw.slice(2));
      if (match) {
        newLine = Math.max(1, Number.parseInt(match[1], 10));
      }
      continue;
    }
    if (
      raw.startsWith("+++") ||
      raw.startsWith("---") ||
      raw.startsWith("diff --git") ||
      raw.startsWith("index ") ||
      raw.startsWith("\\")
    ) {
      continue;
    }
    if (raw.startsWith("+")) {
      added.add(newLine);
      newLine += 1;
    } else if (raw.startsWith("-")) {
      removed.add(Math.max(1, newLine));
    } else if (raw.startsWith(" ")) {
      newLine += 1;
    }
  }
}

function addRange(target: Set<number>, start: number, end: number): void {
  const from = Math.max(1, start);
  const to = Math.min(Math.max(from, end), from + 4000);
  for (let line = from; line <= to; line += 1) {
    target.add(line);
  }
}

function computeChangedLines(
  delta: SystemDelta | null,
  file: string,
): ChangedLines {
  const added = new Set<number>();
  const removed = new Set<number>();
  if (!delta || !file) return { added, removed };
  const rawFile = delta.files.find((item) => item.file === file);
  if (rawFile?.unified_diff?.includes("@@")) {
    parseUnifiedDiffLines(rawFile.unified_diff, added, removed);
    return { added, removed };
  }
  for (const symbol of delta.symbols) {
    if (symbolFile(symbol) !== file || symbol.role !== "changed") continue;
    // Deleted symbols have no after-file position (their text_diff uses +1,0).
    if (!symbol.after_span) continue;
    if (symbol.text_diff) {
      parseUnifiedDiffLines(symbol.text_diff, added, removed);
    } else if (symbol.ops.includes("created")) {
      addRange(added, symbol.after_span.start_line, symbol.after_span.end_line);
    }
  }
  return { added, removed };
}

function resolveCoordinateTarget(
  coordinate: Coordinate,
  delta: SystemDelta | null,
): { file: string; line: number; endLine?: number } | null {
  const fromSymbol = (symbolId: string) => {
    const symbol = delta?.symbols.find((item) => item.id === symbolId);
    if (!symbol) return null;
    const file = symbolFile(symbol);
    const span = symbol.after_span ?? symbol.before_span;
    if (!file || !span) return null;
    return { file, line: span.start_line, endLine: span.end_line };
  };
  switch (coordinate.kind) {
    case "symbol": {
      if (coordinate.file) {
        const span = delta?.symbols.find((s) => s.id === coordinate.id);
        const resolvedSpan = span?.after_span ?? span?.before_span;
        return {
          file: coordinate.file,
          line: coordinate.line ?? resolvedSpan?.start_line ?? 1,
          endLine: resolvedSpan?.end_line,
        };
      }
      return fromSymbol(coordinate.id);
    }
    case "hunk":
      return {
        file: coordinate.file,
        line: coordinate.lineStart,
        endLine: coordinate.lineEnd,
      };
    case "file":
      return {
        file: coordinate.file,
        line: coordinate.line ?? 1,
        endLine: coordinate.endLine,
      };
    case "file_section":
      return { file: coordinate.file, line: 1 };
    case "task":
      if (coordinate.file) {
        return { file: coordinate.file, line: coordinate.line ?? 1 };
      }
      return null;
    case "group":
    case "section":
      return null;
  }
}

const NON_CODE_LANGUAGES = new Set([
  "json",
  "css",
  "xml",
  "markdown",
  "ini",
  "yaml",
  "bash",
  "sql",
]);

function languageKeyForFile(file: string): string | null {
  const language = languageFromPath(file);
  if (!language || NON_CODE_LANGUAGES.has(language)) return null;
  if (language === "typescript" || language === "javascript") {
    return "typescript";
  }
  return language;
}

function packCoversLanguage(
  pack: LanguagePackInfo,
  languageKey: string,
): boolean {
  if (languageKey === "typescript") {
    return pack.languages.some((lang) =>
      [
        "typescript",
        "tsx",
        "typescriptreact",
        "javascript",
        "jsx",
        "javascriptreact",
      ].includes(lang.toLowerCase()),
    );
  }
  return pack.languages.some(
    (lang) => lang.toLowerCase() === languageKey.toLowerCase(),
  );
}

function wordAt(
  content: string | undefined,
  line: number,
  column: number,
): string {
  if (!content) return "";
  const text = content.split("\n")[line - 1] ?? "";
  if (!text) return "";
  const isWordChar = (ch: string) => /[\w$]/.test(ch);
  let start = Math.min(Math.max(0, column), text.length);
  while (start > 0 && isWordChar(text[start - 1])) start -= 1;
  let end = Math.min(Math.max(0, column), text.length);
  while (end < text.length && isWordChar(text[end])) end += 1;
  return text.slice(start, end);
}

function approximateDefinition(
  delta: SystemDelta | null,
  file: string,
  line: number,
  column: number,
  content: string,
): { file: string; line: number; endLine?: number } | null {
  if (!delta) return null;
  const word = wordAt(content, line, column);
  if (word) {
    const matches = delta.symbols.filter(
      (symbol) =>
        symbol.name === word ||
        symbol.qualified_name.split("::").pop() === word ||
        symbol.qualified_name.split(".").pop() === word,
    );
    if (matches.length === 1) {
      const symbol = matches[0];
      const symbolPath = symbolFile(symbol);
      const span = symbol.after_span ?? symbol.before_span;
      if (symbolPath && span) {
        return {
          file: symbolPath,
          line: span.start_line,
          endLine: span.end_line,
        };
      }
    }
  }
  const enclosing = delta.symbols.find((symbol) => {
    if (symbolFile(symbol) !== file) return false;
    const span = symbol.after_span ?? symbol.before_span;
    return Boolean(span && span.start_line <= line && line <= span.end_line);
  });
  if (enclosing) {
    const symbolPath = symbolFile(enclosing);
    const span = enclosing.after_span ?? enclosing.before_span;
    if (symbolPath && span) {
      return {
        file: symbolPath,
        line: span.start_line,
        endLine: span.end_line,
      };
    }
  }
  return null;
}

function semanticStateMessage(result: SemanticPositionResponse): string | null {
  if (result.state === "starting" || result.state === "indexing") {
    return "Language server is warming up…";
  }
  if (result.state === "error") {
    return result.error
      ? `Language server error: ${result.error}`
      : "Language server error";
  }
  if (result.state === "stopped") {
    return result.error
      ? `Language server unavailable: ${result.error}`
      : "Language server is not running for this file.";
  }
  return null;
}

export const CodeWorkspace: React.FC<CodeWorkspaceProps> = ({
  repo,
  delta,
  active,
  focusRequest,
  neighborhoodRequest,
  lspRequest,
  languagePacks,
  onNavigate,
  onCursorChange,
  onActiveFileChange,
  onOpenFilesChange,
  onOpenSettings,
}) => {
  const [tabs, setTabsState] = useState<Record<string, FileTab>>({});
  const tabsRef = useRef(tabs);
  tabsRef.current = tabs;
  const [order, setOrder] = useState<string[]>([]);
  const orderRef = useRef(order);
  orderRef.current = order;
  const [activePath, setActivePathState] = useState<string | null>(null);
  const activePathRef = useRef(activePath);
  activePathRef.current = activePath;
  const onActiveFileChangeRef = useRef(onActiveFileChange);
  onActiveFileChangeRef.current = onActiveFileChange;
  const onOpenFilesChangeRef = useRef(onOpenFilesChange);
  onOpenFilesChangeRef.current = onOpenFilesChange;
  const lastOpenFilesSigRef = useRef("");

  const notifyOpenFilesIfChanged = useCallback(
    (nextOrder: string[], nextTabs: Record<string, FileTab>) => {
      // The signature encodes tab order and dirty state, so content edits that
      // do not change dirtiness do not re-notify the parent.
      const sig = nextOrder
        .map((path) => {
          const tab = nextTabs[path];
          const dirty = Boolean(tab && tab.content !== tab.savedContent);
          return `${dirty ? "1" : "0"}${path}`;
        })
        .join("\n");
      if (sig === lastOpenFilesSigRef.current) return;
      lastOpenFilesSigRef.current = sig;
      onOpenFilesChangeRef.current?.(
        nextOrder.map((path) => {
          const tab = nextTabs[path];
          return {
            path,
            dirty: Boolean(tab && tab.content !== tab.savedContent),
          };
        }),
      );
    },
    [],
  );

  const applyTabs = useCallback(
    (updater: (prev: Record<string, FileTab>) => Record<string, FileTab>) => {
      const next = updater(tabsRef.current);
      if (next === tabsRef.current) return;
      tabsRef.current = next;
      setTabsState(next);
      notifyOpenFilesIfChanged(orderRef.current, next);
    },
    [notifyOpenFilesIfChanged],
  );

  const updateTab = useCallback(
    (path: string, updater: (tab: FileTab) => FileTab) => {
      applyTabs((prev) => {
        const tab = prev[path];
        if (!tab) return prev;
        return { ...prev, [path]: updater(tab) };
      });
    },
    [applyTabs],
  );

  const applyOrder = useCallback(
    (updater: (prev: string[]) => string[]) => {
      const next = updater(orderRef.current);
      if (next === orderRef.current) return;
      orderRef.current = next;
      setOrder(next);
      notifyOpenFilesIfChanged(next, tabsRef.current);
    },
    [notifyOpenFilesIfChanged],
  );

  const reorderTabs = useCallback(
    (draggedPath: string, targetPath: string, position: TabDropPosition) => {
      applyOrder((prev) => {
        const next = moveItem(
          prev,
          prev.indexOf(draggedPath),
          prev.indexOf(targetPath),
          position,
        );
        return next.every((path, index) => path === prev[index]) ? prev : next;
      });
    },
    [applyOrder],
  );

  const { draggingId, dropTarget, getTabDragProps, getContainerDragProps } =
    useTabDragReorder(reorderTabs);
  const lastTabId = order.length > 0 ? order[order.length - 1] : null;

  const setActivePath = useCallback((path: string | null) => {
    if (activePathRef.current === path) return;
    activePathRef.current = path;
    setActivePathState(path);
    onActiveFileChangeRef.current?.(path);
  }, []);
  const [pendingReveal, setPendingReveal] = useState<
    (RevealLineRequest & { file: string }) | null
  >(null);
  const [findRequest, setFindRequest] = useState<{
    showReplace: boolean;
    seq: number;
  } | null>(null);
  const findSeqRef = useRef(0);
  const [sidebarMode, setSidebarMode] = useState<"files" | "search">("files");
  const [projectSearchFocusSeq, setProjectSearchFocusSeq] = useState(0);
  const [projectSearchExpandReplaceSeq, setProjectSearchExpandReplaceSeq] =
    useState(0);
  const [projectSearchSeed, setProjectSearchSeed] = useState<{
    text: string;
    seq: number;
  } | null>(null);
  const projectSearchSeedSeqRef = useRef(0);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (!(event.metaKey || event.ctrlKey) || !event.shiftKey) return;
      const key = event.key.toLowerCase();
      if (key !== "f" && key !== "h") return;
      event.preventDefault();
      const selected = window.getSelection()?.toString() ?? "";
      const trimmed =
        selected.length > 0 &&
        selected.length <= 200 &&
        !selected.includes("\n")
          ? selected
          : "";
      if (trimmed) {
        projectSearchSeedSeqRef.current += 1;
        setProjectSearchSeed({
          text: trimmed,
          seq: projectSearchSeedSeqRef.current,
        });
      }
      setSidebarMode("search");
      if (key === "h") {
        setProjectSearchExpandReplaceSeq((seq) => seq + 1);
      } else {
        setProjectSearchFocusSeq((seq) => seq + 1);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const dirtyOpenFiles = useMemo(() => {
    const set = new Set<string>();
    for (const [path, tab] of Object.entries(tabs)) {
      if (tab.content !== tab.savedContent) {
        set.add(path);
      }
    }
    return set;
  }, [tabs]);

  const handleDiskFileReplaced = useCallback(
    (entry: ReplacedFileEntry) => {
      applyTabs((prev) => {
        const existing = prev[entry.file];
        if (!existing) return prev;
        // Only update clean tabs directly; dirty tabs are handled via handleReplaceDirtyTab
        if (existing.content !== existing.savedContent) return prev;
        editorStatesRef.current.delete(entry.file);
        return {
          ...prev,
          [entry.file]: {
            ...existing,
            content: entry.content,
            savedContent: entry.content,
            baseHash: entry.hash,
            baseMtimeMs: entry.mtime_ms,
            conflict: null,
            generation: existing.generation + 1,
          },
        };
      });
    },
    [applyTabs],
  );

  const handleReplaceDirtyTab = useCallback(
    (file: string, req: OpenTabReplaceQuery): number => {
      const existing = tabsRef.current[file];
      if (!existing) return 0;
      const lineSet = new Set(req.lines);
      const source = req.regexp
        ? req.query
        : req.query.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
      const pattern = req.wholeWord ? `\\b(?:${source})\\b` : source;
      let re: RegExp;
      try {
        re = new RegExp(pattern, req.caseSensitive ? "g" : "gi");
      } catch {
        return 0;
      }
      let replacedCount = 0;
      const lines = existing.content.split(/(\r\n|\n)/);
      let lineNo = 1;
      for (let i = 0; i < lines.length; i += 2) {
        if (lineSet.has(lineNo)) {
          lines[i] = lines[i].replace(re, (...args) => {
            const match = args[0] as string;
            if (!match) return match;
            replacedCount += 1;
            return req.regexp
              ? match.replace(
                  new RegExp(pattern, req.caseSensitive ? "" : "i"),
                  req.replacement,
                )
              : req.replacement;
          });
        }
        lineNo += 1;
      }
      if (replacedCount === 0) return 0;
      const nextContent = lines.join("");
      editorStatesRef.current.delete(file);
      applyTabs((prev) => {
        const cur = prev[file];
        if (!cur) return prev;
        return {
          ...prev,
          [file]: {
            ...cur,
            content: nextContent,
            generation: cur.generation + 1,
          },
        };
      });
      return replacedCount;
    },
    [applyTabs],
  );
  const [pendingClose, setPendingClose] = useState<string | null>(null);
  const [sidePanelMode, setSidePanelMode] = useState<
    "neighborhood" | "lsp" | null
  >(null);
  const [neighborhood, setNeighborhood] = useState<NeighborhoodResponse | null>(
    null,
  );
  const [neighborSymbolId, setNeighborSymbolId] = useState<string | null>(null);
  const [neighborLoading, setNeighborLoading] = useState(false);
  const [neighborError, setNeighborError] = useState<string | null>(null);
  const [lspResult, setLspResult] = useState<SemanticPositionResponse | null>(
    null,
  );
  const [lspLoading, setLspLoading] = useState(false);
  const [lspError, setLspError] = useState<string | null>(null);
  const [lspAction, setLspAction] = useState<
    "definitions" | "references" | null
  >(null);

  const deltaRef = useRef(delta);
  deltaRef.current = delta;
  const mountedRef = useRef(true);
  const editorStatesRef = useRef<
    Map<string, { state: EditorState; scrollTop: number }>
  >(new Map());
  const revealSeqRef = useRef(0);
  const bufferTimersRef = useRef<Map<string, number>>(new Map());
  const serverMarkedDirtyRef = useRef<Set<string>>(new Set());
  const savingPathsRef = useRef<Set<string>>(new Set());
  const lastFocusSeqRef = useRef<number | null>(null);
  const lastNeighborhoodSeqRef = useRef<number | null>(null);
  const lastLspSeqRef = useRef<number | null>(null);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      for (const timer of bufferTimersRef.current.values()) {
        window.clearTimeout(timer);
      }
      bufferTimersRef.current.clear();
      for (const tab of Object.values(tabsRef.current)) {
        if (tab.content !== tab.savedContent) {
          void updateEditorBuffer(
            { repo, file: tab.path, dirty: false },
            { keepalive: true },
          ).catch(() => {});
        }
      }
    };
  }, [repo]);

  const clearBufferTimer = useCallback((path: string) => {
    const timer = bufferTimersRef.current.get(path);
    if (timer !== undefined) {
      window.clearTimeout(timer);
      bufferTimersRef.current.delete(path);
    }
  }, []);

  const sendBufferClean = useCallback(
    (path: string, keepalive = false) => {
      clearBufferTimer(path);
      serverMarkedDirtyRef.current.delete(path);
      void updateEditorBuffer(
        { repo, file: path, dirty: false },
        { keepalive },
      ).catch(() => {});
    },
    [repo, clearBufferTimer],
  );

  const scheduleBufferSync = useCallback(
    (path: string, content: string) => {
      clearBufferTimer(path);
      const timer = window.setTimeout(() => {
        bufferTimersRef.current.delete(path);
        void updateEditorBuffer({
          repo,
          file: path,
          content,
          dirty: true,
        }).catch(() => {});
      }, 200);
      bufferTimersRef.current.set(path, timer);
    },
    [repo, clearBufferTimer],
  );

  const ensureFileOpen = useCallback(
    async (rawFile: string) => {
      const file = normalizeRepoPath(rawFile);
      if (!file) return;
      const existing = tabsRef.current[file];
      if (existing) {
        setActivePath(file);
        return;
      }
      const loadingTab: FileTab = {
        path: file,
        content: "",
        savedContent: "",
        hash: null,
        mtimeMs: null,
        loading: true,
        binary: false,
        tooLarge: false,
        readOnly: false,
        reason: null,
        error: null,
        generation: 0,
        saving: false,
        saveError: null,
        conflict: null,
      };
      applyTabs((prev) => ({ ...prev, [file]: loadingTab }));
      applyOrder((prev) => (prev.includes(file) ? prev : [...prev, file]));
      setActivePath(file);
      try {
        const res = await readRepoFile(repo, file);
        if (!mountedRef.current) return;
        const content = res.content ?? "";
        updateTab(file, (tab) => ({
          ...tab,
          loading: false,
          content,
          savedContent: content,
          hash: res.hash,
          mtimeMs: res.mtime_ms,
          binary: res.binary,
          tooLarge: res.too_large,
          readOnly: res.read_only,
          reason: res.reason ?? null,
          error: null,
          generation: tab.generation + 1,
        }));
      } catch (err) {
        if (!mountedRef.current) return;
        updateTab(file, (tab) => ({
          ...tab,
          loading: false,
          error: err instanceof Error ? err.message : String(err),
        }));
      }
    },
    [repo, applyTabs, applyOrder, updateTab, setActivePath],
  );

  useEffect(() => {
    const request = focusRequest;
    if (!request) return;
    if (lastFocusSeqRef.current === request.seq) return;
    lastFocusSeqRef.current = request.seq;
    const target = resolveCoordinateTarget(
      request.coordinate,
      deltaRef.current,
    );
    if (!target) return;
    const file = normalizeRepoPath(target.file);
    if (!file) return;
    revealSeqRef.current += 1;
    setPendingReveal({
      file,
      line: target.line,
      endLine: target.endLine,
      seq: revealSeqRef.current,
    });
    void ensureFileOpen(file);
  }, [focusRequest, ensureFileOpen]);

  useEffect(() => {
    if (!pendingReveal) return;
    if (activePath !== pendingReveal.file) return;
    const tab = tabs[activePath];
    if (!tab || tab.loading) return;
    const timer = window.setTimeout(() => {
      setPendingReveal((prev) =>
        prev && prev.seq === pendingReveal.seq ? null : prev,
      );
    }, 0);
    return () => window.clearTimeout(timer);
  }, [pendingReveal, activePath, tabs]);

  const navigateToLocation = useCallback(
    (file: string, line: number, endLine?: number) => {
      const clean = normalizeRepoPath(file);
      if (!clean) return;
      onNavigate({
        kind: "file",
        file: clean,
        line,
        endLine,
        label: formatFileLineLabel(clean, line, endLine),
        surface: "code",
      });
    },
    [onNavigate],
  );

  const handleOpenFromTree = useCallback(
    (file: string) => {
      navigateToLocation(file, 1);
    },
    [navigateToLocation],
  );

  const handleEditorChange = useCallback(
    (path: string, text: string) => {
      const tab = tabsRef.current[path];
      if (!tab) return;
      const nextDirty = text !== tab.savedContent;
      updateTab(path, (current) => ({
        ...current,
        content: text,
        saveError: null,
      }));
      if (nextDirty) {
        if (!serverMarkedDirtyRef.current.has(path)) {
          serverMarkedDirtyRef.current.add(path);
          void updateEditorBuffer({ repo, file: path, dirty: true }).catch(
            () => {},
          );
        }
        scheduleBufferSync(path, text);
      } else {
        sendBufferClean(path);
      }
    },
    [repo, updateTab, scheduleBufferSync, sendBufferClean],
  );

  const handleCursorChange = useCallback(
    (path: string, line: number) => {
      onCursorChange?.(path, line);
    },
    [onCursorChange],
  );

  const handlePersistState = useCallback(
    (file: string, state: EditorState, scrollTop: number) => {
      editorStatesRef.current.set(file, { state, scrollTop });
    },
    [],
  );

  const saveTab = useCallback(
    async (path: string): Promise<boolean> => {
      const tab = tabsRef.current[path];
      if (
        !tab ||
        tab.loading ||
        tab.error ||
        tab.readOnly ||
        tab.binary ||
        tab.tooLarge
      ) {
        return false;
      }
      const sentContent = tab.content;
      savingPathsRef.current.add(path);
      updateTab(path, (current) => ({
        ...current,
        saving: true,
        saveError: null,
      }));
      try {
        const res: SaveFileResponse = await saveRepoFile({
          repo,
          file: path,
          content: sentContent,
          base_hash: tab.hash,
          base_mtime_ms: tab.mtimeMs,
        });
        if (!mountedRef.current) return false;
        updateTab(path, (current) => ({
          ...current,
          saving: false,
          savedContent: sentContent,
          hash: res.hash,
          mtimeMs: res.mtime_ms,
          conflict: null,
          saveError: null,
        }));
        const latest = tabsRef.current[path];
        if (latest && latest.content !== sentContent) {
          serverMarkedDirtyRef.current.add(path);
          scheduleBufferSync(path, latest.content);
        } else {
          clearBufferTimer(path);
          serverMarkedDirtyRef.current.delete(path);
        }
        return true;
      } catch (err) {
        if (!mountedRef.current) return false;
        if (err instanceof FileConflictError) {
          updateTab(path, (current) => ({
            ...current,
            saving: false,
            conflict: {
              message: err.message || "File changed on disk",
              currentHash: err.currentHash,
              currentMtimeMs: err.currentMtimeMs,
              currentContent: err.currentContent,
            },
          }));
        } else {
          updateTab(path, (current) => ({
            ...current,
            saving: false,
            saveError: err instanceof Error ? err.message : String(err),
          }));
        }
        return false;
      } finally {
        savingPathsRef.current.delete(path);
      }
    },
    [repo, updateTab, scheduleBufferSync, clearBufferTimer],
  );

  const closeTabNow = useCallback(
    (path: string) => {
      clearBufferTimer(path);
      sendBufferClean(path);
      editorStatesRef.current.delete(path);
      const idx = orderRef.current.indexOf(path);
      const nextOrder = orderRef.current.filter((item) => item !== path);
      applyOrder(() => nextOrder);
      if (activePathRef.current === path) {
        const nextPath =
          nextOrder.length > 0
            ? (nextOrder[Math.min(Math.max(idx, 0), nextOrder.length - 1)] ??
              null)
            : null;
        setActivePath(nextPath);
      }
      applyTabs((prev) => {
        const next = { ...prev };
        delete next[path];
        return next;
      });
      setPendingClose((current) => (current === path ? null : current));
    },
    [applyTabs, applyOrder, clearBufferTimer, sendBufferClean, setActivePath],
  );

  const requestCloseTab = useCallback(
    (path: string) => {
      const tab = tabsRef.current[path];
      if (!tab) return;
      if (tab.content !== tab.savedContent) {
        setPendingClose(path);
      } else {
        closeTabNow(path);
      }
    },
    [closeTabNow],
  );

  const reloadConflict = useCallback(
    (path: string) => {
      const tab = tabsRef.current[path];
      if (!tab?.conflict) return;
      const conflict = tab.conflict;
      if (conflict.currentContent === null) {
        updateTab(path, (current) => ({
          ...current,
          conflict: null,
          readOnly: true,
          reason:
            "The file changed on disk and can no longer be opened as text.",
          error: "File changed on disk and cannot be reloaded as text.",
        }));
        return;
      }
      editorStatesRef.current.delete(path);
      updateTab(path, (current) => ({
        ...current,
        content: conflict.currentContent ?? "",
        savedContent: conflict.currentContent ?? "",
        hash: conflict.currentHash,
        mtimeMs: conflict.currentMtimeMs,
        conflict: null,
        error: null,
        saveError: null,
        readOnly: false,
        generation: current.generation + 1,
      }));
      sendBufferClean(path);
    },
    [updateTab, sendBufferClean],
  );

  const keepMine = useCallback(
    (path: string) => {
      const tab = tabsRef.current[path];
      if (!tab?.conflict) return;
      const conflict = tab.conflict;
      updateTab(path, (current) => ({
        ...current,
        hash: conflict.currentHash,
        mtimeMs: conflict.currentMtimeMs,
        conflict: null,
        saveError: null,
      }));
      const latest = tabsRef.current[path];
      if (latest && latest.content !== latest.savedContent) {
        serverMarkedDirtyRef.current.add(path);
        scheduleBufferSync(path, latest.content);
      }
    },
    [updateTab, scheduleBufferSync],
  );

  const checkExternalChanges = useCallback(async () => {
    if (!mountedRef.current) return;
    const snapshot = Object.values(tabsRef.current);
    for (const tab of snapshot) {
      if (
        tab.loading ||
        tab.error ||
        tab.binary ||
        tab.tooLarge ||
        !tab.hash ||
        tab.conflict ||
        savingPathsRef.current.has(tab.path)
      ) {
        continue;
      }
      let res: FileReadResponse;
      try {
        res = await readRepoFile(repo, tab.path);
      } catch {
        continue;
      }
      if (!mountedRef.current) return;
      if (!res.hash || res.hash === tab.hash) continue;
      const latest = tabsRef.current[tab.path];
      if (!latest || latest.hash === res.hash || latest.conflict) continue;
      if (latest.content !== latest.savedContent) {
        updateTab(tab.path, (current) => ({
          ...current,
          conflict: {
            message: `${tab.path} changed on disk since it was opened`,
            currentHash: res.hash,
            currentMtimeMs: res.mtime_ms,
            currentContent: res.content,
          },
        }));
      } else {
        const savedState = editorStatesRef.current.get(tab.path);
        let revealLine = 1;
        if (savedState) {
          try {
            const head = savedState.state.selection.main.head;
            revealLine = savedState.state.doc.lineAt(head).number;
          } catch {
            revealLine = 1;
          }
        }
        editorStatesRef.current.delete(tab.path);
        updateTab(tab.path, (current) => ({
          ...current,
          content: res.content ?? "",
          savedContent: res.content ?? "",
          hash: res.hash,
          mtimeMs: res.mtime_ms,
          conflict: null,
          generation: current.generation + 1,
        }));
        revealSeqRef.current += 1;
        setPendingReveal({
          file: tab.path,
          line: revealLine,
          seq: revealSeqRef.current,
        });
      }
    }
  }, [repo, updateTab]);

  useEffect(() => {
    if (!delta) return;
    const timer = window.setTimeout(() => {
      void checkExternalChanges();
    }, 250);
    return () => window.clearTimeout(timer);
  }, [delta, checkExternalChanges]);

  useEffect(() => {
    const onFocus = () => void checkExternalChanges();
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [checkExternalChanges]);

  const loadNeighborhood = useCallback(
    async (symbolId: string) => {
      setNeighborLoading(true);
      setNeighborError(null);
      try {
        const res = await fetchNeighborhood(repo, symbolId);
        if (!mountedRef.current) return;
        setNeighborhood(res);
      } catch (err) {
        if (!mountedRef.current) return;
        setNeighborhood(null);
        setNeighborError(err instanceof Error ? err.message : String(err));
      } finally {
        if (mountedRef.current) setNeighborLoading(false);
      }
    },
    [repo],
  );

  useEffect(() => {
    const request = neighborhoodRequest;
    if (!request) return;
    if (lastNeighborhoodSeqRef.current === request.seq) return;
    lastNeighborhoodSeqRef.current = request.seq;
    setSidePanelMode("neighborhood");
    setNeighborSymbolId(request.symbolId);
    void loadNeighborhood(request.symbolId);
  }, [neighborhoodRequest, loadNeighborhood]);

  const runLspQuery = useCallback(
    async (
      mode: "definitions" | "references",
      line: number,
      column: number,
      fileOverride?: string,
    ) => {
      const file = fileOverride ?? activePathRef.current;
      if (!file) return;
      setSidePanelMode("lsp");
      setLspAction(mode);
      setLspLoading(true);
      setLspError(null);
      setLspResult(null);
      try {
        const res = await fetchSemanticPosition({
          repo,
          file,
          line,
          column,
        });
        if (!mountedRef.current) return;
        setLspResult(res);
        if (mode === "definitions") {
          const target = res.definitions[0];
          if (target) {
            navigateToLocation(
              target.file,
              target.line,
              Math.max(target.line, target.range.end_line + 1),
            );
          } else {
            const approx = approximateDefinition(
              deltaRef.current,
              file,
              line,
              column,
              tabsRef.current[file]?.content ?? "",
            );
            if (approx) {
              navigateToLocation(approx.file, approx.line, approx.endLine);
            }
          }
        }
      } catch (err) {
        if (!mountedRef.current) return;
        setLspError(err instanceof Error ? err.message : String(err));
      } finally {
        if (mountedRef.current) setLspLoading(false);
      }
    },
    [repo, navigateToLocation],
  );

  useEffect(() => {
    const request = lspRequest;
    if (!request) return;
    if (lastLspSeqRef.current === request.seq) return;
    lastLspSeqRef.current = request.seq;
    void runLspQuery(request.mode, request.line, request.column, request.file);
  }, [lspRequest, runLspQuery]);

  const activeTab = activePath ? (tabs[activePath] ?? null) : null;
  const activeChangedLines = useMemo(
    () => computeChangedLines(delta, activeTab?.path ?? ""),
    [delta, activeTab?.path],
  );
  const activeDirty = Boolean(
    activeTab && activeTab.content !== activeTab.savedContent,
  );

  const languageStatus = useMemo(() => {
    if (!activeTab || activeTab.binary || activeTab.tooLarge) return null;
    const key = languageKeyForFile(activeTab.path);
    if (!key) return null;
    const pack = languagePacks.find((item) => packCoversLanguage(item, key));
    if (pack?.installed && pack.status === "ready") {
      return { key, label: pack.name, ready: true, pack };
    }
    const label = pack?.name ?? key.charAt(0).toUpperCase() + key.slice(1);
    return { key, label, ready: false, pack };
  }, [activeTab, languagePacks]);

  useEffect(() => {
    if (!active) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (
        !(event.metaKey || event.ctrlKey) ||
        event.key.toLowerCase() !== "s"
      ) {
        return;
      }
      if (activePathRef.current) {
        event.preventDefault();
        void saveTab(activePathRef.current);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [active, saveTab]);

  const callers =
    neighborhood?.neighbors.filter((item) => item.direction === "caller") ?? [];
  const callees =
    neighborhood?.neighbors.filter((item) => item.direction === "callee") ?? [];

  const renderNeighborCard = (neighbor: NeighborEntry, idx: number) => (
    <div
      key={`${neighbor.direction}-${neighbor.id}-${idx}`}
      className={styles.neighborCard}
    >
      <button
        type="button"
        className={styles.neighborName}
        onClick={() =>
          navigateToLocation(
            neighbor.file,
            neighbor.span?.start_line ?? 1,
            neighbor.span?.end_line,
          )
        }
        title={`Open ${neighbor.file} in Code`}
      >
        {neighbor.qualified_name}
      </button>
      <div className={styles.neighborMeta}>
        <span>
          {neighbor.file}
          {neighbor.span
            ? `:${neighbor.span.start_line}-${neighbor.span.end_line}`
            : ""}
        </span>
        <span>{neighbor.resolution}</span>
        <span>{neighbor.edge_kind}</span>
      </div>
      {neighbor.snippet && (
        <pre className={styles.neighborSnippet}>{neighbor.snippet}</pre>
      )}
      <div className={styles.neighborActions}>
        <Button
          size="xs"
          onClick={() =>
            navigateToLocation(
              neighbor.file,
              neighbor.span?.start_line ?? 1,
              neighbor.span?.end_line,
            )
          }
        >
          Jump
          <ArrowUpRight size={ICON_SIZE.xs} aria-hidden="true" />
        </Button>
        <Button
          size="xs"
          variant="ghost"
          onClick={() => {
            setNeighborSymbolId(neighbor.id);
            void loadNeighborhood(neighbor.id);
          }}
        >
          Neighbors
          <ArrowRight size={ICON_SIZE.xs} aria-hidden="true" />
        </Button>
      </div>
    </div>
  );

  const renderSemanticLocation = (location: SemanticLocation, idx: number) => {
    const label =
      location.display_name ||
      location.symbol ||
      `${fileBasename(location.file)}:${location.line}`;
    return (
      <button
        key={`${location.file}:${location.line}:${location.column}:${idx}`}
        type="button"
        className={styles.referenceRow}
        onClick={() =>
          navigateToLocation(
            location.file,
            location.line,
            Math.max(location.line, location.range.end_line + 1),
          )
        }
        title={`Open ${location.file}:${location.line} in Code`}
      >
        <span className={styles.referenceName}>{label}</span>
        <span className={styles.referencePath}>
          {location.file}:{location.line}
        </span>
      </button>
    );
  };

  const pendingCloseTab = pendingClose ? tabs[pendingClose] : null;
  const lspNotice = lspResult ? semanticStateMessage(lspResult) : null;

  return (
    <div className={styles.codeWorkspace}>
      <aside
        className={styles.filesPanel}
        aria-label={sidebarMode === "search" ? "Project search" : "Files"}
      >
        <div className={styles.filesHeader}>
          <ToggleButton
            variant="secondary"
            aria-label="Sidebar mode"
            options={SIDEBAR_OPTIONS}
            value={sidebarMode}
            onChange={(next) => {
              setSidebarMode(next);
              if (next === "search") {
                setProjectSearchFocusSeq((seq) => seq + 1);
              }
            }}
          />
        </div>
        {sidebarMode === "files" ? (
          <FileTree
            key={repo}
            repo={repo}
            activePath={activePath}
            onOpenFile={handleOpenFromTree}
          />
        ) : (
          <ProjectSearchPanel
            repoRoot={repo}
            focusSeq={projectSearchFocusSeq}
            expandReplaceSeq={projectSearchExpandReplaceSeq}
            seedQuery={projectSearchSeed}
            dirtyOpenFiles={dirtyOpenFiles}
            onNavigate={(file, line) => void navigateToLocation(file, line)}
            onDiskFileReplaced={handleDiskFileReplaced}
            onReplaceDirtyTab={handleReplaceDirtyTab}
          />
        )}
      </aside>

      <section className={styles.editorArea}>
        <div className={styles.tabsBar}>
          <div
            className={styles.tabsScroll}
            role="tablist"
            aria-label="Open files"
            {...getContainerDragProps(lastTabId)}
          >
            {order.map((path) => {
              const tab = tabs[path];
              if (!tab) return null;
              const isActive = path === activePath;
              const dirty = tab.content !== tab.savedContent;
              const isDragging = path === draggingId;
              const dropPosition =
                dropTarget?.id === path ? dropTarget.position : null;
              return (
                <div
                  key={path}
                  className={`${styles.tab} ${isActive ? styles.tabActive : ""} ${
                    isDragging ? styles.tabDragging : ""
                  } ${
                    dropPosition === "before"
                      ? styles.tabDropBefore
                      : dropPosition === "after"
                        ? styles.tabDropAfter
                        : ""
                  }`}
                  {...getTabDragProps(path)}
                >
                  <button
                    type="button"
                    role="tab"
                    aria-selected={isActive}
                    className={styles.tabLabel}
                    onClick={() => setActivePath(path)}
                    title={path}
                  >
                    {dirty && (
                      <span className={styles.dirtyDot} title="Unsaved changes">
                        ●
                      </span>
                    )}
                    <span className={styles.tabName}>{fileBasename(path)}</span>
                  </button>
                  <button
                    type="button"
                    className={styles.tabClose}
                    onClick={(event) => {
                      event.stopPropagation();
                      requestCloseTab(path);
                    }}
                    title={
                      dirty
                        ? `Close ${path} (unsaved changes)`
                        : `Close ${path}`
                    }
                    aria-label={`Close ${path}`}
                  >
                    <X size={ICON_SIZE.xs} aria-hidden="true" />
                  </button>
                </div>
              );
            })}
          </div>
          {activeTab && (
            <div className={styles.toolbarActions}>
              {activeTab.readOnly && (
                <span className={styles.readOnlyBadge}>Read only</span>
              )}
              {activeTab.saving && (
                <Loader2
                  size={ICON_SIZE.xs}
                  className={styles.spinner}
                  aria-hidden="true"
                />
              )}
              <Button
                size="xs"
                variant="ghost"
                onClick={() => {
                  findSeqRef.current += 1;
                  setFindRequest({
                    showReplace: false,
                    seq: findSeqRef.current,
                  });
                }}
                disabled={
                  activeTab.loading ||
                  Boolean(activeTab.error) ||
                  activeTab.binary ||
                  activeTab.tooLarge
                }
                title="Find in file (Ctrl/Cmd+F)"
              >
                <Search size={ICON_SIZE.xs} aria-hidden="true" />
                Find
              </Button>
              <Button
                size="xs"
                onClick={() => void saveTab(activeTab.path)}
                disabled={
                  !activeDirty ||
                  activeTab.saving ||
                  activeTab.loading ||
                  activeTab.readOnly ||
                  activeTab.binary ||
                  activeTab.tooLarge
                }
                title="Save file (Ctrl/Cmd+S)"
              >
                <Save size={ICON_SIZE.xs} aria-hidden="true" />
                Save
              </Button>
            </div>
          )}
        </div>

        {languageStatus && !languageStatus.ready && (
          <div className={styles.lspPrompt}>
            <span>
              {languageStatus.pack
                ? `${languageStatus.label} language server is not ready — semantic navigation is approximate.`
                : `No language server is available for ${languageStatus.label} — using local navigation.`}
            </span>
            <Button
              size="xs"
              variant="link"
              onClick={onOpenSettings}
              title="Open Language Servers in Settings"
            >
              Open Settings
            </Button>
          </div>
        )}

        {activeTab?.conflict && (
          <div className={styles.conflictBanner} role="alert">
            <span>{activeTab.conflict.message}</span>
            <div className={styles.conflictActions}>
              <Button size="xs" onClick={() => reloadConflict(activeTab.path)}>
                Reload
              </Button>
              <Button
                size="xs"
                variant="ghost"
                onClick={() => keepMine(activeTab.path)}
              >
                Keep mine
              </Button>
            </div>
          </div>
        )}

        {activeTab?.saveError && (
          <ErrorBanner variant="strip">{activeTab.saveError}</ErrorBanner>
        )}

        <div className={styles.editorBody}>
          {!activeTab ? (
            <EmptyState>
              Open a file from the Files tree, or jump from Changes.
            </EmptyState>
          ) : activeTab.loading ? (
            <div className={styles.editorNotice}>
              <Loader2
                size={ICON_SIZE.md}
                className={styles.spinner}
                aria-hidden="true"
              />
              <span>Loading {activeTab.path}…</span>
            </div>
          ) : activeTab.error ? (
            <div className={styles.editorNotice}>
              <ErrorBanner>{activeTab.error}</ErrorBanner>
              <Button size="xs" onClick={() => closeTabNow(activeTab.path)}>
                Close tab
              </Button>
            </div>
          ) : activeTab.binary || activeTab.tooLarge || activeTab.readOnly ? (
            <div className={styles.editorNotice}>
              <FileWarning size={ICON_SIZE.md} aria-hidden="true" />
              <strong>
                {activeTab.binary
                  ? "Binary file"
                  : activeTab.tooLarge
                    ? "File too large to edit"
                    : "Read only"}
              </strong>
              <p>
                {activeTab.reason ??
                  "This file cannot be edited in the Code view."}
              </p>
            </div>
          ) : (
            <CodeMirrorEditor
              key={`${activeTab.path}:${activeTab.generation}`}
              file={activeTab.path}
              initialContent={activeTab.content}
              readOnly={activeTab.readOnly}
              changedLines={activeChangedLines}
              initialState={editorStatesRef.current.get(activeTab.path)?.state}
              initialScrollTop={
                editorStatesRef.current.get(activeTab.path)?.scrollTop
              }
              reveal={
                pendingReveal?.file === activeTab.path ? pendingReveal : null
              }
              findRequest={findRequest}
              onPersistState={handlePersistState}
              onChange={(text) => handleEditorChange(activeTab.path, text)}
              onCursorChange={(position) =>
                handleCursorChange(activeTab.path, position.line)
              }
              onSaveShortcut={() => void saveTab(activeTab.path)}
              onGoToDefinition={(line, column) =>
                void runLspQuery("definitions", line, column, activeTab.path)
              }
              onFindReferences={(line, column) =>
                void runLspQuery("references", line, column, activeTab.path)
              }
              fetchHover={(line, column) =>
                fetchSemanticPosition({
                  repo,
                  file: activeTab.path,
                  line,
                  column,
                })
                  .then((res) => res.hover)
                  .catch(() => null)
              }
            />
          )}
        </div>
      </section>

      {sidePanelMode && (
        <aside className={styles.contextPanel} aria-label="Code context">
          <div className={styles.contextHeader}>
            <strong>
              {sidePanelMode === "neighborhood"
                ? "Neighbors"
                : lspAction === "definitions"
                  ? "Definitions"
                  : "References"}
            </strong>
            <Button
              size="xs"
              variant="ghost"
              onClick={() => setSidePanelMode(null)}
            >
              Close
            </Button>
          </div>

          {sidePanelMode === "neighborhood" && (
            <div className={styles.contextBody}>
              {neighborLoading && (
                <div className={styles.treeMuted}>Loading neighbors…</div>
              )}
              {neighborError && (
                <ErrorBanner variant="text">{neighborError}</ErrorBanner>
              )}
              {!neighborLoading && neighborhood && (
                <>
                  {neighborhood.target && (
                    <div className={styles.contextSummary}>
                      <code>{neighborhood.target.qualified_name}</code>
                      <span>
                        {neighborSymbolId
                          ? `${callers.length} callers · ${callees.length} callees`
                          : ""}
                      </span>
                    </div>
                  )}
                  {callers.length === 0 && callees.length === 0 && (
                    <div className={styles.treeMuted}>
                      No callers or callees found.
                    </div>
                  )}
                  {callers.length > 0 && (
                    <div className={styles.contextSection}>
                      <div className={styles.contextSectionLabel}>
                        Callers ({callers.length})
                      </div>
                      {callers.map(renderNeighborCard)}
                    </div>
                  )}
                  {callees.length > 0 && (
                    <div className={styles.contextSection}>
                      <div className={styles.contextSectionLabel}>
                        Callees ({callees.length})
                      </div>
                      {callees.map(renderNeighborCard)}
                    </div>
                  )}
                </>
              )}
            </div>
          )}

          {sidePanelMode === "lsp" && (
            <div className={styles.contextBody}>
              {lspLoading && (
                <div className={styles.treeMuted}>
                  <Loader2
                    size={ICON_SIZE.xs}
                    className={styles.spinner}
                    aria-hidden="true"
                  />
                  Resolving with language server…
                </div>
              )}
              {lspError && <ErrorBanner variant="text">{lspError}</ErrorBanner>}
              {lspResult && (
                <>
                  {lspNotice && (
                    <div className={styles.lspNotice}>{lspNotice}</div>
                  )}
                  {lspResult.fidelity === "syntax" && (
                    <div className={styles.lspNotice}>
                      Semantic results are unavailable right now; showing
                      approximate navigation where possible.{" "}
                      <Button size="xs" variant="link" onClick={onOpenSettings}>
                        Open Language Servers
                      </Button>
                    </div>
                  )}
                  {lspResult.definitions.length > 0 && (
                    <div className={styles.contextSection}>
                      <div className={styles.contextSectionLabel}>
                        Definitions ({lspResult.definitions.length})
                      </div>
                      {lspResult.definitions.map(renderSemanticLocation)}
                    </div>
                  )}
                  {lspResult.references.length > 0 && (
                    <div className={styles.contextSection}>
                      <div className={styles.contextSectionLabel}>
                        References ({lspResult.references.length})
                      </div>
                      {lspResult.references.map(renderSemanticLocation)}
                    </div>
                  )}
                  {!lspLoading &&
                    lspResult.state !== "starting" &&
                    lspResult.state !== "indexing" &&
                    lspResult.state !== "stopped" &&
                    lspResult.state !== "error" &&
                    lspResult.definitions.length === 0 &&
                    lspResult.references.length === 0 && (
                      <div className={styles.treeMuted}>
                        No definitions or references found at this position.
                      </div>
                    )}
                </>
              )}
            </div>
          )}
        </aside>
      )}

      {pendingCloseTab && (
        <Modal
          aria-label="Close unsaved file"
          onClose={() => {
            if (!pendingCloseTab.saving) setPendingClose(null);
          }}
          header={
            <h3 className={styles.modalTitle}>
              Close {fileBasename(pendingCloseTab.path)} with unsaved changes?
            </h3>
          }
          actions={
            <>
              <Button
                disabled={pendingCloseTab.saving}
                onClick={() => setPendingClose(null)}
              >
                Cancel
              </Button>
              <Button
                disabled={pendingCloseTab.saving}
                onClick={() => {
                  const path = pendingCloseTab.path;
                  setPendingClose(null);
                  closeTabNow(path);
                }}
              >
                Discard
              </Button>
              <Button
                variant="primary"
                disabled={pendingCloseTab.saving || pendingCloseTab.readOnly}
                onClick={() => {
                  const path = pendingCloseTab.path;
                  void (async () => {
                    const saved = await saveTab(path);
                    if (saved) {
                      closeTabNow(path);
                    } else {
                      setPendingClose(null);
                    }
                  })();
                }}
              >
                {pendingCloseTab.saving ? "Saving…" : "Save & close"}
              </Button>
            </>
          }
        >
          <p className={styles.modalBody}>
            Your edits to <code>{pendingCloseTab.path}</code> have not been
            saved. Save them before closing, discard them, or cancel.
          </p>
        </Modal>
      )}
    </div>
  );
};
