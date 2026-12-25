import { Plus, SendHorizontal, Square } from "lucide-react";
import type React from "react";
import { useMemo, useRef, useState } from "react";
import { Button } from "../../primitives/Button";
import { ErrorBanner } from "../../primitives/ErrorBanner";
import { ModelSelect } from "../../primitives/ModelSelect";
import { Select } from "../../primitives/Select";
import { ICON_SIZE } from "../../tokens";
import styles from "./AgentPane.module.css";
import { PromptEditor } from "./PromptEditor";
import { useTasks } from "./TasksContext";

export interface TaskComposerProps {
  sessionId?: string | null;
  placeholder?: string;
  compact?: boolean;
  variant?: "default" | "hero" | "docked";
  pending?: boolean;
  onNewTask?: () => void;
}

export const TaskComposer: React.FC<TaskComposerProps> = ({
  sessionId,
  placeholder = "Ask a follow-up…",
  compact = false,
  variant = "default",
  pending = false,
  onNewTask,
}) => {
  const isHero = variant === "hero";
  const isDocked = variant === "docked";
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
  const inputRowRef = useRef<HTMLDivElement | null>(null);
  const promptRef = useRef(prompt);
  promptRef.current = prompt;
  const normalizedSessionId = sessionId ?? null;
  const [prevSessionId, setPrevSessionId] = useState<string | null>(
    normalizedSessionId,
  );
  if (prevSessionId !== normalizedSessionId) {
    setPrevSessionId(normalizedSessionId);
    // Clear draft reply text & errors when switching away from a real session
    // to a new task, while preserving draft text if a new-task create fails
    // and rolls back (undefined -> undefined).
    if (prevSessionId !== null && normalizedSessionId === null) {
      setPrompt("");
      setSubmitError(null);
    }
  }

  const activeSession = sessionId ? (viewsById[sessionId] ?? null) : null;
  const model = activeSession ? activeSession.model : draftModel;
  const reasoningEffort = activeSession
    ? activeSession.reasoningEffort
    : draftReasoningEffort;
  const status = activeSession ? activeSession.status : "idle";
  const isRunning = status === "running";
  const isBusy = isRunning || pending;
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

  const editorDisabled =
    !snapshotReady ||
    !hasModelProvider ||
    !hasSelectedModel ||
    sending ||
    pending;

  const richPlaceholder = !snapshotReady
    ? "Waiting for repository snapshot…"
    : !hasModelProvider
      ? "Configure a Model Provider in Settings to start…"
      : !hasSelectedModel
        ? "Select a model to start…"
        : placeholder;

  const handleSubmit = async (event?: React.FormEvent) => {
    event?.preventDefault();
    const trimmed = prompt.trim();
    if (
      !trimmed ||
      sending ||
      isBusy ||
      !hasModelProvider ||
      !hasSelectedModel
    ) {
      return;
    }
    const isNewTask = !sessionId;
    const rawPrompt = prompt;
    setSending(true);
    setSubmitError(null);
    if (isNewTask) {
      setPrompt("");
    }
    const result = await sendMessage({
      sessionId: sessionId ?? undefined,
      prompt: trimmed,
      model,
      reasoningEffort: effectiveReasoningEffort || undefined,
    });
    if (result.ok) {
      if (!isNewTask) {
        setPrompt("");
      }
    } else {
      if (isNewTask && !promptRef.current.trim()) {
        setPrompt(rawPrompt);
      }
      setSubmitError(result.error ?? "Unable to send prompt");
    }
    setSending(false);
  };

  return (
    <form
      className={`${styles.composer} ${compact ? styles.composerCompact : ""} ${isHero ? styles.composerHero : ""} ${isDocked ? styles.composerDocked : ""}`}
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

      {/* biome-ignore lint/a11y/noStaticElementInteractions: forwards clicks on empty row padding to the CodeMirror contenteditable */}
      {/* biome-ignore lint/a11y/useKeyWithClickEvents: keyboard focus lands directly on the CodeMirror editor */}
      <div
        ref={inputRowRef}
        className={styles.composerInputRow}
        data-disabled={editorDisabled ? "true" : undefined}
        onClick={(event) => {
          if (editorDisabled) return;
          const target = event.target as HTMLElement | null;
          if (target?.closest(".cm-content")) return;
          inputRowRef.current
            ?.querySelector<HTMLElement>(".cm-content")
            ?.focus();
        }}
      >
        <PromptEditor
          className={styles.composerEditor}
          value={prompt}
          onChange={setPrompt}
          onSubmit={() => {
            void handleSubmit();
          }}
          placeholder={richPlaceholder}
          disabled={editorDisabled}
          compact={compact}
          ariaLabel={placeholder}
        />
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
            disabled={isBusy}
            placement={isHero ? "bottom-start" : "top-start"}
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
            disabled={isBusy || reasoningOptions.length === 0}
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
          {onNewTask && !isHero && (
            <Button
              variant="ghost"
              className={styles.composerNewTaskBtn}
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
                isBusy ||
                sending ||
                !prompt.trim()
              }
            >
              <SendHorizontal size={ICON_SIZE.sm} aria-hidden="true" />
              {sending || pending ? "Sending…" : "Send"}
            </Button>
          )}
        </div>
      </div>
    </form>
  );
};
