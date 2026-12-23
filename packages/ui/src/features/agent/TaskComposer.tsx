import { Plus, SendHorizontal } from "lucide-react";
import type React from "react";
import { useMemo, useState } from "react";
import { Button } from "../../primitives/Button";
import { ErrorBanner } from "../../primitives/ErrorBanner";
import { ModelSelect } from "../../primitives/ModelSelect";
import { Select } from "../../primitives/Select";
import { Textarea } from "../../primitives/Textarea";
import { ICON_SIZE } from "../../tokens";
import styles from "./AgentPane.module.css";
import { useTasks } from "./TasksContext";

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
    const result = await sendMessage({
      sessionId: sessionId ?? undefined,
      prompt: trimmed,
      model,
      reasoningEffort: effectiveReasoningEffort || undefined,
    });
    if (result.ok) {
      setPrompt("");
    } else {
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
          <ErrorBanner tone="warning" variant="strip">
            {submitError}
          </ErrorBanner>
        </div>
      )}

      <Textarea
        className={styles.textarea}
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
          !snapshotReady ||
          !hasModelProvider ||
          !hasSelectedModel ||
          isRunning ||
          sending
        }
      />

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
              title="Start a new unpinned task"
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
              {compact ? "Cancel" : "Stop"}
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
