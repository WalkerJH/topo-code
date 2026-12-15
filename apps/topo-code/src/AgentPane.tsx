import React, { useEffect, useMemo, useRef, useState } from "react";
import { Markdown } from "@topos/ui";
import { ModelSelect } from "./ModelSelect";
import styles from "./AgentPane.module.css";
import {
  deleteAgentSession,
  fetchAgentModels,
  fetchAgentSessions,
  fetchAgentState,
  fetchModelProviders,
  loadAgentSession,
  type AgentEvent,
  type AgentStatus,
  type ChatMessage,
  type ModelInfo,
  type ModelProvider,
  type PromptTimings,
  type SessionListItem,
  type SessionSnapshot,
  type TokenUsage,
} from "./client";

const FALLBACK_MODELS: ModelInfo[] = [
  {
    id: "anthropic/claude-sonnet-4.5",
    name: "Claude Sonnet 4.5",
    provider: "openrouter",
    context_length: 200000,
    supports_tools: true,
    pricing: null,
  },
  {
    id: "anthropic/claude-sonnet-4.6",
    name: "Claude Sonnet 4.6",
    provider: "openrouter",
    context_length: 200000,
    supports_tools: true,
    pricing: null,
  },
  {
    id: "anthropic/claude-opus-4.1",
    name: "Claude Opus 4.1",
    provider: "openrouter",
    context_length: 200000,
    supports_tools: true,
    pricing: null,
  },
  {
    id: "google/gemini-2.5-pro",
    name: "Gemini 2.5 Pro",
    provider: "openrouter",
    context_length: 1000000,
    supports_tools: true,
    pricing: null,
  },
  {
    id: "openai/gpt-4.1",
    name: "GPT-4.1",
    provider: "openrouter",
    context_length: 1000000,
    supports_tools: true,
    pricing: null,
  },
];

export type TimelineItem =
  | { kind: "user"; id: string; text: string }
  | { kind: "reasoning"; id: string; text: string; active: boolean }
  | { kind: "assistant"; id: string; text: string }
  | { kind: "system"; id: string; text: string }
  | {
      kind: "tool";
      id: string;
      name: string;
      arguments: string;
      output?: string;
      isError?: boolean;
      durationMs?: number;
      running: boolean;
    };

type TimelineSegment =
  | { kind: "item"; index: number; item: TimelineItem }
  | { kind: "run"; id: string; items: TimelineItem[] };

export function snapshotToTimeline(messages: ChatMessage[]): TimelineItem[] {
  const items: TimelineItem[] = [];
  const toolIndexById = new Map<string, number>();

  messages.forEach((msg, idx) => {
    if (msg.role === "user" && msg.content) {
      items.push({ kind: "user", id: `msg-${idx}`, text: msg.content });
    } else if (msg.role === "assistant") {
      if (msg.content) {
        items.push({ kind: "assistant", id: `msg-${idx}`, text: msg.content });
      }
      if (msg.tool_calls) {
        for (const tc of msg.tool_calls) {
          const itemIdx = items.length;
          toolIndexById.set(tc.id, itemIdx);
          items.push({
            kind: "tool",
            id: tc.id,
            name: tc.function.name,
            arguments: tc.function.arguments,
            running: false,
          });
        }
      }
    } else if (msg.role === "tool" && msg.tool_call_id) {
      const existingIdx = toolIndexById.get(msg.tool_call_id);
      const rawOutput = msg.content ?? "";
      if (existingIdx !== undefined) {
        const existing = items[existingIdx];
        if (existing.kind === "tool") {
          items[existingIdx] = {
            ...existing,
            output: rawOutput,
            running: false,
          };
        }
      }
    }
  });

  return items;
}

interface AgentPaneProps {
  repo: string;
  snapshotReady: boolean;
  injectRepoOutline: boolean;
  settingsVersion: number;
  onOpenSettings: () => void;
  subscribeAgentEvents: (listener: (ev: AgentEvent) => void) => () => void;
  onSendPrompt: (opts: {
    prompt: string;
    model: string;
    reasoningEffort?: string;
    profileId?: string;
    apiKey?: string;
    baseUrl?: string;
    injectRepoOutline: boolean;
  }) => Promise<SessionSnapshot>;
  onStop: () => Promise<void>;
  onRevert: () => Promise<void>;
  onReset: () => Promise<void>;
}

export const AgentPane: React.FC<AgentPaneProps> = ({
  repo,
  snapshotReady,
  injectRepoOutline,
  settingsVersion,
  onOpenSettings,
  subscribeAgentEvents,
  onSendPrompt,
  onStop,
  onRevert,
  onReset,
}) => {
  const [status, setStatus] = useState<AgentStatus>("idle");
  const [model, setModel] = useState<string>(FALLBACK_MODELS[0].id);
  const [reasoningEffort, setReasoningEffort] = useState<string>("");

  // Dynamic model catalog shared by both selectors
  const [models, setModels] = useState<ModelInfo[]>(FALLBACK_MODELS);
  const [modelsLoading, setModelsLoading] = useState(false);
  const [modelsError, setModelsError] = useState<string | null>(null);

  // Persistent model providers
  const [modelProviders, setModelProviders] = useState<ModelProvider[]>([]);
  const [envFallbackAvailable, setEnvFallbackAvailable] = useState(false);

  // Persisted sessions dropdown
  const [sessionsOpen, setSessionsOpen] = useState(false);
  const [sessions, setSessions] = useState<SessionListItem[]>([]);
  const [sessionsLoading, setSessionsLoading] = useState(false);
  const [sessionsError, setSessionsError] = useState<string | null>(null);
  const [deletingSessionId, setDeletingSessionId] = useState<string | null>(
    null,
  );
  const sessionsPickerRef = useRef<HTMLDivElement | null>(null);

  const activeModelProvider = useMemo(
    () => modelProviders.find((p) => p.is_active) ?? null,
    [modelProviders],
  );
  const hasModelProvider = Boolean(activeModelProvider) || envFallbackAvailable;

  const [sessionSummary, setSessionSummary] = useState<string | null>(null);
  const [canRevert, setCanRevert] = useState(false);
  const [usage, setUsage] = useState<TokenUsage>({
    prompt_tokens: 0,
    completion_tokens: 0,
    total_tokens: 0,
    cost_usd: 0,
  });
  const [lastError, setLastError] = useState<string | null>(null);
  const [timeline, setTimeline] = useState<TimelineItem[]>([]);
  const [promptTimings, setPromptTimings] = useState<PromptTimings[]>([]);
  const [liveTurnMs, setLiveTurnMs] = useState(0);

  const [prompt, setPrompt] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [expandedTools, setExpandedTools] = useState<Record<string, boolean>>({});
  const [expandedRuns, setExpandedRuns] = useState<Record<string, boolean>>({});

  const hasLiveEventsRef = useRef(false);
  const turnStartedAtRef = useRef<number | null>(null);

  const loadModels = async (profileId?: string, refresh = false) => {
    setModelsLoading(true);
    setModelsError(null);
    try {
      const res = await fetchAgentModels({ profileId, refresh });
      if (res.models.length > 0) {
        setModels(res.models);
      }
    } catch (err) {
      setModelsError(err instanceof Error ? err.message : String(err));
    } finally {
      setModelsLoading(false);
    }
  };

  // Load saved session state, provider model_providers, and model catalog on mount
  useEffect(() => {
    let cancelled = false;
    (async () => {
      let sessionHasModel = false;
      try {
        const sess = await fetchAgentState();
        if (!cancelled && sess && !hasLiveEventsRef.current) {
          sessionHasModel = Boolean(sess.model);
          setStatus(sess.status);
          setModel(sess.model);
          setReasoningEffort(sess.reasoning_effort ?? "");
          setSessionSummary(sess.summary ?? null);
          setCanRevert(Boolean(sess.can_revert));
          setUsage(sess.usage);
          setLastError(sess.last_error);
          setTimeline(snapshotToTimeline(sess.messages));
          if (sess.timings) setPromptTimings(sess.timings);
        }
      } catch {
        // Ignore if running in Tauri or server has no active agent session.
      }

      try {
        const res = await fetchModelProviders();
        if (cancelled) return;
        setModelProviders(res.model_providers);
        setEnvFallbackAvailable(res.env_fallback_available);
        const active = res.model_providers.find((p) => p.is_active);
        if (active?.default_model && !sessionHasModel) {
          setModel(active.default_model);
        }
        await loadModels(active?.id, false);
      } catch {
        await loadModels(undefined, false);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    if (settingsVersion === 0) return;
    let cancelled = false;
    (async () => {
      try {
        const res = await fetchModelProviders();
        if (cancelled) return;
        setModelProviders(res.model_providers);
        setEnvFallbackAvailable(res.env_fallback_available);
        const active = res.model_providers.find((p) => p.is_active);
        await loadModels(active?.id, false);
      } catch {
        // Ignore
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [settingsVersion]);

  // Close sessions dropdown on outside click or Escape
  useEffect(() => {
    if (!sessionsOpen) return;
    const onMouseDown = (e: MouseEvent) => {
      if (
        sessionsPickerRef.current &&
        !sessionsPickerRef.current.contains(e.target as Node)
      ) {
        setSessionsOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setSessionsOpen(false);
    };
    document.addEventListener("mousedown", onMouseDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onMouseDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [sessionsOpen]);

  // Subscribe directly to SSE agent events so rapid chunks are never dropped by React batching
  useEffect(() => {
    return subscribeAgentEvents((ev) => {
      hasLiveEventsRef.current = true;

      switch (ev.type) {
        case "session_started":
          setStatus("running");
          setLastError(null);
          setCanRevert(Boolean(ev.checkpoint_sha));
          break;
        case "session_summary_updated":
          setSessionSummary(ev.summary);
          break;
        case "turn_started":
          turnStartedAtRef.current = performance.now();
          break;
        case "assistant_reasoning_delta":
          setTimeline((prev) => {
            const last = prev[prev.length - 1];
            if (last && last.kind === "reasoning" && last.active) {
              const copy = prev.slice();
              copy[copy.length - 1] = { ...last, text: last.text + ev.text };
              return copy;
            }
            return [
              ...prev,
              {
                kind: "reasoning",
                id: `reason-${Date.now()}-${prev.length}`,
                text: ev.text,
                active: true,
              },
            ];
          });
          break;
        case "assistant_delta":
          setTimeline((prev) => {
            const finalized = prev.map((item) =>
              item.kind === "reasoning" && item.active ? { ...item, active: false } : item,
            );
            const last = finalized[finalized.length - 1];
            if (last && last.kind === "assistant") {
              const copy = finalized.slice();
              copy[copy.length - 1] = { ...last, text: last.text + ev.text };
              return copy;
            }
            return [
              ...finalized,
              {
                kind: "assistant",
                id: `asst-${Date.now()}-${finalized.length}`,
                text: ev.text,
              },
            ];
          });
          break;
        case "tool_call_started":
          setTimeline((prev) => [
            ...prev.map((item) =>
              item.kind === "reasoning" && item.active ? { ...item, active: false } : item,
            ),
            {
              kind: "tool",
              id: ev.id,
              name: ev.name,
              arguments: ev.arguments,
              running: true,
            },
          ]);
          break;
        case "tool_call_completed":
          setTimeline((prev) =>
            prev.map((item) =>
              item.kind === "tool" && item.id === ev.id
                ? {
                    ...item,
                    output: ev.output,
                    isError: ev.is_error,
                    durationMs: ev.duration_ms,
                    running: false,
                  }
                : item,
            ),
          );
          break;
        case "usage_updated":
          setUsage(ev.session_usage);
          break;
        case "timings_updated":
          setPromptTimings((prev) => {
            const idx = prev.findIndex((p) => p.prompt_index === ev.timings.prompt_index);
            if (idx >= 0) {
              const copy = prev.slice();
              copy[idx] = ev.timings;
              return copy;
            }
            return [...prev, ev.timings];
          });
          break;
        case "turn_completed":
          setTimeline((prev) =>
            prev.map((item) =>
              item.kind === "reasoning" && item.active ? { ...item, active: false } : item,
            ),
          );
          turnStartedAtRef.current = null;
          setLiveTurnMs(0);
          break;
        case "status_changed":
          setStatus(ev.status);
          if (ev.status !== "running") {
            turnStartedAtRef.current = null;
            setLiveTurnMs(0);
          }
          setTimeline((prev) =>
            prev.map((item) =>
              item.kind === "reasoning" && item.active ? { ...item, active: false } : item,
            ),
          );
          if (ev.status === "error" && ev.message) {
            setLastError(ev.message);
          } else if (ev.status === "cancelled") {
            setTimeline((prev) => [
              ...prev,
              { kind: "system", id: `sys-${Date.now()}`, text: "Run cancelled." },
            ]);
          }
          break;
        case "reverted":
          setTimeline((prev) => [
            ...prev,
            {
              kind: "system",
              id: `rev-${Date.now()}`,
              text: `Reverted to checkpoint ${ev.sha}`,
            },
          ]);
          break;
        default:
          break;
      }
    });
  }, [subscribeAgentEvents]);

  const isRunning = status === "running";

  // Group consecutive reasoning/tool items into collapsible runs.
  const segments = useMemo<TimelineSegment[]>(() => {
    const segs: TimelineSegment[] = [];
    let runStart = -1;
    for (let i = 0; i < timeline.length; i++) {
      const item = timeline[i];
      const isRunItem = item.kind === "reasoning" || item.kind === "tool";
      if (isRunItem) {
        if (runStart === -1) runStart = i;
        continue;
      }
      if (runStart !== -1) {
        segs.push({
          kind: "run",
          id: timeline[runStart].id,
          items: timeline.slice(runStart, i),
        });
        runStart = -1;
      }
      segs.push({ kind: "item", index: i, item });
    }
    if (runStart !== -1) {
      segs.push({
        kind: "run",
        id: timeline[runStart].id,
        items: timeline.slice(runStart),
      });
    }
    return segs;
  }, [timeline]);

  const renderThoughtOrTool = (item: TimelineItem): React.ReactNode => {
    if (item.kind === "reasoning") {
      const isExpanded = Boolean(expandedTools[item.id]);
      return (
        <div key={item.id} className={styles.reasoningCard}>
          <button
            type="button"
            className={styles.toolHeader}
            onClick={() =>
              setExpandedTools((prev) => ({
                ...prev,
                [item.id]: !prev[item.id],
              }))
            }
          >
            <span className={styles.toolTitle}>
              <span>{isExpanded ? "▾" : "▸"}</span>
              <span className={styles.reasoningLabel}>
                {item.active ? "Thinking…" : "Thought process"}
              </span>
            </span>
            <span className={styles.toolMeta}>
              {item.active ? "streaming" : `${item.text.length} chars`}
            </span>
          </button>
          {isExpanded && (
            <pre className={styles.reasoningBody}>{item.text}</pre>
          )}
        </div>
      );
    }
    if (item.kind !== "tool") return null;
    const isExpanded = Boolean(expandedTools[item.id]);
    const cardCls = [
      styles.toolCard,
      item.isError ? styles.toolCardError : "",
    ]
      .filter(Boolean)
      .join(" ");
    return (
      <div key={item.id} className={cardCls}>
        <button
          type="button"
          className={styles.toolHeader}
          onClick={() =>
            setExpandedTools((prev) => ({
              ...prev,
              [item.id]: !prev[item.id],
            }))
          }
        >
          <span className={styles.toolTitle}>
            <span>{isExpanded ? "▾" : "▸"}</span>
            <span className={styles.toolName}>{item.name}</span>
            <span className={styles.toolArgPreview}>
              {formatArgPreview(item.arguments)}
            </span>
          </span>
          <span className={styles.toolMeta}>
            {item.isError && <span className={styles.errBadge}>error</span>}
            <span>
              {item.running
                ? "running…"
                : item.durationMs !== undefined
                  ? `${item.durationMs}ms`
                  : "done"}
            </span>
          </span>
        </button>

        {isExpanded && (
          <div className={styles.toolBody}>
            <div className={styles.toolSectionLabel}>Arguments</div>
            <pre className={styles.toolPre}>{prettyJson(item.arguments)}</pre>
            {item.output !== undefined && (
              <>
                <div className={styles.toolSectionLabel}>Output</div>
                <pre className={styles.toolPre}>{item.output}</pre>
              </>
            )}
          </div>
        )}
      </div>
    );
  };

  const selectedModelInfo = useMemo(
    () =>
      models.find((m) => m.id === model) ??
      FALLBACK_MODELS.find((m) => m.id === model),
    [models, model],
  );

  const reasoningOptions = useMemo(() => {
    const efforts = selectedModelInfo?.reasoning?.supported_efforts ?? [];
    return Array.from(
      new Set(efforts.map((e) => e.trim()).filter((e) => e.length > 0)),
    );
  }, [selectedModelInfo]);

  const effectiveReasoningEffort = reasoningOptions.includes(reasoningEffort)
    ? reasoningEffort
    : "";

  const contextLength = useMemo(() => {
    return selectedModelInfo?.context_length ?? 200000;
  }, [selectedModelInfo]);

  const contextRemainingPct = Math.max(
    0,
    Math.min(100, Math.round((1 - usage.total_tokens / contextLength) * 100)),
  );

  const totalWorkingMs = useMemo(() => {
    let sum = 0;
    for (const pt of promptTimings) {
      for (const t of pt.turns) sum += t.completed_ms;
    }
    return sum;
  }, [promptTimings]);

  const workingMs = totalWorkingMs + (isRunning ? liveTurnMs : 0);
  const workingTimeLabel = `${Math.floor(workingMs / 60000)}m ${String(
    Math.floor((workingMs % 60000) / 1000),
  ).padStart(2, "0")}s`;

  // Keep the working-time indicator live while a turn is in progress
  useEffect(() => {
    if (!isRunning) {
      setLiveTurnMs(0);
      return;
    }
    const id = window.setInterval(() => {
      const start = turnStartedAtRef.current;
      if (start !== null) {
        setLiveTurnMs(Math.round(performance.now() - start));
      }
    }, 1000);
    return () => window.clearInterval(id);
  }, [isRunning]);

  const handleSubmit = async (e?: React.FormEvent) => {
    e?.preventDefault();
    const trimmed = prompt.trim();
    if (!trimmed || submitting || isRunning) return;

    setSubmitting(true);
    setLastError(null);
    setPrompt("");
    turnStartedAtRef.current = null;
    setTimeline((prev) => [
      ...prev,
      { kind: "user", id: `usr-${Date.now()}`, text: trimmed },
    ]);

    try {
      const snap = await onSendPrompt({
        prompt: trimmed,
        model: model.trim() || FALLBACK_MODELS[0].id,
        reasoningEffort: effectiveReasoningEffort || undefined,
        profileId: activeModelProvider?.id,
        injectRepoOutline,
      });
      setStatus(snap.status);
      if (snap.summary) setSessionSummary(snap.summary);
      setCanRevert(Boolean(snap.can_revert));
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setLastError(msg);
      setStatus("error");
    } finally {
      setSubmitting(false);
    }
  };

  const handleReset = async () => {
    try {
      await onReset();
      setStatus("idle");
      setReasoningEffort("");
      setSessionSummary(null);
      setCanRevert(false);
      setUsage({ prompt_tokens: 0, completion_tokens: 0, total_tokens: 0, cost_usd: 0 });
      setLastError(null);
      setTimeline([]);
      setExpandedTools({});
      setExpandedRuns({});
      setPromptTimings([]);
      turnStartedAtRef.current = null;
      setLiveTurnMs(0);
    } catch (err) {
      setLastError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleToggleSessions = async () => {
    if (isRunning) return;
    const next = !sessionsOpen;
    setSessionsOpen(next);
    if (next) {
      setSessionsLoading(true);
      setSessionsError(null);
      try {
        const list = await fetchAgentSessions(repo);
        setSessions(list);
      } catch (err) {
        setSessionsError(err instanceof Error ? err.message : String(err));
      } finally {
        setSessionsLoading(false);
      }
    }
  };

  const handleSelectSession = async (sessionId: string) => {
    if (isRunning) return;
    setSessionsOpen(false);
    try {
      const snap = await loadAgentSession(sessionId);
      setStatus(snap.status);
      if (snap.model) setModel(snap.model);
      setReasoningEffort(snap.reasoning_effort ?? "");
      setSessionSummary(snap.summary ?? null);
      setCanRevert(Boolean(snap.can_revert));
      setUsage(snap.usage);
      setLastError(snap.last_error);
      setTimeline(snapshotToTimeline(snap.messages));
      setExpandedTools({});
      setExpandedRuns({});
      setPromptTimings(snap.timings ?? []);
      turnStartedAtRef.current = null;
      setLiveTurnMs(0);
    } catch (err) {
      setLastError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleRevert = async () => {
    try {
      await onRevert();
      setCanRevert(false);
    } catch (err) {
      setLastError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleDeleteSession = async (
    e: React.MouseEvent,
    sessionId: string,
  ) => {
    e.stopPropagation();
    if (isRunning || deletingSessionId) return;
    setDeletingSessionId(sessionId);
    setSessionsError(null);
    try {
      await deleteAgentSession(sessionId);
      setSessions((prev) => prev.filter((s) => s.session_id !== sessionId));
    } catch (err) {
      setSessionsError(
        err instanceof Error ? err.message : String(err),
      );
    } finally {
      setDeletingSessionId(null);
    }
  };

  const statusClass =
    status === "running"
      ? styles.statusRunning
      : status === "completed"
        ? styles.statusCompleted
        : status === "error"
          ? styles.statusError
          : status === "cancelled"
            ? styles.statusCancelled
            : "";

  return (
    <aside className={styles.pane} aria-label="Agent Session">
      <div className={styles.header}>
        <div className={styles.headerLeft}>
          <span className={styles.title}>Agent</span>
          <span className={`${styles.statusPill} ${statusClass}`}>
            {isRunning && <span className={styles.pulseDot} />}
            {status}
          </span>
          {sessionSummary && (
            <span className={styles.sessionSummary} title={sessionSummary}>
              {sessionSummary}
            </span>
          )}
        </div>

        <div className={styles.headerRight}>
          <ModelSelect
            value={model}
            onChange={(next) => setModel(next)}
            models={models}
            modelsLoading={modelsLoading}
            modelsError={modelsError}
            onRefresh={() => { void loadModels(activeModelProvider?.id, true); }}
            disabled={isRunning}
            title={`Model: ${model}`}
          />

          <select
            className={styles.reasoningSelect}
            value={effectiveReasoningEffort}
            onChange={(e) => setReasoningEffort(e.target.value)}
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
          </select>

          <div className={styles.sessionsPickerWrap} ref={sessionsPickerRef}>
            <button
              type="button"
              className={`${styles.iconBtn} ${sessionsOpen ? styles.iconBtnActive : ""}`}
              disabled={isRunning}
              onClick={() => void handleToggleSessions()}
              title={
                isRunning
                  ? "Finish or stop the running session before switching"
                  : "Browse prior sessions for this repository"
              }
            >
              Sessions ▾
            </button>

            {sessionsOpen && (
              <div className={styles.sessionsPopover}>
                <div className={styles.sessionsPopoverHeader}>
                  <span>Prior Sessions</span>
                </div>
                {sessionsLoading ? (
                  <div className={styles.sessionsEmpty}>Loading sessions…</div>
                ) : sessionsError ? (
                  <div className={styles.modelErrorBanner}>{sessionsError}</div>
                ) : sessions.length === 0 ? (
                  <div className={styles.sessionsEmpty}>
                    No prior sessions for this repository yet.
                  </div>
                ) : (
                  <div className={styles.sessionsList}>
                    {sessions.map((s) => {
                      const isDeleting = deletingSessionId === s.session_id;
                      const summary = s.summary || "Untitled session";
                      return (
                        <div
                          key={s.session_id}
                          className={styles.sessionOption}
                        >
                          <button
                            type="button"
                            className={styles.sessionSelectBtn}
                            onClick={() => void handleSelectSession(s.session_id)}
                            disabled={isRunning}
                          >
                            <div className={styles.sessionOptionTitle}>
                              {summary}
                            </div>
                            <div className={styles.sessionOptionMeta}>
                              <span>{s.model}</span>
                              <span>
                                {s.turn} {s.turn === 1 ? "turn" : "turns"} ·{" "}
                                {formatRelativeTime(s.updated_at)}
                              </span>
                            </div>
                          </button>
                          <button
                            type="button"
                            className={styles.sessionDeleteBtn}
                            disabled={isRunning || isDeleting}
                            onClick={(e) =>
                              void handleDeleteSession(e, s.session_id)
                            }
                            aria-label={`Delete session ${summary}`}
                            title="Delete saved session"
                          >
                            ×
                          </button>
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>
            )}
          </div>
        </div>
      </div>

      <div className={styles.metricsBar}>
        <div className={styles.metricsGroup}>
          <span
            className={styles.contextLabel}
            title={`${usage.total_tokens.toLocaleString()} of ${contextLength.toLocaleString()} tokens used`}
          >
            {contextRemainingPct}% Context Remaining
          </span>
        </div>
        <div className={styles.metricsGroup}>
          <span className={styles.costValue} title="Total session cost (AI + web search)">
            ${usage.cost_usd.toFixed(4)}
          </span>
          <span className={styles.timeValue} title="Total working time across the session">
            {workingTimeLabel}
          </span>
        </div>
      </div>

      <div className={styles.timeline}>
        {timeline.length === 0 && !lastError && (
          <div className={styles.emptyState}>
            Ask Topo Code to implement a change in <strong>{repo}</strong>.
            <br />
          </div>
        )}

        {segments.map((segment) => {
          if (segment.kind === "run") {
            const runExpanded = Boolean(expandedRuns[segment.id]);
            const thoughts = segment.items.filter(
              (i) => i.kind === "reasoning",
            ).length;
            const tools = segment.items.length - thoughts;
            const label = [
              thoughts > 0
                ? `${thoughts} ${thoughts === 1 ? "thought" : "thoughts"}`
                : "",
              tools > 0 ? `${tools} ${tools === 1 ? "tool" : "tools"}` : "",
            ]
              .filter(Boolean)
              .join(", ");
            return (
              <div key={segment.id} className={styles.runGroup}>
                <button
                  type="button"
                  className={
                    runExpanded
                      ? `${styles.runHeader} ${styles.runHeaderExpanded}`
                      : styles.runHeader
                  }
                  onClick={() =>
                    setExpandedRuns((prev) => ({
                      ...prev,
                      [segment.id]: !prev[segment.id],
                    }))
                  }
                  aria-expanded={runExpanded}
                >
                  <span>{runExpanded ? "▾" : "▸"}</span>
                  <span>{label}</span>
                </button>
                {runExpanded && (
                  <div className={styles.runBody}>
                    {segment.items.map((item) => renderThoughtOrTool(item))}
                  </div>
                )}
              </div>
            );
          }

          const { item, index: idx } = segment;
          if (item.kind === "user") {
            return (
              <div key={item.id} className={styles.userMsg}>
                {item.text}
              </div>
            );
          }
          if (item.kind === "assistant") {
            const isStreamingMsg =
              status === "running" && idx === timeline.length - 1;
            return (
              <div key={item.id} className={styles.assistantMsg}>
                <Markdown streaming={isStreamingMsg}>{item.text}</Markdown>
              </div>
            );
          }
          if (item.kind === "system") {
            return (
              <div key={item.id} className={styles.systemMsg}>
                {item.text}
              </div>
            );
          }
          return renderThoughtOrTool(item);
        })}

        {lastError && <div className={styles.errorBanner}>{lastError}</div>}
      </div>

      <form className={styles.composer} onSubmit={handleSubmit}>
        <div className={styles.actionRow}>
          <div className={styles.actionGroup}>
            {isRunning && (
              <button
                type="button"
                className={`${styles.btn} ${styles.btnDanger}`}
                disabled={!snapshotReady}
                onClick={() => void onStop()}
              >
                Stop
              </button>
            )}
            {!isRunning && canRevert && (
              <button
                type="button"
                className={`${styles.btn} ${styles.btnWarn}`}
                onClick={() => void handleRevert()}
                title="Revert working tree to session start checkpoint"
              >
                Revert session changes
              </button>
            )}
          </div>
          {!isRunning && (timeline.length > 0 || lastError !== null) && (
            <button
              type="button"
              className={styles.btn}
              disabled={!snapshotReady}
              onClick={() => void handleReset()}
            >
              New Session
            </button>
          )}
        </div>

        {!hasModelProvider && (
          <div className={styles.authStatusNote} style={{ marginBottom: 8 }}>
            No Model Provider configured.{" "}
            <button
              type="button"
              className={styles.linkBtn}
              onClick={onOpenSettings}
            >
              Open Settings
            </button>{" "}
            to add one.
          </div>
        )}

        <div className={styles.inputRow}>
          <textarea
            className={styles.textarea}
            value={prompt}
            onChange={(e) => setPrompt(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey) {
                e.preventDefault();
                void handleSubmit();
              }
            }}
            placeholder={
              !snapshotReady
                ? "Waiting for repository snapshot…"
                : !hasModelProvider
                  ? "Configure a Model Provider in Settings to start…"
                  : isRunning
                    ? "Agent is running…"
                    : "Describe a task…"
            }
            disabled={!snapshotReady || !hasModelProvider || isRunning || submitting}
          />
          <button
            type="submit"
            className={`${styles.btn} ${styles.btnPrimary}`}
            disabled={!snapshotReady || !hasModelProvider || isRunning || submitting || !prompt.trim()}
          >
            {submitting ? "Sending…" : "Send"}
          </button>
        </div>
      </form>
    </aside>
  );
};

function formatArgPreview(raw: string): string {
  try {
    const obj = JSON.parse(raw) as Record<string, unknown>;
    const first =
      obj.path ?? obj.file ?? obj.name ?? obj.symbol ?? obj.pattern ?? obj.command ?? obj.package;
    if (typeof first === "string") return first;
  } catch {
    // Fallback to raw
  }
  return raw.slice(0, 48);
}

function prettyJson(raw: string): string {
  try {
    return JSON.stringify(JSON.parse(raw), null, 2);
  } catch {
    return raw;
  }
}

function formatRelativeTime(epochMs: number): string {
  const diffSec = Math.max(0, Math.floor((Date.now() - epochMs) / 1000));
  if (diffSec < 60) return "just now";
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) return `${diffMin}m ago`;
  const diffHr = Math.floor(diffMin / 60);
  if (diffHr < 24) return `${diffHr}h ago`;
  const diffDays = Math.floor(diffHr / 24);
  if (diffDays < 30) return `${diffDays}d ago`;
  return new Date(epochMs).toLocaleDateString();
}
