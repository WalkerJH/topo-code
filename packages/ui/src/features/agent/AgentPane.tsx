import { Check, Clock, Loader2, RotateCcw, Square, Trash2 } from "lucide-react";
import type React from "react";
import { useEffect, useMemo, useState } from "react";
import type { SessionListItem } from "../../client";
import { Button } from "../../primitives/Button";
import { EmptyState } from "../../primitives/EmptyState";
import { ErrorBanner } from "../../primitives/ErrorBanner";
import { Modal } from "../../primitives/Modal";
import { ICON_SIZE } from "../../tokens";
import type { TaskAnchorFields } from "../../types";
import styles from "./AgentPane.module.css";
import { TaskComposer } from "./TaskComposer";
import { useTasks } from "./TasksContext";
import { TaskTimeline } from "./TaskTimeline";
import { formatTaskAnchor, hasTaskAnchor } from "./taskAnchor";
import { formatRelativeTime, formatScopeReceipt } from "./taskFormat";
import type { TimelineItem } from "./taskModel";

export type { TimelineItem };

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
    handleResolveSelected,
    handleResolveSession,
    handleUnresolve,
    deleteSession,
    stopSession,
    openPlateTaskId,
  } = useTasks();

  const [deletingSessionId, setDeletingSessionId] = useState<string | null>(
    null,
  );
  const [pendingDelete, setPendingDelete] = useState<{
    sessionId: string;
    summary: string;
    isRunning: boolean;
  } | null>(null);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const [liveTurnMs, setLiveTurnMs] = useState(0);

  const activeSession = selectedSessionId
    ? (viewsById[selectedSessionId] ?? null)
    : null;
  const peekSession = peekSessionId ? (viewsById[peekSessionId] ?? null) : null;

  const isRunning = activeSession?.status === "running";
  const activeTurnStartedAt = activeSession?.turnStartedAt ?? null;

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
    if (!activeSession) return 0;
    let sum = 0;
    for (const pt of activeSession.promptTimings) {
      for (const t of pt.turns) sum += t.completed_ms;
    }
    return sum;
  }, [activeSession]);

  const workingMs =
    totalWorkingMs +
    (isRunning && activeTurnStartedAt !== null ? liveTurnMs : 0);
  const workingTimeLabel = `${Math.floor(workingMs / 60000)}m ${String(
    Math.floor((workingMs % 60000) / 1000),
  ).padStart(2, "0")}s`;

  const modelContextLength =
    models.find((model) => model.id === activeSession?.model)?.context_length ??
    200000;
  const contextTokens = activeSession?.usage.context_tokens ?? 0;
  const contextRemainingPct = Math.max(
    0,
    Math.min(100, Math.round((1 - contextTokens / modelContextLength) * 100)),
  );
  const usageCost = activeSession?.usage.cost_usd ?? 0;

  const renderTaskTime = (label: string, epochMs: number) => (
    <span
      className={styles.taskRowTime}
      title={`${label} ${new Date(epochMs).toLocaleString()}`}
    >
      <Clock size={ICON_SIZE.xs} aria-hidden="true" />
      <span>
        {label} {formatRelativeTime(epochMs)}
      </span>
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

  const requestDeleteResolved = (
    item: SessionListItem,
    summary: string,
    isRunningTask: boolean,
  ) => {
    setDeleteError(null);
    setPendingDelete({
      sessionId: item.session_id,
      summary,
      isRunning: isRunningTask,
    });
  };

  const performDeleteSession = async () => {
    if (!pendingDelete || deletingSessionId) return;
    const { sessionId } = pendingDelete;
    setDeletingSessionId(sessionId);
    setDeleteError(null);
    try {
      await deleteSession(sessionId);
      setPendingDelete(null);
    } catch (err) {
      setDeleteError(err instanceof Error ? err.message : String(err));
    } finally {
      setDeletingSessionId(null);
    }
  };

  const openDetail = () => {
    if (!selectedSessionId) {
      return (
        <>
          <div className={styles.detailHeader}>
            <div className={styles.detailHeading}>
              <div className={styles.detailTitle}>New Task</div>
              <div className={styles.detailMeta}>
                <span>Unpinned task</span>
              </div>
            </div>
          </div>
          <div className={styles.freshArea}>
            <EmptyState fill={false} className={styles.emptyState}>
              Start a new task for this repository.
            </EmptyState>
          </div>
          <TaskComposer key="new-task" placeholder="Describe a task…" />
        </>
      );
    }
    if (!activeSession) {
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
    if (anchorLostIds.has(selectedSessionId)) {
      return (
        <>
          <div className={styles.detailHeader}>
            <div className={styles.detailHeading}>
              <div className={styles.detailTitle}>
                {activeSession.summary?.trim() || "Untitled task"}
              </div>
              <div className={styles.detailMeta}>
                {activeSession.scopeReceipt &&
                  activeSession.scopeReceipt.files > 0 && (
                    <span className={styles.scopeReceipt}>
                      {formatScopeReceipt(activeSession.scopeReceipt)}
                    </span>
                  )}
                <span className={styles.readOnlyTag}>Read-only</span>
              </div>
            </div>
          </div>
          <div className={styles.anchorLostNotice} role="status">
            Anchor no longer exists
          </div>
          <TaskTimeline
            session={activeSession}
            onOpenPath={onOpenPath}
            resolveSymbol={resolveSymbol}
          />
        </>
      );
    }
    return (
      <>
        <div className={styles.detailHeader}>
          <div className={styles.detailHeading}>
            <div className={styles.detailTitle}>
              {activeSession.summary?.trim() || "Untitled task"}
            </div>
            <div className={styles.detailMeta}>
              {renderAnchorChip({
                surface: activeSession.surface,
                file: activeSession.file,
                line_start: activeSession.lineStart,
                line_end: activeSession.lineEnd,
                symbol: activeSession.symbol,
              })}
              {activeSession.status === "running" && (
                <span className={styles.statusRunning}>
                  <Loader2
                    size={ICON_SIZE.xs}
                    className={styles.spinner}
                    aria-hidden="true"
                  />
                  running
                </span>
              )}
              {activeSession.status === "error" && (
                <span className={styles.statusError}>error</span>
              )}
              {activeSession.scopeReceipt &&
                activeSession.scopeReceipt.files > 0 && (
                  <span className={styles.scopeReceipt}>
                    {formatScopeReceipt(activeSession.scopeReceipt)}
                  </span>
                )}
            </div>
          </div>
          {activeSession.status === "running" ? (
            <Button
              size="xs"
              variant="danger"
              onClick={() => void stopSession(activeSession.sessionId)}
              title="Stop running task"
            >
              <Square size={ICON_SIZE.xs} aria-hidden="true" />
              Stop
            </Button>
          ) : (
            <Button
              size="xs"
              disabled={resolvingId === activeSession.sessionId}
              onClick={() => void handleResolveSelected()}
              title="Resolve task and move it to Resolved"
            >
              <Check size={ICON_SIZE.xs} aria-hidden="true" />
              {resolvingId === activeSession.sessionId
                ? "Resolving…"
                : "Resolve"}
            </Button>
          )}
        </div>
        <div className={styles.statusBar}>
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
        <TaskTimeline
          session={activeSession}
          onOpenPath={onOpenPath}
          resolveSymbol={resolveSymbol}
        />
        <TaskComposer
          key={`reply-${activeSession.sessionId}`}
          sessionId={activeSession.sessionId}
          placeholder="Reply…"
          onNewTask={handleNewTask}
        />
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
        <div className={styles.detailHeader}>
          <div className={styles.detailHeading}>
            <div className={styles.detailTitle}>
              {peekSession.summary?.trim() || "Untitled task"}
            </div>
            <div className={styles.detailMeta}>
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
            </div>
          </div>
        </div>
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
        <div
          className={styles.modeSwitch}
          role="tablist"
          aria-label="Tasks view"
        >
          <button
            type="button"
            role="tab"
            aria-selected={mode === "open"}
            className={`${styles.modeOption} ${
              mode === "open" ? styles.modeOptionActive : ""
            }`}
            onClick={() => setMode("open")}
            title="Open tasks"
          >
            Open
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={mode === "resolved"}
            className={`${styles.modeOption} ${
              mode === "resolved" ? styles.modeOptionActive : ""
            }`}
            onClick={() => setMode("resolved")}
            title="Resolved tasks"
          >
            Resolved
          </button>
        </div>
        {mode === "open" && (
          <span className={styles.headerCount}>{openTasks.length} open</span>
        )}
      </div>

      {sessionsError && (
        <ErrorBanner tone="warning" variant="strip">
          {sessionsError}
        </ErrorBanner>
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
                        className={styles.taskRowMain}
                        onClick={() => handleOpenTaskItem(item)}
                        aria-current={isActive ? "true" : undefined}
                        title={
                          pinned ? `Jump to pinned task: ${summary}` : summary
                        }
                      >
                        <div className={styles.taskRowTitle}>{summary}</div>
                        <div className={styles.taskRowMeta}>
                          <div className={styles.taskRowContext}>
                            {item.status === "running" && (
                              <span className={styles.statusRunning}>
                                <Loader2
                                  size={ICON_SIZE.xs}
                                  className={styles.spinner}
                                  aria-hidden="true"
                                />
                                running
                              </span>
                            )}
                            {item.status === "error" && (
                              <span className={styles.statusError}>error</span>
                            )}
                            {lost ? (
                              <span className={styles.anchorLostTag}>
                                Anchor no longer exists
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
                      </button>
                      <div
                        className={`${styles.taskRowActions} ${styles.taskRowActionsButton}`}
                      >
                        {item.status === "running" ? (
                          <Button
                            size="xs"
                            variant="danger"
                            onClick={(e) => {
                              e.stopPropagation();
                              void stopSession(item.session_id);
                            }}
                            aria-label={`Stop ${summary}`}
                            title="Stop running task"
                          >
                            <Square size={ICON_SIZE.xs} aria-hidden="true" />
                            <span>Stop</span>
                          </Button>
                        ) : (
                          <Button
                            size="xs"
                            disabled={resolvingId === item.session_id}
                            onClick={(e) => {
                              e.stopPropagation();
                              void handleResolveSession(item.session_id, true);
                            }}
                            aria-label={`Resolve ${summary}`}
                            title="Resolve task and move it to Resolved"
                          >
                            <Check size={ICON_SIZE.xs} aria-hidden="true" />
                            <span>
                              {resolvingId === item.session_id
                                ? "Resolving…"
                                : "Resolve"}
                            </span>
                          </Button>
                        )}
                      </div>
                    </div>
                  );
                })
              )}
            </div>
          </section>
          <section
            className={styles.detailSection}
            aria-label="Task conversation"
          >
            {openDetail()}
          </section>
        </div>
      ) : (
        <div className={styles.resolvedView}>
          <section className={styles.listSection} aria-label="Resolved tasks">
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
                        className={styles.taskRowMain}
                        onClick={() =>
                          handleToggleResolvedPeek(item.session_id)
                        }
                        title={summary}
                      >
                        <div className={styles.taskRowTitle}>{summary}</div>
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
                      </button>
                      <div
                        className={`${styles.taskRowActions} ${styles.taskRowActionsButton}`}
                      >
                        <Button
                          size="xs"
                          disabled={resolvingId === item.session_id}
                          onClick={(e) => {
                            e.stopPropagation();
                            void handleUnresolve(item.session_id);
                          }}
                          aria-label={`Unresolve ${summary}`}
                          title="Unresolve task"
                        >
                          <RotateCcw size={ICON_SIZE.xs} aria-hidden="true" />
                          <span>Unresolve</span>
                        </Button>
                        <Button
                          size="xs"
                          variant="danger"
                          onClick={(e) => {
                            e.stopPropagation();
                            requestDeleteResolved(
                              item,
                              summary,
                              item.status === "running",
                            );
                          }}
                          aria-label={`Delete ${summary}`}
                          title="Delete task permanently"
                        >
                          <Trash2 size={ICON_SIZE.xs} aria-hidden="true" />
                          <span>Delete</span>
                        </Button>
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

      {pendingDelete && (
        <Modal
          aria-label="Delete task"
          onClose={() => {
            if (!deletingSessionId) {
              setPendingDelete(null);
              setDeleteError(null);
            }
          }}
          header={
            <h3 className={styles.modalTitle}>
              {pendingDelete.isRunning
                ? "Stop and delete running task?"
                : "Delete task permanently?"}
            </h3>
          }
          actions={
            <>
              <Button
                disabled={Boolean(deletingSessionId)}
                onClick={() => {
                  setPendingDelete(null);
                  setDeleteError(null);
                }}
              >
                Cancel
              </Button>
              <Button
                variant="danger"
                disabled={Boolean(deletingSessionId)}
                onClick={() => void performDeleteSession()}
              >
                {deletingSessionId === pendingDelete.sessionId
                  ? "Deleting…"
                  : pendingDelete.isRunning
                    ? "Stop & delete"
                    : "Delete task"}
              </Button>
            </>
          }
        >
          <p className={styles.modalBody}>
            {pendingDelete.isRunning ? (
              <>
                <strong>&ldquo;{pendingDelete.summary}&rdquo;</strong> is
                currently running. Deleting it will stop the active turn and
                permanently remove its saved history.
              </>
            ) : (
              <>
                Permanently delete{" "}
                <strong>&ldquo;{pendingDelete.summary}&rdquo;</strong> and its
                saved history? This cannot be undone.
              </>
            )}
          </p>
          {deleteError && (
            <ErrorBanner tone="warning" variant="strip">
              {deleteError}
            </ErrorBanner>
          )}
        </Modal>
      )}
    </aside>
  );
};
