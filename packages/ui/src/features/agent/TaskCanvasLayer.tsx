import {
  BotMessageSquare,
  Check,
  Loader2,
  Maximize2,
  Minimize2,
  Square,
  X,
} from "lucide-react";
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
  type AnchorScopeOption,
  buildAnchorScopes,
  buildCursorTarget,
  findAnchorElement,
  type RectLike,
  readSelectionTarget,
  rectToLocal,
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
  mainPanelRef: React.RefObject<HTMLElement | null>;
  codeCursorRef: {
    current: { file: string; line: number } | null;
  };
  fallbackAnchor: TaskAnchorFields | null;
}

interface PinnedAnchorTask {
  sessionId: string;
  summary: string;
  anchor: TaskAnchorFields;
  running: boolean;
  error: boolean;
}

interface PositionedAnchorGroup {
  key: string;
  left: number;
  top: number;
  alignRight: boolean;
  tasks: PinnedAnchorTask[];
}

function isRectVisibleInPanel(
  rect: DOMRect,
  element: HTMLElement,
  panel: HTMLElement,
): boolean {
  if (rect.width === 0 || rect.height === 0) return false;
  const panelRect = panel.getBoundingClientRect();
  if (rect.bottom <= panelRect.top || rect.top >= panelRect.bottom) {
    return false;
  }
  let parent = element.parentElement;
  while (parent && parent !== panel) {
    const overflowY = window.getComputedStyle(parent).overflowY;
    if (
      overflowY === "auto" ||
      overflowY === "scroll" ||
      overflowY === "hidden" ||
      overflowY === "clip"
    ) {
      const parentRect = parent.getBoundingClientRect();
      if (rect.bottom <= parentRect.top || rect.top >= parentRect.bottom) {
        return false;
      }
    }
    parent = parent.parentElement;
  }
  return true;
}

function anchorGroupsEqual(
  a: PositionedAnchorGroup[],
  b: PositionedAnchorGroup[],
): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i += 1) {
    const ga = a[i];
    const gb = b[i];
    if (
      ga.key !== gb.key ||
      ga.left !== gb.left ||
      ga.top !== gb.top ||
      ga.alignRight !== gb.alignRight ||
      ga.tasks.length !== gb.tasks.length
    ) {
      return false;
    }
    for (let j = 0; j < ga.tasks.length; j += 1) {
      const ta = ga.tasks[j];
      const tb = gb.tasks[j];
      if (
        ta.sessionId !== tb.sessionId ||
        ta.summary !== tb.summary ||
        ta.running !== tb.running ||
        ta.error !== tb.error
      ) {
        return false;
      }
    }
  }
  return true;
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
  scopes: AnchorScopeOption[];
  style: React.CSSProperties;
  onClose: () => void;
}

const CommandAperture: React.FC<CommandApertureProps> = ({
  scopes,
  style,
  onClose,
}) => {
  const { createPinnedTask, onOpenSettings } = useTasks();
  const [scopeIndex, setScopeIndex] = useState(0);
  const [prompt, setPrompt] = useState("");
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const formRef = useRef<HTMLFormElement | null>(null);

  const activeScope =
    scopes[clamp(scopeIndex, 0, Math.max(0, scopes.length - 1))];
  const anchor = activeScope.anchor;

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
      {scopes.length > 1 && (
        <fieldset className={styles.apertureScopes} aria-label="Anchor scope">
          <span className={styles.apertureScopeCaption}>Scope</span>
          <div className={styles.apertureScopeGroup}>
            {scopes.map((scope, index) => {
              const selected = index === scopeIndex;
              return (
                <button
                  key={`${scope.kind}:${scope.label}`}
                  type="button"
                  aria-pressed={selected}
                  className={`${styles.apertureScopeBtn} ${
                    selected ? styles.apertureScopeBtnActive : ""
                  }`}
                  onClick={() => setScopeIndex(index)}
                  title={`Anchor to ${scope.label}`}
                >
                  {scope.label}
                </button>
              );
            })}
          </div>
        </fieldset>
      )}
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
      data-task-plate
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
          {running ? (
            <Button
              size="xs"
              variant="danger"
              onClick={() => void stopSession(view.sessionId)}
              title="Stop running task"
            >
              <Square size={ICON_SIZE.xs} aria-hidden="true" />
              Stop
            </Button>
          ) : (
            <Button
              size="xs"
              disabled={resolvingId === view.sessionId}
              onClick={() => void handleResolveSession(view.sessionId, true)}
              title="Resolve task and move it to Resolved"
            >
              <Check size={ICON_SIZE.xs} aria-hidden="true" />
              {resolvingId === view.sessionId ? "Resolving…" : "Resolve"}
            </Button>
          )}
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
  mainPanelRef,
  codeCursorRef,
  fallbackAnchor,
}) => {
  const {
    openTasks,
    viewsById,
    openPlateTaskId,
    toggleTaskPlate,
    anchorLostIds,
    apertureRequest,
    clearApertureRequest,
  } = useTasks();
  const deltaRef = useRef(delta);
  deltaRef.current = delta;
  const surfaceRef = useRef(surface);
  surfaceRef.current = surface;
  const fallbackRef = useRef(fallbackAnchor);
  fallbackRef.current = fallbackAnchor;

  const [selectionTrigger, setSelectionTrigger] = useState<{
    anchor: AnchorDraft;
    lineElement: HTMLElement;
    left: number;
    top: number;
    key: string;
  } | null>(null);
  const [aperture, setAperture] = useState<{
    scopes: AnchorScopeOption[];
    localRect: RectLike | null;
    key: number;
  } | null>(null);
  const apertureSeqRef = useRef(0);
  const [panelSize, setPanelSize] = useState({ width: 0, height: 0 });
  const hoverRef = useRef<{
    file: string;
    line: number;
    element: HTMLElement;
  } | null>(null);
  const [platePos, setPlatePos] = useState({ left: 16, top: 16 });
  const [anchorGroups, setAnchorGroups] = useState<PositionedAnchorGroup[]>([]);
  const [openGroupKey, setOpenGroupKey] = useState<string | null>(null);

  const pinnedTasks = useMemo<PinnedAnchorTask[]>(() => {
    const result: PinnedAnchorTask[] = [];
    for (const item of openTasks) {
      if (anchorLostIds.has(item.session_id)) continue;
      const view = viewsById[item.session_id];
      const anchor = cleanAnchor(
        view
          ? anchorFieldsFromView(view)
          : {
              surface: item.surface ?? null,
              file: item.file ?? null,
              line_start: item.line_start ?? null,
              line_end: item.line_end ?? null,
              symbol: item.symbol ?? null,
            },
      );
      if (!anchor) continue;
      const status = view?.status ?? item.status;
      const running = status === "running";
      const error =
        status === "error" ||
        (view != null &&
          (view.lastError !== null ||
            view.timeline.some(
              (entry) => entry.kind === "tool" && entry.isError,
            )));
      const summary =
        view?.summary?.trim() || item.summary?.trim() || "Pinned task";
      result.push({
        sessionId: item.session_id,
        summary,
        anchor,
        running,
        error,
      });
    }
    return result;
  }, [openTasks, viewsById, anchorLostIds]);

  const plateView = openPlateTaskId
    ? (viewsById[openPlateTaskId] ?? null)
    : null;
  const plateAnchor = plateView
    ? cleanAnchor(anchorFieldsFromView(plateView))
    : null;
  const plateAnchorRef = useRef(plateAnchor);
  plateAnchorRef.current = plateAnchor;

  const openAperture = useCallback(
    (scopes: AnchorScopeOption[], localRect: RectLike | null) => {
      if (scopes.length === 0) return;
      apertureSeqRef.current += 1;
      const selection = window.getSelection();
      if (selection && !selection.isCollapsed) {
        selection.removeAllRanges();
      }
      setSelectionTrigger(null);
      setOpenGroupKey(null);
      setAperture({
        scopes,
        localRect,
        key: apertureSeqRef.current,
      });
    },
    [],
  );

  useEffect(() => {
    if (!apertureRequest) return;
    const panel = mainPanelRef.current;
    const localRect =
      panel && apertureRequest.element?.isConnected
        ? toLocalRect(apertureRequest.element.getBoundingClientRect(), panel)
        : null;
    const scopes = buildAnchorScopes(apertureRequest.anchor, deltaRef.current, {
      baseKind: apertureRequest.baseKind,
      groupId: apertureRequest.groupId,
      element: apertureRequest.element,
    });
    openAperture(scopes, localRect);
    clearApertureRequest();
  }, [apertureRequest, clearApertureRequest, mainPanelRef, openAperture]);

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

  // Universal selection trigger.
  useEffect(() => {
    const panel = mainPanelRef.current;
    if (!panel) return;
    let raf = 0;
    let pointerSelecting = false;
    const update = () => {
      raf = 0;
      if (aperture || pointerSelecting) {
        setSelectionTrigger(null);
        return;
      }
      const target = readSelectionTarget(surface, deltaRef.current, panel);
      if (!target) {
        setSelectionTrigger(null);
        return;
      }
      const local = toLocalRect(target.rect, panel);
      const left = local.left;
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
          : {
              anchor: target.anchor,
              lineElement: target.lineElement,
              left,
              top,
              key,
            },
      );
    };
    const schedule = () => {
      if (raf) return;
      raf = requestAnimationFrame(update);
    };
    const onPointerDown = (event: PointerEvent) => {
      if (event.button !== 0) return;
      if (
        event.target instanceof Element &&
        event.target.closest("[data-task-ui]")
      ) {
        return;
      }
      pointerSelecting = true;
      setSelectionTrigger(null);
    };
    const onPointerUp = () => {
      if (!pointerSelecting) return;
      pointerSelecting = false;
      schedule();
    };
    const onWindowBlur = () => {
      pointerSelecting = false;
    };
    document.addEventListener("selectionchange", schedule);
    panel.addEventListener("pointerdown", onPointerDown);
    panel.addEventListener("scroll", schedule, true);
    window.addEventListener("pointerup", onPointerUp);
    window.addEventListener("pointercancel", onPointerUp);
    window.addEventListener("blur", onWindowBlur);
    window.addEventListener("resize", schedule);
    schedule();
    return () => {
      if (raf) cancelAnimationFrame(raf);
      document.removeEventListener("selectionchange", schedule);
      panel.removeEventListener("pointerdown", onPointerDown);
      panel.removeEventListener("scroll", schedule, true);
      window.removeEventListener("pointerup", onPointerUp);
      window.removeEventListener("pointercancel", onPointerUp);
      window.removeEventListener("blur", onWindowBlur);
      window.removeEventListener("resize", schedule);
    };
  }, [aperture, surface, mainPanelRef]);

  // Remember the last hovered line so Ctrl/Cmd + . can anchor on Changes.
  useEffect(() => {
    const panel = mainPanelRef.current;
    if (!panel) return;
    const onPointerMove = (event: PointerEvent) => {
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
  }, [mainPanelRef]);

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
      const selection = readSelectionTarget(surface, deltaRef.current, panel);
      if (selection) {
        openAperture(
          buildAnchorScopes(selection.anchor, deltaRef.current, {
            baseKind: "selection",
            element: selection.lineElement,
          }),
          toLocalRect(selection.rect, panel),
        );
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
            buildAnchorScopes(built.anchor, deltaRef.current, {
              baseKind: "line",
            }),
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
        openAperture(
          buildAnchorScopes(anchor, deltaRef.current, {
            baseKind: "line",
            element: hover.element,
          }),
          toLocalRect(row.getBoundingClientRect(), panel),
        );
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
          buildAnchorScopes(built.anchor, deltaRef.current),
          built.rect ? toLocalRect(built.rect, panel) : null,
        );
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [codeCursorRef, mainPanelRef, openAperture, surface]);

  // Position mini-anchor buttons over line numbers for visible pinned tasks.
  useEffect(() => {
    const panel = mainPanelRef.current;
    if (!panel) return;
    let raf = 0;
    const recompute = () => {
      raf = 0;
      if (pinnedTasks.length === 0) {
        setAnchorGroups((prev) => (prev.length === 0 ? prev : []));
        return;
      }
      const byElement = new Map<HTMLElement, PinnedAnchorTask[]>();
      for (const task of pinnedTasks) {
        const element = findAnchorElement(panel, task.anchor, delta, {
          crossSurface: true,
          strictLine: true,
        });
        if (!element) continue;
        const list = byElement.get(element);
        if (list) {
          list.push(task);
        } else {
          byElement.set(element, [task]);
        }
      }
      const next: PositionedAnchorGroup[] = [];
      for (const [element, groupTasks] of byElement) {
        const rect = element.getBoundingClientRect();
        if (!isRectVisibleInPanel(rect, element, panel)) continue;
        const local = toLocalRect(rect, panel);
        const isLine = element.hasAttribute("data-task-line");
        const top = isLine
          ? Math.round(local.top + Math.max(0, local.height / 2 - 11))
          : Math.round(local.top + 6);
        const multi = groupTasks.length > 1;
        const minGutterWidth = multi ? 76 : 30;
        const alignRight = isLine && local.left >= minGutterWidth;
        const left = alignRight
          ? Math.round(local.left - 4)
          : Math.round(Math.max(4, isLine ? 4 : local.left + 4));
        const key = `${surface}:${groupTasks.map((t) => t.sessionId).join("|")}`;
        next.push({
          key,
          left,
          top,
          alignRight,
          tasks: groupTasks,
        });
      }
      setAnchorGroups((prev) => (anchorGroupsEqual(prev, next) ? prev : next));
    };
    const schedule = () => {
      if (raf) return;
      raf = requestAnimationFrame(recompute);
    };
    recompute();
    panel.addEventListener("scroll", schedule, true);
    window.addEventListener("resize", schedule);
    const resizeObserver =
      typeof ResizeObserver !== "undefined"
        ? new ResizeObserver(schedule)
        : null;
    resizeObserver?.observe(panel);
    const mutationObserver =
      typeof MutationObserver !== "undefined"
        ? new MutationObserver(schedule)
        : null;
    mutationObserver?.observe(panel, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ["data-task-line", "data-task-file", "aria-hidden"],
    });
    return () => {
      if (raf) cancelAnimationFrame(raf);
      panel.removeEventListener("scroll", schedule, true);
      window.removeEventListener("resize", schedule);
      resizeObserver?.disconnect();
      mutationObserver?.disconnect();
    };
  }, [mainPanelRef, pinnedTasks, surface, delta]);

  // Dismiss the multi-task anchor picker on outside click or Escape.
  useEffect(() => {
    if (!openGroupKey) return;
    const onPointerDown = (event: PointerEvent) => {
      if (
        event.target instanceof Element &&
        event.target.closest("[data-task-anchor-group]")
      ) {
        return;
      }
      setOpenGroupKey(null);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setOpenGroupKey(null);
      }
    };
    document.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [openGroupKey]);

  // Keep the floating plate near its anchor without disturbing the canvas.
  useEffect(() => {
    if (!openPlateTaskId) return;
    const panel = mainPanelRef.current;
    if (!panel) return;
    let cancelled = false;
    const update = () => {
      if (cancelled) return;
      const panelRect = panel.getBoundingClientRect();
      const width = Math.min(380, Math.max(240, panelRect.width - 16));
      const anchor = plateAnchorRef.current;
      const element = anchor
        ? findAnchorElement(panel, anchor, deltaRef.current, {
            crossSurface: true,
          })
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
  }, [openPlateTaskId, mainPanelRef]);

  const openGroup = openGroupKey
    ? (anchorGroups.find((group) => group.key === openGroupKey) ?? null)
    : null;

  const groupPopoverStyle = (() => {
    if (!openGroup) return undefined;
    const width = Math.min(260, Math.max(180, panelSize.width - 16));
    const rawLeft = openGroup.alignRight
      ? Math.max(8, openGroup.left - 72)
      : openGroup.left;
    const left = clamp(rawLeft, 8, Math.max(8, panelSize.width - width - 8));
    const estimatedHeight = Math.min(220, openGroup.tasks.length * 32 + 12);
    const belowTop = openGroup.top + 26;
    const top =
      belowTop + estimatedHeight > panelSize.height
        ? clamp(
            openGroup.top - estimatedHeight - 4,
            8,
            Math.max(8, panelSize.height - estimatedHeight - 8),
          )
        : belowTop;
    return {
      left: `${left}px`,
      top: `${top}px`,
      width: `${width}px`,
    } satisfies React.CSSProperties;
  })();

  const apertureStyle = (() => {
    if (!aperture) return undefined;
    const width = Math.min(380, Math.max(220, panelSize.width - 16));
    const rect = aperture.localRect;
    const rawLeft = rect
      ? rect.left
      : Math.max(8, panelSize.width - width - 16);
    const rawTop = rect ? rect.bottom + 8 : 48;
    const left = clamp(rawLeft, 8, Math.max(8, panelSize.width - width - 8));
    const top =
      rawTop + 170 > panelSize.height
        ? clamp((rect?.top ?? 48) - 160, 8, Math.max(8, panelSize.height - 180))
        : rawTop;
    return {
      left: `${left}px`,
      top: `${top}px`,
      width: `${width}px`,
    } satisfies React.CSSProperties;
  })();

  return (
    <div className={styles.taskCanvasLayer} data-task-ui="true">
      {anchorGroups.map((group) => {
        if (group.tasks.length === 1) {
          const task = group.tasks[0];
          const active = openPlateTaskId === task.sessionId;
          const anchorLabel = formatTaskAnchor(task.anchor);
          const title = [
            task.summary,
            anchorLabel ? `(${anchorLabel})` : "",
            active ? "— Click to hide task" : "— Click to show task",
          ]
            .filter(Boolean)
            .join(" ");
          return (
            <button
              key={group.key}
              type="button"
              data-task-anchor-group={group.key}
              aria-pressed={active}
              aria-label={title}
              title={title}
              className={`${styles.anchorButton} ${
                group.alignRight ? styles.anchorButtonRight : ""
              } ${active ? styles.anchorButtonActive : ""} ${
                task.running ? styles.anchorButtonRunning : ""
              } ${task.error ? styles.anchorButtonError : ""}`}
              style={{
                left: `${group.left}px`,
                top: `${group.top}px`,
              }}
              onMouseDown={(event) => event.preventDefault()}
              onClick={(event) => {
                event.stopPropagation();
                setOpenGroupKey(null);
                toggleTaskPlate(task.sessionId);
              }}
            >
              <BotMessageSquare size={ICON_SIZE.xs} aria-hidden="true" />
              {task.running && (
                <Loader2
                  size={ICON_SIZE.xs}
                  className={styles.spinner}
                  aria-hidden="true"
                />
              )}
            </button>
          );
        }

        const anyRunning = group.tasks.some((task) => task.running);
        const anyError = group.tasks.some((task) => task.error);
        const anyOpen =
          openGroupKey === group.key ||
          group.tasks.some((task) => task.sessionId === openPlateTaskId);
        const countLabel = `${group.tasks.length} tasks`;
        return (
          <button
            key={group.key}
            type="button"
            data-task-anchor-group={group.key}
            aria-expanded={openGroupKey === group.key}
            aria-label={`${countLabel} anchored here`}
            title={`${countLabel} anchored here — click to choose`}
            className={`${styles.anchorButton} ${styles.anchorButtonMulti} ${
              group.alignRight ? styles.anchorButtonRight : ""
            } ${anyOpen ? styles.anchorButtonActive : ""} ${
              anyRunning ? styles.anchorButtonRunning : ""
            } ${anyError ? styles.anchorButtonError : ""}`}
            style={{
              left: `${group.left}px`,
              top: `${group.top}px`,
            }}
            onMouseDown={(event) => event.preventDefault()}
            onClick={(event) => {
              event.stopPropagation();
              setOpenGroupKey((prev) =>
                prev === group.key ? null : group.key,
              );
            }}
          >
            <BotMessageSquare size={ICON_SIZE.xs} aria-hidden="true" />
            <span>{countLabel}</span>
            {anyRunning && (
              <Loader2
                size={ICON_SIZE.xs}
                className={styles.spinner}
                aria-hidden="true"
              />
            )}
          </button>
        );
      })}

      {openGroup && (
        <div
          className={styles.anchorPopover}
          style={groupPopoverStyle}
          role="menu"
          aria-label="Pinned tasks at this anchor"
          data-task-anchor-group={openGroup.key}
        >
          {openGroup.tasks.map((task) => {
            const active = openPlateTaskId === task.sessionId;
            return (
              <button
                key={task.sessionId}
                type="button"
                role="menuitem"
                className={`${styles.anchorPopoverItem} ${
                  active ? styles.anchorPopoverItemActive : ""
                } ${task.error ? styles.anchorPopoverItemError : ""}`}
                onClick={(event) => {
                  event.stopPropagation();
                  toggleTaskPlate(task.sessionId);
                  setOpenGroupKey(null);
                }}
                title={task.summary}
              >
                <span className={styles.anchorPopoverIcon}>
                  <BotMessageSquare size={ICON_SIZE.xs} aria-hidden="true" />
                </span>
                <span className={styles.anchorPopoverSummary}>
                  {task.summary}
                </span>
                {task.running && (
                  <Loader2
                    size={ICON_SIZE.xs}
                    className={styles.spinner}
                    aria-hidden="true"
                  />
                )}
              </button>
            );
          })}
        </div>
      )}

      {selectionTrigger && !aperture && (
        <button
          type="button"
          className={`${styles.selectionTrigger} ${styles.selectionTriggerGutter}`}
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
            openAperture(
              buildAnchorScopes(selectionTrigger.anchor, deltaRef.current, {
                baseKind: "selection",
                element: selectionTrigger.lineElement,
              }),
              rect,
            );
          }}
          title="Create a Task at this selection (Ctrl/Cmd + .)"
        >
          <BotMessageSquare size={ICON_SIZE.sm} aria-hidden="true" />
          <span>Task</span>
        </button>
      )}

      {aperture && (
        <CommandAperture
          key={aperture.key}
          scopes={aperture.scopes}
          style={apertureStyle ?? {}}
          onClose={() => setAperture(null)}
        />
      )}

      {plateView && !anchorLostIds.has(plateView.sessionId) && (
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
