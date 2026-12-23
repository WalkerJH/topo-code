import { Check, Loader2, Maximize2, Minimize2, X } from "lucide-react";
import type React from "react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Button } from "../../primitives/Button";
import { ErrorBanner } from "../../primitives/ErrorBanner";
import { Textarea } from "../../primitives/Textarea";
import { ICON_SIZE } from "../../tokens";
import type { SystemDelta, TaskAnchorFields } from "../../types";
import { fileBasename, type WorkspaceSurface } from "../navigation/trail";
import styles from "./TaskCanvasLayer.module.css";
import { TaskComposer } from "./TaskComposer";
import { useTasks } from "./TasksContext";
import { TaskTimeline } from "./TaskTimeline";
import {
  type AnchorDraft,
  buildCursorTarget,
  findAnchorElement,
  type RectLike,
  type ResolvedTarget,
  readSelectionTarget,
  rectToLocal,
  resolveTargetFromElement,
  type TargetScope,
} from "./targeting";
import {
  cleanAnchor,
  findSymbolAtLine,
  formatTaskAnchor,
  hasTaskAnchor,
} from "./taskAnchor";
import {
  extractToolFilePath,
  formatArgPreview,
  formatScopeReceipt,
} from "./taskFormat";
import { anchorFieldsFromView, type SessionViewState } from "./taskModel";

interface TaskCanvasLayerProps {
  delta: SystemDelta | null;
  surface: WorkspaceSurface;
  aimMode: boolean;
  onAimModeChange: (active: boolean) => void;
  tasksLayerVisible: boolean;
  mainPanelRef: React.RefObject<HTMLElement | null>;
  codeCursorRef: {
    current: { file: string; line: number } | null;
  };
  fallbackAnchor: TaskAnchorFields | null;
}

function isEditableElement(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  const tag = target.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
}

function clamp(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, value));
}

function toLocalRect(rect: RectLike, mainPanel: HTMLElement): RectLike {
  return rectToLocal(rect, mainPanel);
}

interface CommandApertureProps {
  anchor: AnchorDraft;
  style: React.CSSProperties;
  onClose: () => void;
}

const CommandAperture: React.FC<CommandApertureProps> = ({
  anchor,
  style,
  onClose,
}) => {
  const { createPinnedTask, onOpenSettings } = useTasks();
  const [prompt, setPrompt] = useState("");
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const formRef = useRef<HTMLFormElement | null>(null);

  useEffect(() => {
    formRef.current?.querySelector<HTMLTextAreaElement>("textarea")?.focus();
  }, []);

  const submit = async () => {
    const trimmed = prompt.trim();
    if (!trimmed || sending) return;
    setSending(true);
    setError(null);
    const result = await createPinnedTask(trimmed, anchor);
    setSending(false);
    if (result.error) {
      setError(result.error);
      return;
    }
    onClose();
  };

  const fileLabel = formatTaskAnchor(anchor);
  const surfaceLabel = anchor.surface === "code" ? "Code" : "Changes";
  const quote = anchor.quote?.trim();

  return (
    <form
      ref={formRef}
      className={styles.aperture}
      style={style}
      onSubmit={(event) => {
        event.preventDefault();
        void submit();
      }}
      aria-label="Command Aperture"
    >
      <div className={styles.aperturePills}>
        <span className={styles.aperturePill}>{surfaceLabel}</span>
        {fileLabel && (
          <span className={styles.aperturePill}>⌖ {fileLabel}</span>
        )}
        {anchor.symbol && (
          <span className={styles.aperturePill} title={anchor.symbol}>
            {anchor.symbol}
          </span>
        )}
        {anchor.scopeLabel &&
          anchor.scopeLabel !== "selection" &&
          anchor.scopeLabel !== "cursor" && (
            <span className={styles.aperturePill}>{anchor.scopeLabel}</span>
          )}
        {quote && (
          <span
            className={`${styles.aperturePill} ${styles.apertureQuote}`}
            title={quote}
          >
            “{quote}”
          </span>
        )}
      </div>
      <div className={styles.apertureRow}>
        <Textarea
          className={styles.apertureInput}
          value={prompt}
          onChange={(event) => setPrompt(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Escape") {
              event.preventDefault();
              onClose();
            } else if (event.key === "Enter" && !event.shiftKey) {
              event.preventDefault();
              void submit();
            }
          }}
          placeholder="Direct this task…"
          rows={2}
          disabled={sending}
        />
        <div className={styles.apertureActions}>
          <Button
            type="submit"
            size="xs"
            variant="primary"
            disabled={sending || !prompt.trim()}
            title="Dispatch task (Enter)"
          >
            {sending ? "…" : "Send"}
          </Button>
          <Button
            size="xs"
            variant="ghost"
            type="button"
            onClick={onClose}
            title="Close (Esc)"
          >
            Esc
          </Button>
        </div>
      </div>
      {error && (
        <div className={styles.apertureError}>
          <ErrorBanner tone="warning" variant="text">
            {error}
          </ErrorBanner>
          <Button size="xs" variant="link" onClick={onOpenSettings}>
            Open Settings
          </Button>
        </div>
      )}
    </form>
  );
};

interface FloatingTaskPlateProps {
  view: SessionViewState;
  anchor: TaskAnchorFields | null;
  style: React.CSSProperties;
}

const FloatingTaskPlate: React.FC<FloatingTaskPlateProps> = ({
  view,
  anchor,
  style,
}) => {
  const {
    closePlate,
    handleResolveSession,
    stopSession,
    onOpenPath,
    resolveSymbol,
    resolvingId,
  } = useTasks();
  const [expanded, setExpanded] = useState(false);
  const [tick, setTick] = useState(0);

  const running = view.status === "running";
  useEffect(() => {
    if (!running) return;
    const id = window.setInterval(() => {
      setTick((value) => value + 1);
    }, 500);
    return () => window.clearInterval(id);
  }, [running]);

  const toolItems = useMemo(() => {
    let lastUser = -1;
    for (let i = view.timeline.length - 1; i >= 0; i -= 1) {
      if (view.timeline[i].kind === "user") {
        lastUser = i;
        break;
      }
    }
    return view.timeline
      .slice(lastUser + 1)
      .filter(
        (
          item,
        ): item is Extract<(typeof view.timeline)[number], { kind: "tool" }> =>
          item.kind === "tool",
      );
  }, [view.timeline]);

  const runningTool = toolItems.find((item) => item.running) ?? null;
  const elapsedMs =
    view.turnStartedAt !== null
      ? Math.max(0, performance.now() - view.turnStartedAt)
      : 0;
  void tick;
  const elapsedLabel =
    elapsedMs < 60000
      ? `${(elapsedMs / 1000).toFixed(1)}s`
      : `${Math.floor(elapsedMs / 60000)}m ${String(
          Math.floor((elapsedMs % 60000) / 1000),
        ).padStart(2, "0")}s`;
  const toolPath = runningTool
    ? extractToolFilePath(runningTool.arguments)
    : null;
  const runningLabel = runningTool
    ? toolPath
      ? `${/edit|write/i.test(runningTool.name) ? "editing" : "reading"} ${fileBasename(toolPath)}`
      : `${runningTool.name} ${formatArgPreview(runningTool.arguments)}`.trim()
    : "working";
  const toolCountLabel = `${toolItems.length} ${
    toolItems.length === 1 ? "tool" : "tools"
  }`;
  const inFlightParts = [
    runningLabel,
    toolItems.length > 0 ? toolCountLabel : "",
    elapsedLabel,
  ].filter(Boolean);

  const errorState =
    view.status === "error" ||
    view.lastError !== null ||
    view.timeline.some((item) => item.kind === "tool" && item.isError);

  return (
    <section
      className={`${styles.plate} ${expanded ? styles.plateExpanded : ""} ${
        errorState ? styles.plateError : ""
      }`}
      style={style}
      role="dialog"
      aria-label="Pinned task"
    >
      <header className={styles.plateHeader}>
        <div className={styles.plateHeading}>
          <div className={styles.plateTitleRow}>
            {anchor && hasTaskAnchor(anchor) && (
              <span
                className={styles.plateAnchor}
                title={`${anchor.surface ?? ""} · ${anchor.file ?? ""} · ${anchor.symbol ?? ""}`}
              >
                ⌖ {formatTaskAnchor(anchor)}
              </span>
            )}
            <span className={styles.plateTitle}>
              {view.summary?.trim() || "Pinned task"}
            </span>
          </div>
          <div className={styles.plateMeta}>
            {running && (
              <span className={styles.statusRunning}>
                <Loader2
                  size={ICON_SIZE.xs}
                  className={styles.spinner}
                  aria-hidden="true"
                />
                running
              </span>
            )}
            {view.status === "error" && (
              <span className={styles.statusError}>error</span>
            )}
            {view.scopeReceipt && view.scopeReceipt.files > 0 && (
              <span className={styles.plateReceipt}>
                {formatScopeReceipt(view.scopeReceipt)}
              </span>
            )}
          </div>
        </div>
        <div className={styles.plateActions}>
          <button
            type="button"
            className={styles.plateIconButton}
            onClick={() => setExpanded((value) => !value)}
            title={expanded ? "Collapse task plate" : "Expand task plate"}
            aria-label={expanded ? "Collapse task plate" : "Expand task plate"}
          >
            {expanded ? (
              <Minimize2 size={ICON_SIZE.sm} aria-hidden="true" />
            ) : (
              <Maximize2 size={ICON_SIZE.sm} aria-hidden="true" />
            )}
          </button>
          <Button
            size="xs"
            disabled={resolvingId === view.sessionId}
            onClick={() => void handleResolveSession(view.sessionId, true)}
            title="Mark task done and move it to Resolved"
          >
            <Check size={ICON_SIZE.xs} aria-hidden="true" />
            {resolvingId === view.sessionId ? "Resolving…" : "Done ✓"}
          </Button>
          <button
            type="button"
            className={styles.plateIconButton}
            onClick={closePlate}
            title="Close task plate"
            aria-label="Close task plate"
          >
            <X size={ICON_SIZE.sm} aria-hidden="true" />
          </button>
        </div>
      </header>

      {running && (
        <div className={styles.inFlightLine} role="status">
          <span className={styles.inFlightText}>
            {inFlightParts.join(" · ")}
          </span>
          <Button
            size="xs"
            variant="danger"
            onClick={() => void stopSession(view.sessionId)}
          >
            Cancel
          </Button>
        </div>
      )}

      <div className={styles.plateConversation}>
        <TaskTimeline
          session={view}
          compact
          onOpenPath={onOpenPath}
          resolveSymbol={resolveSymbol}
        />
      </div>

      <div className={styles.plateFooter}>
        {view.resolvedAt != null ? (
          <div className={styles.plateReadOnly}>Resolved · read-only</div>
        ) : (
          <TaskComposer
            sessionId={view.sessionId}
            placeholder="Reply…"
            compact
          />
        )}
      </div>
    </section>
  );
};

export const TaskCanvasLayer: React.FC<TaskCanvasLayerProps> = ({
  delta,
  surface,
  aimMode,
  onAimModeChange,
  tasksLayerVisible,
  mainPanelRef,
  codeCursorRef,
  fallbackAnchor,
}) => {
  const { viewsById, openPlateTaskId, anchorLostIds } = useTasks();
  const deltaRef = useRef(delta);
  deltaRef.current = delta;
  const surfaceRef = useRef(surface);
  surfaceRef.current = surface;
  const fallbackRef = useRef(fallbackAnchor);
  fallbackRef.current = fallbackAnchor;

  const [selectionTrigger, setSelectionTrigger] = useState<{
    anchor: AnchorDraft;
    left: number;
    top: number;
    key: string;
  } | null>(null);
  const [aperture, setAperture] = useState<{
    anchor: AnchorDraft;
    localRect: RectLike | null;
    key: number;
  } | null>(null);
  const apertureSeqRef = useRef(0);
  const [panelSize, setPanelSize] = useState({ width: 0, height: 0 });
  const [aimTarget, setAimTarget] = useState<ResolvedTarget | null>(null);
  const [aimScopeIndex, setAimScopeIndex] = useState(0);
  const aimTargetRef = useRef<ResolvedTarget | null>(null);
  aimTargetRef.current = aimTarget;
  const aimScopeIndexRef = useRef(aimScopeIndex);
  aimScopeIndexRef.current = aimScopeIndex;
  const aimKeyRef = useRef<string | null>(null);
  const hoverRef = useRef<{
    file: string;
    line: number;
    element: HTMLElement;
  } | null>(null);
  const [platePos, setPlatePos] = useState({ left: 16, top: 16 });

  const plateView = openPlateTaskId
    ? (viewsById[openPlateTaskId] ?? null)
    : null;
  const plateAnchor = plateView
    ? cleanAnchor(anchorFieldsFromView(plateView))
    : null;
  const plateAnchorRef = useRef(plateAnchor);
  plateAnchorRef.current = plateAnchor;

  const openAperture = useCallback(
    (anchor: AnchorDraft, localRect: RectLike | null) => {
      apertureSeqRef.current += 1;
      const selection = window.getSelection();
      if (selection && !selection.isCollapsed) {
        selection.removeAllRanges();
      }
      setSelectionTrigger(null);
      setAperture({
        anchor,
        localRect,
        key: apertureSeqRef.current,
      });
    },
    [],
  );

  useEffect(() => {
    const panel = mainPanelRef.current;
    if (!panel) return;
    const update = () => {
      const rect = panel.getBoundingClientRect();
      setPanelSize((prev) =>
        prev.width === rect.width && prev.height === rect.height
          ? prev
          : { width: rect.width, height: rect.height },
      );
    };
    update();
    const observer =
      typeof ResizeObserver !== "undefined" ? new ResizeObserver(update) : null;
    observer?.observe(panel);
    window.addEventListener("resize", update);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", update);
    };
  }, [mainPanelRef]);

  useEffect(() => {
    if (!tasksLayerVisible || aimMode) {
      setAimTarget(null);
      aimKeyRef.current = null;
      setAimScopeIndex(0);
    }
    if (aimMode) {
      setAperture(null);
    }
  }, [tasksLayerVisible, aimMode]);

  // Universal selection trigger.
  useEffect(() => {
    const panel = mainPanelRef.current;
    if (!panel) return;
    let raf = 0;
    const update = () => {
      raf = 0;
      if (!tasksLayerVisible || aimMode || aperture) {
        setSelectionTrigger(null);
        return;
      }
      const target = readSelectionTarget(surface, deltaRef.current, panel);
      if (!target) {
        setSelectionTrigger(null);
        return;
      }
      const local = toLocalRect(target.rect, panel);
      const left = surface === "code" ? local.left - 34 : local.left;
      const top = local.top + Math.max(0, local.height / 2 - 11);
      const key = [
        target.anchor.file,
        target.anchor.line_start,
        target.anchor.line_end,
        target.anchor.quote,
      ].join("|");
      setSelectionTrigger((prev) =>
        prev && prev.key === key && prev.left === left && prev.top === top
          ? prev
          : { anchor: target.anchor, left, top, key },
      );
    };
    const schedule = () => {
      if (raf) return;
      raf = requestAnimationFrame(update);
    };
    document.addEventListener("selectionchange", schedule);
    panel.addEventListener("scroll", schedule, true);
    panel.addEventListener("pointerup", schedule);
    window.addEventListener("resize", schedule);
    schedule();
    return () => {
      if (raf) cancelAnimationFrame(raf);
      document.removeEventListener("selectionchange", schedule);
      panel.removeEventListener("scroll", schedule, true);
      panel.removeEventListener("pointerup", schedule);
      window.removeEventListener("resize", schedule);
    };
  }, [tasksLayerVisible, aimMode, aperture, surface, mainPanelRef]);

  // Remember the last hovered line so Ctrl/Cmd + . can anchor on Changes.
  useEffect(() => {
    const panel = mainPanelRef.current;
    if (!panel) return;
    const onPointerMove = (event: PointerEvent) => {
      if (aimMode) return;
      if (!(event.target instanceof Element)) return;
      const lineElement = event.target.closest<HTMLElement>("[data-task-line]");
      if (!lineElement || !panel.contains(lineElement)) return;
      const surfaceAttr =
        lineElement.closest<HTMLElement>("[data-surface]")?.dataset.surface;
      if (surfaceAttr && surfaceAttr !== surfaceRef.current) return;
      const line = Number.parseInt(lineElement.dataset.taskLine ?? "", 10);
      const file =
        lineElement.dataset.taskFile ??
        lineElement.closest<HTMLElement>("[data-task-file]")?.dataset.taskFile;
      if (!file || !Number.isFinite(line)) return;
      hoverRef.current = { file, line, element: lineElement };
    };
    panel.addEventListener("pointermove", onPointerMove);
    return () => panel.removeEventListener("pointermove", onPointerMove);
  }, [aimMode, mainPanelRef]);

  // Global Ctrl/Cmd + . shortcut.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented) return;
      if (!(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey) {
        return;
      }
      if (event.key !== ".") return;
      const panel = mainPanelRef.current;
      if (!panel) return;
      if (
        isEditableElement(event.target) &&
        !(event.target instanceof Node && panel.contains(event.target))
      ) {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      if (!tasksLayerVisible || aimMode) return;
      const selection = readSelectionTarget(surface, deltaRef.current, panel);
      if (selection) {
        openAperture(selection.anchor, toLocalRect(selection.rect, panel));
        return;
      }
      if (surface === "code") {
        const built = buildCursorTarget(
          "code",
          deltaRef.current,
          panel,
          codeCursorRef.current,
          fallbackRef.current,
        );
        if (built) {
          openAperture(
            built.anchor,
            built.rect ? toLocalRect(built.rect, panel) : null,
          );
          return;
        }
      }
      const hover = hoverRef.current;
      if (surface === "changes" && hover && hover.element.isConnected) {
        const row =
          hover.element.closest<HTMLElement>(".diffRow") ?? hover.element;
        const symbol = findSymbolAtLine(
          deltaRef.current,
          hover.file,
          hover.line,
        );
        const anchor: AnchorDraft = {
          surface: "changes",
          file: hover.file,
          line_start: hover.line,
          line_end: hover.line,
          symbol: symbol?.qualified_name,
          scopeLabel: `line ${hover.line}`,
        };
        openAperture(anchor, toLocalRect(row.getBoundingClientRect(), panel));
        return;
      }
      const built = buildCursorTarget(
        "changes",
        deltaRef.current,
        panel,
        null,
        fallbackRef.current,
      );
      if (built) {
        openAperture(
          built.anchor,
          built.rect ? toLocalRect(built.rect, panel) : null,
        );
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [
    aimMode,
    codeCursorRef,
    mainPanelRef,
    openAperture,
    surface,
    tasksLayerVisible,
  ]);

  // Aim Mode pointer snapping, click-to-target, and key steering.
  useEffect(() => {
    if (!aimMode || !tasksLayerVisible) return;
    const panel = mainPanelRef.current;
    if (!panel) return;

    const onPointerMove = (event: PointerEvent) => {
      const resolved = resolveTargetFromElement(
        event.target,
        surface,
        deltaRef.current,
        panel,
      );
      if (!resolved) {
        aimKeyRef.current = null;
        setAimTarget(null);
        setAimScopeIndex(0);
        return;
      }
      if (aimKeyRef.current !== resolved.key) {
        aimKeyRef.current = resolved.key;
        setAimScopeIndex(0);
      }
      setAimTarget(resolved);
    };
    const onPointerLeave = () => {
      aimKeyRef.current = null;
      setAimTarget(null);
      setAimScopeIndex(0);
    };
    const onClickCapture = (event: MouseEvent) => {
      const resolved =
        aimTargetRef.current ??
        resolveTargetFromElement(
          event.target,
          surface,
          deltaRef.current,
          panel,
        );
      if (!resolved) return;
      event.preventDefault();
      event.stopPropagation();
      const idx = clamp(
        aimScopeIndexRef.current,
        0,
        Math.max(0, resolved.scopes.length - 1),
      );
      const scope = resolved.scopes[idx];
      if (scope) {
        openAperture(scope.anchor, toLocalRect(scope.rect, panel));
      }
      onAimModeChange(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented) return;
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        onAimModeChange(false);
        return;
      }
      if (event.key !== "ArrowUp" && event.key !== "ArrowDown") return;
      if (
        isEditableElement(event.target) &&
        !(event.target instanceof Node && panel.contains(event.target))
      ) {
        return;
      }
      const count = aimTargetRef.current?.scopes.length ?? 0;
      if (count === 0) return;
      event.preventDefault();
      event.stopPropagation();
      setAimScopeIndex((prev) =>
        clamp(prev + (event.key === "ArrowUp" ? 1 : -1), 0, count - 1),
      );
    };

    panel.addEventListener("pointermove", onPointerMove);
    panel.addEventListener("pointerleave", onPointerLeave);
    panel.addEventListener("click", onClickCapture, true);
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      panel.removeEventListener("pointermove", onPointerMove);
      panel.removeEventListener("pointerleave", onPointerLeave);
      panel.removeEventListener("click", onClickCapture, true);
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, [
    aimMode,
    tasksLayerVisible,
    surface,
    mainPanelRef,
    openAperture,
    onAimModeChange,
  ]);

  // Keep the floating plate near its anchor without disturbing the canvas.
  useEffect(() => {
    if (!openPlateTaskId || !tasksLayerVisible) return;
    const panel = mainPanelRef.current;
    if (!panel) return;
    let cancelled = false;
    const update = () => {
      if (cancelled) return;
      const panelRect = panel.getBoundingClientRect();
      const width = Math.min(380, Math.max(240, panelRect.width - 16));
      const anchor = plateAnchorRef.current;
      const element = anchor
        ? findAnchorElement(panel, anchor, deltaRef.current)
        : null;
      const anchorRect = element?.getBoundingClientRect() ?? null;
      const rawLeft = anchorRect
        ? anchorRect.left - panelRect.left + 48
        : panelRect.width - width - 16;
      const rawTop = anchorRect ? anchorRect.top - panelRect.top + 8 : 48;
      const left = clamp(rawLeft, 8, Math.max(8, panelRect.width - width - 8));
      const top = clamp(rawTop, 8, Math.max(8, panelRect.height - 120));
      setPlatePos((prev) =>
        prev.left === left && prev.top === top ? prev : { left, top },
      );
    };
    update();
    const timer = window.setInterval(update, 150);
    panel.addEventListener("scroll", update, true);
    window.addEventListener("resize", update);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
      panel.removeEventListener("scroll", update, true);
      window.removeEventListener("resize", update);
    };
  }, [openPlateTaskId, tasksLayerVisible, mainPanelRef]);

  if (!tasksLayerVisible) return null;

  const panel = mainPanelRef.current;
  const activeScope: TargetScope | null =
    aimMode && aimTarget
      ? (aimTarget.scopes[
          clamp(aimScopeIndex, 0, Math.max(0, aimTarget.scopes.length - 1))
        ] ?? null)
      : null;
  const activeScopeLocal =
    activeScope && panel ? toLocalRect(activeScope.rect, panel) : null;

  const apertureStyle = (() => {
    if (!aperture) return undefined;
    const width = Math.min(360, Math.max(220, panelSize.width - 16));
    const rect = aperture.localRect;
    const rawLeft = rect
      ? rect.left
      : Math.max(8, panelSize.width - width - 16);
    const rawTop = rect ? rect.bottom + 8 : 48;
    const left = clamp(rawLeft, 8, Math.max(8, panelSize.width - width - 8));
    const top =
      rawTop + 150 > panelSize.height
        ? clamp((rect?.top ?? 48) - 140, 8, Math.max(8, panelSize.height - 160))
        : rawTop;
    return {
      left: `${left}px`,
      top: `${top}px`,
      width: `${width}px`,
    } satisfies React.CSSProperties;
  })();

  return (
    <div className={styles.taskCanvasLayer}>
      {aimMode && activeScope && activeScopeLocal && (
        <div
          className={styles.aimBracket}
          style={{
            left: `${activeScopeLocal.left - 2}px`,
            top: `${activeScopeLocal.top - 2}px`,
            width: `${activeScopeLocal.width + 4}px`,
            height: `${activeScopeLocal.height + 4}px`,
          }}
          aria-hidden="true"
        >
          <span className={styles.aimLabel}>
            ⌖ {activeScope.label} · ↑↓ scope · click
          </span>
        </div>
      )}

      {selectionTrigger && !aimMode && !aperture && (
        <button
          type="button"
          className={styles.selectionTrigger}
          style={{
            left: `${selectionTrigger.left}px`,
            top: `${selectionTrigger.top}px`,
          }}
          onMouseDown={(event) => event.preventDefault()}
          onClick={(event) => {
            event.stopPropagation();
            const panelEl = mainPanelRef.current;
            if (!panelEl) return;
            const rect =
              selectionTrigger.anchor.line_start != null
                ? {
                    left: selectionTrigger.left,
                    top: selectionTrigger.top,
                    width: 1,
                    height: 22,
                    right: selectionTrigger.left + 1,
                    bottom: selectionTrigger.top + 22,
                  }
                : null;
            openAperture(selectionTrigger.anchor, rect);
          }}
          title="Create a Task at this selection (Ctrl/Cmd + .)"
        >
          ⌖ Task
        </button>
      )}

      {aperture && (
        <CommandAperture
          key={aperture.key}
          anchor={aperture.anchor}
          style={apertureStyle ?? {}}
          onClose={() => setAperture(null)}
        />
      )}

      {plateView &&
        tasksLayerVisible &&
        !anchorLostIds.has(plateView.sessionId) && (
          <FloatingTaskPlate
            key={plateView.sessionId}
            view={plateView}
            anchor={plateAnchor}
            style={{
              left: `${platePos.left}px`,
              top: `${platePos.top}px`,
            }}
          />
        )}
    </div>
  );
};
