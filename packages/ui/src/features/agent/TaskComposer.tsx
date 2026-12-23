import { Plus, SendHorizontal, Square } from "lucide-react";
import type React from "react";
import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { Button } from "../../primitives/Button";
import { ErrorBanner } from "../../primitives/ErrorBanner";
import { ModelSelect } from "../../primitives/ModelSelect";
import { Select } from "../../primitives/Select";
import { Textarea } from "../../primitives/Textarea";
import { ICON_SIZE } from "../../tokens";
import styles from "./AgentPane.module.css";
import { useTasks } from "./TasksContext";
import { type TopoToolActivity, TopoWaitCanvas } from "./TopoWaitCanvas";

type WaitOverlayPhase = "hidden" | "entering" | "active" | "exiting";

const WAIT_FADE_MS = 180;

export interface TaskComposerProps {
  sessionId?: string | null;
  placeholder: string;
  compact?: boolean;
  onNewTask?: () => void;
}

export const TaskComposer: React.FC<TaskComposerProps> = ({
  sessionId,
  placeholder,
  compact = false,
  onNewTask,
}) => {
  const {
    viewsById,
    snapshotReady,
    models,
    modelsLoading,
    modelsError,
    activeModelProvider,
    hasModelProvider,
    draftModel,
    draftReasoningEffort,
    loadModels,
    setSessionModel,
    setSessionReasoningEffort,
    resolveReasoningEffort,
    sendMessage,
    stopSession,
    onOpenSettings,
  } = useTasks();
  const [prompt, setPrompt] = useState("");
  const [sending, setSending] = useState(false);
  const [submitError, setSubmitError] = useState<string | null>(null);

  const activeSession = sessionId ? (viewsById[sessionId] ?? null) : null;
  const model = activeSession ? activeSession.model : draftModel;
  const reasoningEffort = activeSession
    ? activeSession.reasoningEffort
    : draftReasoningEffort;
  const status = activeSession ? activeSession.status : "idle";
  const isRunning = status === "running";
  const turnToolCalls = useMemo<TopoToolActivity[]>(() => {
    if (!isRunning || !activeSession) return [];
    const timeline = activeSession.timeline;
    let lastUserIdx = -1;
    for (let i = timeline.length - 1; i >= 0; i--) {
      if (timeline[i].kind === "user") {
        lastUserIdx = i;
        break;
      }
    }
    const calls: TopoToolActivity[] = [];
    for (let i = lastUserIdx + 1; i < timeline.length; i++) {
      const item = timeline[i];
      if (item.kind === "tool") {
        calls.push({
          id: item.id,
          running: item.running,
          isError: item.isError,
        });
      }
    }
    return calls;
  }, [isRunning, activeSession]);

  const [waitPhase, setWaitPhase] = useState<WaitOverlayPhase>(() =>
    isRunning ? "active" : "hidden",
  );
  const prevSessionIdRef = useRef<string | null | undefined>(sessionId);
  const prevRunningRef = useRef<boolean>(isRunning);
  const draftSubmittedRef = useRef<boolean>(false);
  const frozenToolCallsRef = useRef<readonly TopoToolActivity[]>(turnToolCalls);

  if (isRunning) {
    frozenToolCallsRef.current = turnToolCalls;
  }

  useLayoutEffect(() => {
    const prevSessionId = prevSessionIdRef.current;
    const prevRunning = prevRunningRef.current;
    prevSessionIdRef.current = sessionId;
    prevRunningRef.current = isRunning;

    const sessionChanged = prevSessionId !== sessionId;
    const reducedMotion = window.matchMedia(
      "(prefers-reduced-motion: reduce)",
    ).matches;

    if (sessionChanged) {
      const launchedFromDraft =
        !prevSessionId &&
        Boolean(sessionId) &&
        !prevRunning &&
        isRunning &&
        draftSubmittedRef.current;
      draftSubmittedRef.current = false;

      if (launchedFromDraft && !reducedMotion) {
        setWaitPhase("entering");
        const timer = window.setTimeout(
          () => setWaitPhase("active"),
          WAIT_FADE_MS,
        );
        return () => window.clearTimeout(timer);
      }

      // Instant cut when switching between different sessions (or reduced motion).
      setWaitPhase(isRunning ? "active" : "hidden");
      return;
    }

    if (prevRunning === isRunning) return;

    if (reducedMotion) {
      setWaitPhase(isRunning ? "active" : "hidden");
      return;
    }

    if (isRunning) {
      setWaitPhase("entering");
      const timer = window.setTimeout(
        () => setWaitPhase("active"),
        WAIT_FADE_MS,
      );
      return () => window.clearTimeout(timer);
    }

    setWaitPhase("exiting");
    const timer = window.setTimeout(() => setWaitPhase("hidden"), WAIT_FADE_MS);
    return () => window.clearTimeout(timer);
  }, [sessionId, isRunning]);

  const showWaitCanvas = waitPhase !== "hidden";
  const displayedToolCalls = isRunning
    ? turnToolCalls
    : frozenToolCallsRef.current;
  const waitClassName = [
    styles.topoWait,
    waitPhase === "entering"
      ? styles.topoWaitEntering
      : waitPhase === "exiting"
        ? styles.topoWaitExiting
        : styles.topoWaitActive,
  ].join(" ");
  const hasSelectedModel = model.trim().length > 0;
  const selectedModelInfo = useMemo(
    () => models.find((m) => m.id === model) ?? null,
    [models, model],
  );
  const reasoningOptions = useMemo(
    () =>
      Array.from(
        new Set(
          (selectedModelInfo?.reasoning?.supported_efforts ?? [])
            .map((item) => item.trim())
            .filter(Boolean),
        ),
      ),
    [selectedModelInfo],
  );
  const effectiveReasoningEffort = resolveReasoningEffort(
    model,
    reasoningEffort,
  );

  const richPlaceholder = !snapshotReady
    ? "Waiting for repository snapshot…"
    : !hasModelProvider
      ? "Configure a Model Provider in Settings to start…"
      : !hasSelectedModel
        ? "Select a model to start…"
        : isRunning
          ? "Agent is running…"
          : placeholder;

  const handleSubmit = async (event?: React.FormEvent) => {
    event?.preventDefault();
    const trimmed = prompt.trim();
    if (
      !trimmed ||
      sending ||
      isRunning ||
      !hasModelProvider ||
      !hasSelectedModel
    ) {
      return;
    }
    setSending(true);
    setSubmitError(null);
    if (!sessionId) {
      draftSubmittedRef.current = true;
    }
    const result = await sendMessage({
      sessionId: sessionId ?? undefined,
      prompt: trimmed,
      model,
      reasoningEffort: effectiveReasoningEffort || undefined,
    });
    if (result.ok) {
      setPrompt("");
    } else {
      draftSubmittedRef.current = false;
      setSubmitError(result.error ?? "Unable to send prompt");
    }
    setSending(false);
  };

  return (
    <form
      className={`${styles.composer} ${compact ? styles.composerCompact : ""}`}
      onSubmit={handleSubmit}
    >
      {!hasModelProvider && (
        <div className={styles.authStatusNote}>
          No Model Provider configured.{" "}
          <Button variant="link" onClick={onOpenSettings}>
            Open Settings
          </Button>{" "}
          to add one.
        </div>
      )}
      {submitError && (
        <div className={styles.composerError}>
          <ErrorBanner variant="strip">{submitError}</ErrorBanner>
        </div>
      )}

      <div
        className={styles.composerWell}
        data-running={isRunning ? "true" : undefined}
      >
        <Textarea
          className={
            isRunning
              ? `${styles.textarea} ${styles.textareaHidden}`
              : styles.textarea
          }
          value={prompt}
          onChange={(event) => setPrompt(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter" && !event.shiftKey) {
              event.preventDefault();
              void handleSubmit();
            }
          }}
          placeholder={richPlaceholder}
          disabled={
            isRunning ||
            !snapshotReady ||
            !hasModelProvider ||
            !hasSelectedModel ||
            sending
          }
          tabIndex={isRunning ? -1 : undefined}
          aria-hidden={isRunning || undefined}
        />
        {showWaitCanvas && (
          <TopoWaitCanvas
            seed={sessionId}
            toolCalls={displayedToolCalls}
            className={waitClassName}
          />
        )}
      </div>

      <div className={styles.composerFooter}>
        <div className={styles.composerPickers}>
          <ModelSelect
            scenario="chat"
            value={model}
            onChange={(next) => setSessionModel(sessionId ?? null, next)}
            models={models}
            modelsLoading={modelsLoading}
            modelsError={modelsError}
            onRefresh={() => {
              void loadModels(activeModelProvider?.id, true);
            }}
            disabled={isRunning}
            placement="top-start"
            placeholder="Select a model"
            title={hasSelectedModel ? `Model: ${model}` : "Select a model"}
          />

          <Select
            size="sm"
            className={styles.reasoningSelect}
            value={effectiveReasoningEffort}
            onChange={(event) =>
              setSessionReasoningEffort(sessionId ?? null, event.target.value)
            }
            disabled={isRunning || reasoningOptions.length === 0}
            aria-label="Reasoning effort"
            title={
              reasoningOptions.length > 0
                ? `Reasoning effort: ${effectiveReasoningEffort || "default"}`
                : "No reasoning variants for this model"
            }
          >
            <option value="">default</option>
            {reasoningOptions.map((effort) => (
              <option key={effort} value={effort}>
                {effort}
              </option>
            ))}
          </Select>
        </div>

        <div className={styles.composerActions}>
          {onNewTask && (
            <Button
              variant="ghost"
              onClick={onNewTask}
              title="Start a new task"
            >
              <Plus size={ICON_SIZE.sm} aria-hidden="true" />
              New Task
            </Button>
          )}
          {isRunning && sessionId ? (
            <Button
              variant="danger"
              disabled={!snapshotReady}
              onClick={() => void stopSession(sessionId)}
            >
              <Square size={ICON_SIZE.sm} aria-hidden="true" />
              Stop
            </Button>
          ) : (
            <Button
              type="submit"
              variant="primary"
              disabled={
                !snapshotReady ||
                !hasModelProvider ||
                !hasSelectedModel ||
                isRunning ||
                sending ||
                !prompt.trim()
              }
            >
              <SendHorizontal size={ICON_SIZE.sm} aria-hidden="true" />
              {sending ? "Sending…" : "Send"}
            </Button>
          )}
        </div>
      </div>
    </form>
  );
};
