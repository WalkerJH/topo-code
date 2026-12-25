import { Check, Loader2, Plus, RotateCcw, Square, Trash2 } from "lucide-react";
import type React from "react";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Button } from "../../primitives/Button";
import { EmptyState } from "../../primitives/EmptyState";
import { ErrorBanner } from "../../primitives/ErrorBanner";
import {
  ToggleButton,
  type ToggleButtonOption,
} from "../../primitives/ToggleButton";
import { ICON_SIZE } from "../../tokens";
import type { TaskAnchorFields } from "../../types";
import styles from "./AgentPane.module.css";
import { TaskComposer } from "./TaskComposer";
import { TaskDetailHeader } from "./TaskDetailHeader";
import { useTasks } from "./TasksContext";
import { TaskTimeline } from "./TaskTimeline";
import { formatTaskAnchor, hasTaskAnchor } from "./taskAnchor";
import { formatRelativeTime, formatScopeReceipt } from "./taskFormat";
import {
  createEmptySessionView,
  type SessionViewState,
  type TaskMode,
  type TimelineItem,
} from "./taskModel";

export type { TimelineItem };

const TASK_VIEW_OPTIONS: ToggleButtonOption<TaskMode>[] = [
  { value: "open", label: "Open", title: "Open tasks" },
  { value: "resolved", label: "Resolved", title: "Resolved tasks" },
];

const COMPOSER_EASE = "cubic-bezier(0.2, 0, 0, 1)";
const COMPOSER_TO_ACTIVE_MS = 260;
const COMPOSER_SNAP_MS = 200;

function prefersReducedMotion(): boolean {
  return (
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches
  );
}

export const AgentPane: React.FC = () => {
  const {
    onOpenPath,
    resolveSymbol,
    sessionsLoading,
    sessionsError,
    viewsById,
    mode,
    setMode,
    selectedSessionId,
    pendingCreate,
    peekSessionId,
    loadingSessionId,
    openTasks,
    resolvedTasks,
    anchorLostIds,
    resolvingId,
    models,
    handleNewTask,
    handleOpenTaskItem,
    handleToggleResolvedPeek,
    handleResolveSession,
    handleUnresolve,
    deleteSession,
    stopSession,
    openPlateTaskId,
  } = useTasks();

  const [deletingSessionId, setDeletingSessionId] = useState<string | null>(
    null,
  );
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const [liveTurnMs, setLiveTurnMs] = useState(0);
  const [shellTransition, setShellTransition] = useState<
    "idle" | "to-active" | "snap"
  >("idle");

  const detailSectionRef = useRef<HTMLElement | null>(null);
  const composerInnerRef = useRef<HTMLDivElement | null>(null);
  const lastComposerRectRef = useRef<DOMRect | null>(null);
  const prevIsHeroRef = useRef<boolean | null>(null);
  const composerAnimRef = useRef<Animation | null>(null);
  const transitionTimerRef = useRef<number | null>(null);

  const composerKeyRef = useRef("draft");
  const lastActiveIdRef = useRef<string | null>(null);
  const wasPendingRef = useRef(false);

  const activeSession = selectedSessionId
    ? (viewsById[selectedSessionId] ?? null)
    : null;
  const pendingSessionView = useMemo<SessionViewState | null>(() => {
    if (!pendingCreate || selectedSessionId) return null;
    return {
      ...createEmptySessionView(pendingCreate.id, pendingCreate.model),
      status: "running",
      reasoningEffort: pendingCreate.reasoningEffort,
      summary: "New task",
      turnStartedAt: pendingCreate.startedAt,
      timeline: [
        {
          kind: "user",
          id: pendingCreate.userMsgId,
          text: pendingCreate.prompt,
        },
      ],
    };
  }, [pendingCreate, selectedSessionId]);
  const detailSession = activeSession ?? pendingSessionView;
  const isPendingCreate = Boolean(pendingCreate && !selectedSessionId);
  const isHeroMode = !selectedSessionId && !pendingCreate;
  const isAnchorLost = Boolean(
    selectedSessionId && activeSession && anchorLostIds.has(selectedSessionId),
  );
  const isActiveEditable = Boolean(
    isPendingCreate || (selectedSessionId && activeSession && !isAnchorLost),
  );
  const showComposer = isHeroMode || isActiveEditable;

  if (isPendingCreate) {
    composerKeyRef.current = "draft";
    wasPendingRef.current = true;
  } else if (selectedSessionId) {
    if (wasPendingRef.current) {
      wasPendingRef.current = false;
    } else if (lastActiveIdRef.current !== selectedSessionId) {
      composerKeyRef.current = `reply-${selectedSessionId}`;
    }
    lastActiveIdRef.current = selectedSessionId;
  } else {
    wasPendingRef.current = false;
    lastActiveIdRef.current = null;
  }

  const peekSession = peekSessionId ? (viewsById[peekSessionId] ?? null) : null;

  const isRunning = detailSession?.status === "running";
  const activeTurnStartedAt = detailSession?.turnStartedAt ?? null;

  useEffect(() => {
    if (mode !== "open" || !showComposer) return;
    const section = detailSectionRef.current;
    const inner = composerInnerRef.current;
    if (!section || !inner || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => {
      if (composerAnimRef.current?.playState === "running") return;
      lastComposerRectRef.current = inner.getBoundingClientRect();
    });
    observer.observe(section);
    observer.observe(inner);
    return () => observer.disconnect();
  }, [mode, showComposer]);

  useEffect(() => {
    return () => {
      composerAnimRef.current?.cancel();
      if (transitionTimerRef.current !== null) {
        window.clearTimeout(transitionTimerRef.current);
      }
    };
  }, []);

  useLayoutEffect(() => {
    const inner = composerInnerRef.current;
    if (mode !== "open" || !showComposer || !inner) {
      prevIsHeroRef.current = null;
      lastComposerRectRef.current = null;
      return;
    }

    const prevIsHero = prevIsHeroRef.current;
    const prevRect = lastComposerRectRef.current;
    prevIsHeroRef.current = isHeroMode;

    if (prevIsHero !== null && prevIsHero !== isHeroMode) {
      const reduced = prefersReducedMotion();

      if (transitionTimerRef.current !== null) {
        window.clearTimeout(transitionTimerRef.current);
        transitionTimerRef.current = null;
      }

      // Only animate when creating a new task from the hero composer
      // (hero -> pending create). Returning to a new task, or jumping from
      // the hero to an existing task, should snap instantly: "snap" disables
      // the composer transitions in CSS and we skip the localized slide.
      const shouldAnimate = !isHeroMode && isPendingCreate;
      if (!shouldAnimate || reduced) {
        composerAnimRef.current?.cancel();
        composerAnimRef.current = null;
        if (reduced) {
          setShellTransition("idle");
        } else {
          setShellTransition("snap");
          transitionTimerRef.current = window.setTimeout(() => {
            transitionTimerRef.current = null;
            setShellTransition("idle");
          }, COMPOSER_SNAP_MS);
        }
        lastComposerRectRef.current = inner.getBoundingClientRect();
        return;
      }

      const duration = COMPOSER_TO_ACTIVE_MS;
      setShellTransition("to-active");
      transitionTimerRef.current = window.setTimeout(() => {
        transitionTimerRef.current = null;
        setShellTransition("idle");
      }, duration + 40);

      composerAnimRef.current?.cancel();
      const nextRect = inner.getBoundingClientRect();
      if (prevRect) {
        const dy = prevRect.bottom - nextRect.bottom;
        if (Math.abs(dy) > 1 && typeof inner.animate === "function") {
          const anim = inner.animate(
            [
              { transform: `translate3d(0, ${dy}px, 0)` },
              { transform: "translate3d(0, 0, 0)" },
            ],
            {
              duration,
              easing: COMPOSER_EASE,
            },
          );
          composerAnimRef.current = anim;
          anim.onfinish = () => {
            if (composerAnimRef.current === anim) {
              composerAnimRef.current = null;
            }
            if (composerInnerRef.current) {
              lastComposerRectRef.current =
                composerInnerRef.current.getBoundingClientRect();
            }
          };
          anim.oncancel = () => {
            if (composerAnimRef.current === anim) {
              composerAnimRef.current = null;
            }
          };
        }
      }
      lastComposerRectRef.current = nextRect;
      return;
    }

    if (composerAnimRef.current?.playState !== "running") {
      lastComposerRectRef.current = inner.getBoundingClientRect();
    }
  }, [isHeroMode, isPendingCreate, mode, showComposer]);

  useEffect(() => {
    if (!isRunning || activeTurnStartedAt === null) {
      setLiveTurnMs(0);
      return;
    }
    const tick = () => {
      setLiveTurnMs(
        Math.max(0, Math.round(performance.now() - activeTurnStartedAt)),
      );
    };
    tick();
    const id = window.setInterval(tick, 1000);
    return () => window.clearInterval(id);
  }, [isRunning, activeTurnStartedAt]);

  const totalWorkingMs = useMemo(() => {
    if (!detailSession) return 0;
    let sum = 0;
    for (const pt of detailSession.promptTimings) {
      for (const t of pt.turns) sum += t.completed_ms;
    }
    return sum;
  }, [detailSession]);

  const workingMs =
    totalWorkingMs +
    (isRunning && activeTurnStartedAt !== null ? liveTurnMs : 0);
  const workingTimeLabel = `${Math.floor(workingMs / 60000)}m ${String(
    Math.floor((workingMs % 60000) / 1000),
  ).padStart(2, "0")}s`;

  const modelContextLength =
    models.find((model) => model.id === detailSession?.model)?.context_length ??
    200000;
  const contextTokens = detailSession?.usage.context_tokens ?? 0;
  const contextRemainingPct = Math.max(
    0,
    Math.min(100, Math.round((1 - contextTokens / modelContextLength) * 100)),
  );
  const usageCost = detailSession?.usage.cost_usd ?? 0;

  const renderTaskTime = (label: string, epochMs: number) => (
    <span
      className={styles.taskRowTime}
      title={`${label} ${new Date(epochMs).toLocaleString()}`}
    >
      {formatRelativeTime(epochMs)}
    </span>
  );

  const renderAnchorChip = (item: TaskAnchorFields) => {
    if (!hasTaskAnchor(item)) return null;
    const label = formatTaskAnchor(item);
    if (!label) return null;
    const detail = [item.surface, item.file, item.symbol]
      .filter(Boolean)
      .join(" · ");
    return (
      <span className={styles.taskAnchor} title={detail || label}>
        ⌖ {label}
      </span>
    );
  };

  const handleDeleteResolved = async (sessionId: string) => {
    if (deletingSessionId) return;
    setDeletingSessionId(sessionId);
    setDeleteError(null);
    try {
      await deleteSession(sessionId);
    } catch (err) {
      setDeleteError(err instanceof Error ? err.message : String(err));
    } finally {
      setDeletingSessionId(null);
    }
  };

  const openDetail = () => {
    if (!isHeroMode && !detailSession) {
      return (
        <div className={styles.detailEmpty}>
          {loadingSessionId === selectedSessionId ? (
            <EmptyState fill={false}>Loading task…</EmptyState>
          ) : (
            <EmptyState fill={false}>Task unavailable.</EmptyState>
          )}
        </div>
      );
    }

    if (isAnchorLost && activeSession) {
      return (
        <>
          <TaskDetailHeader
            title={activeSession.summary?.trim() || "Untitled task"}
            phase={activeSession.status === "error" ? "error" : "idle"}
            meta={
              <>
                {activeSession.scopeReceipt &&
                  activeSession.scopeReceipt.files > 0 && (
                    <span className={styles.scopeReceipt}>
                      {formatScopeReceipt(activeSession.scopeReceipt)}
                    </span>
                  )}
                <span className={styles.readOnlyTag}>Read-only</span>
              </>
            }
          />
          <div className={styles.anchorLostNotice} role="status">
            Anchor no longer exists
          </div>
          <TaskTimeline
            session={activeSession}
            onOpenPath={onOpenPath}
            resolveSymbol={resolveSymbol}
            onResolve={() =>
              void handleResolveSession(activeSession.sessionId, true)
            }
            resolving={
              resolvingId === activeSession.sessionId ||
              deletingSessionId !== null
            }
          />
        </>
      );
    }

    const headerEnterClass =
      shellTransition === "to-active" ? styles.detailHeaderEnter : "";
    const timelineEnterClass =
      shellTransition === "to-active" ? styles.timelineEnter : "";

    return (
      <>
        {!isHeroMode && detailSession && (
          <>
            <div className={`${styles.detailHeaderWrap} ${headerEnterClass}`}>
              <TaskDetailHeader
                title={detailSession.summary?.trim() || "Untitled task"}
                phase={detailSession.status === "error" ? "error" : "idle"}
                meta={
                  <>
                    {renderAnchorChip({
                      surface: detailSession.surface,
                      file: detailSession.file,
                      line_start: detailSession.lineStart,
                      line_end: detailSession.lineEnd,
                      symbol: detailSession.symbol,
                    })}
                    {detailSession.scopeReceipt &&
                      detailSession.scopeReceipt.files > 0 && (
                        <span className={styles.scopeReceipt}>
                          {formatScopeReceipt(detailSession.scopeReceipt)}
                        </span>
                      )}
                    <div className={styles.detailMetaRight}>
                      <span
                        className={styles.contextLabel}
                        title={`${contextTokens.toLocaleString()} of ${modelContextLength.toLocaleString()} tokens in current context`}
                      >
                        {contextRemainingPct}% Context Remaining
                      </span>
                      <span
                        className={styles.costValue}
                        title="Total session cost (AI + web search)"
                      >
                        ${usageCost.toFixed(4)}
                      </span>
                      <span
                        className={styles.timeValue}
                        title="Total working time across the session"
                      >
                        {workingTimeLabel}
                      </span>
                    </div>
                  </>
                }
              />
            </div>
            <div className={`${styles.timelineWrap} ${timelineEnterClass}`}>
              <TaskTimeline
                session={detailSession}
                onOpenPath={onOpenPath}
                resolveSymbol={resolveSymbol}
                onResolve={
                  activeSession
                    ? () =>
                        void handleResolveSession(activeSession.sessionId, true)
                    : undefined
                }
                resolving={
                  activeSession !== null &&
                  (resolvingId === activeSession.sessionId ||
                    deletingSessionId !== null)
                }
              />
            </div>
          </>
        )}

        {showComposer && (
          <div
            className={`${styles.composerSlot} ${
              isHeroMode ? styles.composerSlotHero : styles.composerSlotDocked
            }`}
            data-transition={
              shellTransition !== "idle" ? shellTransition : undefined
            }
          >
            <div className={styles.composerDockBackdrop} aria-hidden="true" />
            <div ref={composerInnerRef} className={styles.composerInner}>
              <TaskComposer
                key={composerKeyRef.current}
                sessionId={
                  isHeroMode || isPendingCreate
                    ? undefined
                    : (activeSession?.sessionId ?? undefined)
                }
                variant={isHeroMode ? "hero" : "docked"}
                pending={isPendingCreate}
                placeholder={
                  isHeroMode
                    ? "Describe the task you want to start…"
                    : "Ask a follow-up…"
                }
                onNewTask={handleNewTask}
              />
            </div>
          </div>
        )}
      </>
    );
  };

  const resolvedDetail = () => {
    if (!peekSessionId) {
      return (
        <div className={styles.detailEmpty}>
          <EmptyState fill={false}>
            Select a resolved task to preview its transcript.
          </EmptyState>
        </div>
      );
    }
    if (!peekSession) {
      return (
        <div className={styles.detailEmpty}>
          {loadingSessionId === peekSessionId ? (
            <EmptyState fill={false}>Loading transcript…</EmptyState>
          ) : (
            <EmptyState fill={false}>Task unavailable.</EmptyState>
          )}
        </div>
      );
    }
    return (
      <>
        <TaskDetailHeader
          title={peekSession.summary?.trim() || "Untitled task"}
          phase={peekSession.status === "error" ? "error" : "idle"}
          meta={
            <>
              {renderAnchorChip({
                surface: peekSession.surface,
                file: peekSession.file,
                line_start: peekSession.lineStart,
                line_end: peekSession.lineEnd,
                symbol: peekSession.symbol,
              })}
              {peekSession.resolvedAt != null && (
                <span>
                  Resolved {formatRelativeTime(peekSession.resolvedAt)}
                </span>
              )}
              {peekSession.scopeReceipt &&
                peekSession.scopeReceipt.files > 0 && (
                  <span className={styles.scopeReceipt}>
                    {formatScopeReceipt(peekSession.scopeReceipt)}
                  </span>
                )}
              <span className={styles.readOnlyTag}>Read-only</span>
            </>
          }
        />
        <TaskTimeline
          session={peekSession}
          onOpenPath={onOpenPath}
          resolveSymbol={resolveSymbol}
        />
      </>
    );
  };

  return (
    <aside className={styles.pane} aria-label="Tasks">
      <div className={styles.tasksHeader}>
        <ToggleButton
          variant="primary"
          aria-label="Tasks view"
          options={TASK_VIEW_OPTIONS}
          value={mode}
          onChange={setMode}
        />
        <div className={styles.tasksHeaderRight}>
          {mode === "open" && (
            <span className={styles.headerCount}>{openTasks.length} open</span>
          )}
        </div>
      </div>

      {sessionsError && (
        <ErrorBanner variant="strip">{sessionsError}</ErrorBanner>
      )}

      {mode === "open" ? (
        <div className={styles.openView}>
          <section className={styles.listSection} aria-label="Open tasks">
            <div className={styles.listScroll}>
              {sessionsLoading ? (
                <EmptyState compact>Loading tasks…</EmptyState>
              ) : openTasks.length === 0 ? (
                <EmptyState compact>No open tasks yet.</EmptyState>
              ) : (
                openTasks.map((item) => {
                  const summary = item.summary?.trim() || "Untitled task";
                  const lost = anchorLostIds.has(item.session_id);
                  const pinned =
                    hasTaskAnchor({
                      surface: item.surface,
                      file: item.file,
                      symbol: item.symbol,
                      line_start: item.line_start,
                      line_end: item.line_end,
                    }) && !lost;
                  const isActive =
                    (pinned && openPlateTaskId === item.session_id) ||
                    (!pinned && selectedSessionId === item.session_id);
                  return (
                    <div
                      key={item.session_id}
                      className={`${styles.taskRow} ${
                        isActive ? styles.taskRowActive : ""
                      }`}
                    >
                      <button
                        type="button"
                        className={styles.taskRowSelect}
                        onClick={() => handleOpenTaskItem(item)}
                        aria-current={isActive ? "true" : undefined}
                        title={
                          pinned ? `Jump to pinned task: ${summary}` : summary
                        }
                      >
                        <div className={styles.taskRowTitle}>{summary}</div>
                      </button>
                      <div className={styles.taskRowBottom}>
                        <div className={styles.taskRowMeta}>
                          <div className={styles.taskRowContext}>
                            {item.status === "running" && (
                              <Loader2
                                size={ICON_SIZE.xs}
                                className={`${styles.spinner} ${styles.taskRowSpinner}`}
                                aria-label="Running"
                              />
                            )}
                            {item.status === "error" && (
                              <span className={styles.statusError}>error</span>
                            )}
                            {lost ? (
                              <span className={styles.anchorLostTag}>
                                Anchor lost
                              </span>
                            ) : (
                              renderAnchorChip({
                                surface: item.surface,
                                file: item.file,
                                line_start: item.line_start,
                                line_end: item.line_end,
                                symbol: item.symbol,
                              })
                            )}
                          </div>
                          {renderTaskTime("Updated", item.updated_at)}
                        </div>
                        <div className={styles.taskRowActions}>
                          {item.status === "running" ? (
                            <Button
                              size="xs"
                              variant="danger"
                              className={styles.taskRowActionBtn}
                              onClick={(e) => {
                                e.stopPropagation();
                                void stopSession(item.session_id);
                              }}
                              aria-label={`Stop ${summary}`}
                              title="Stop running task"
                            >
                              <Square size={ICON_SIZE.xs} aria-hidden="true" />
                            </Button>
                          ) : (
                            <Button
                              size="xs"
                              variant="ghost"
                              className={styles.taskRowActionBtn}
                              disabled={
                                resolvingId === item.session_id ||
                                deletingSessionId !== null
                              }
                              onClick={(e) => {
                                e.stopPropagation();
                                void handleResolveSession(
                                  item.session_id,
                                  true,
                                );
                              }}
                              aria-label={`Resolve ${summary}`}
                              title="Resolve task"
                            >
                              <Check size={ICON_SIZE.xs} aria-hidden="true" />
                            </Button>
                          )}
                        </div>
                      </div>
                    </div>
                  );
                })
              )}
            </div>
            <div className={styles.listNewTask}>
              <Button
                variant="ghost"
                className={styles.listNewTaskBtn}
                onClick={handleNewTask}
                title="Start a new task"
              >
                <Plus size={ICON_SIZE.sm} aria-hidden="true" />
                New Task
              </Button>
            </div>
          </section>
          <section
            ref={detailSectionRef}
            className={styles.detailSection}
            aria-label="Task conversation"
          >
            {openDetail()}
          </section>
        </div>
      ) : (
        <div className={styles.resolvedView}>
          <section className={styles.listSection} aria-label="Resolved tasks">
            {deleteError && (
              <ErrorBanner variant="strip">{deleteError}</ErrorBanner>
            )}
            <div className={styles.listScroll}>
              {sessionsLoading ? (
                <EmptyState compact>Loading resolved tasks…</EmptyState>
              ) : resolvedTasks.length === 0 ? (
                <EmptyState compact>No resolved tasks yet.</EmptyState>
              ) : (
                resolvedTasks.map((item) => {
                  const summary = item.summary?.trim() || "Untitled task";
                  const isPeeked = item.session_id === peekSessionId;
                  return (
                    <div
                      key={item.session_id}
                      className={`${styles.taskRow} ${
                        isPeeked ? styles.taskRowActive : ""
                      }`}
                    >
                      <button
                        type="button"
                        className={styles.taskRowSelect}
                        onClick={() =>
                          handleToggleResolvedPeek(item.session_id)
                        }
                        title={summary}
                      >
                        <div className={styles.taskRowTitle}>{summary}</div>
                      </button>
                      <div className={styles.taskRowBottom}>
                        <div className={styles.taskRowMeta}>
                          <div className={styles.taskRowContext}>
                            {renderAnchorChip({
                              surface: item.surface,
                              file: item.file,
                              line_start: item.line_start,
                              line_end: item.line_end,
                              symbol: item.symbol,
                            })}
                          </div>
                          {renderTaskTime(
                            "Resolved",
                            item.resolved_at ?? item.updated_at,
                          )}
                        </div>
                        <div className={styles.taskRowActions}>
                          <Button
                            size="xs"
                            variant="ghost"
                            className={styles.taskRowActionBtn}
                            disabled={
                              resolvingId === item.session_id ||
                              deletingSessionId !== null
                            }
                            onClick={(e) => {
                              e.stopPropagation();
                              void handleUnresolve(item.session_id);
                            }}
                            aria-label={`Unresolve ${summary}`}
                            title="Unresolve task"
                          >
                            <RotateCcw size={ICON_SIZE.xs} aria-hidden="true" />
                          </Button>
                          <Button
                            size="xs"
                            variant="danger"
                            className={styles.taskRowActionBtn}
                            disabled={deletingSessionId !== null}
                            onClick={(e) => {
                              e.stopPropagation();
                              void handleDeleteResolved(item.session_id);
                            }}
                            aria-label={`Delete ${summary}`}
                            title="Delete task"
                          >
                            <Trash2 size={ICON_SIZE.xs} aria-hidden="true" />
                          </Button>
                        </div>
                      </div>
                    </div>
                  );
                })
              )}
            </div>
          </section>
          <section
            className={styles.detailSection}
            aria-label="Resolved task transcript"
          >
            {resolvedDetail()}
          </section>
        </div>
      )}
    </aside>
  );
};
