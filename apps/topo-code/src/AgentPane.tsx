import React, { useEffect, useMemo, useRef, useState } from "react";
import { Markdown } from "@topos/ui";
import styles from "./AgentPane.module.css";
import {
  activateAgentProfile,
  deleteAgentProfile,
  fetchAgentModels,
  fetchAgentProfiles,
  fetchAgentSessions,
  fetchAgentSettings,
  fetchAgentState,
  loadAgentSession,
  updateAgentSettings,
  upsertAgentProfile,
  type AgentEvent,
  type AgentStatus,
  type ChatMessage,
  type ModelInfo,
  type PromptTimings,
  type ProviderProfile,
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
      boundaryWarning?: string | null;
      running: boolean;
    };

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
      const warningMatch = rawOutput.match(
        /<boundary_warning>([\s\S]*?)<\/boundary_warning>/,
      );
      const boundaryWarning = warningMatch ? warningMatch[1].trim() : null;
      if (existingIdx !== undefined) {
        const existing = items[existingIdx];
        if (existing.kind === "tool") {
          items[existingIdx] = {
            ...existing,
            output: rawOutput,
            boundaryWarning,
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
  subscribeAgentEvents: (listener: (ev: AgentEvent) => void) => () => void;
  onSendPrompt: (opts: {
    prompt: string;
    model: string;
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
  subscribeAgentEvents,
  onSendPrompt,
  onStop,
  onRevert,
  onReset,
}) => {
  const [status, setStatus] = useState<AgentStatus>("idle");
  const [model, setModel] = useState<string>(FALLBACK_MODELS[0].id);

  // Dynamic model catalog & searchable picker
  const [models, setModels] = useState<ModelInfo[]>(FALLBACK_MODELS);
  const [modelsLoading, setModelsLoading] = useState(false);
  const [modelsError, setModelsError] = useState<string | null>(null);
  const [modelPickerOpen, setModelPickerOpen] = useState(false);
  const [modelQuery, setModelQuery] = useState("");
  const [toolsOnly, setToolsOnly] = useState(true);
  const modelPickerRef = useRef<HTMLDivElement | null>(null);
  const modelSearchRef = useRef<HTMLInputElement | null>(null);

  // Persistent provider profiles
  const [profiles, setProfiles] = useState<ProviderProfile[]>([]);
  const [envFallbackAvailable, setEnvFallbackAvailable] = useState(false);
  const [editingProfileId, setEditingProfileId] = useState<string | null>(null);
  const [showProfileForm, setShowProfileForm] = useState(false);
  const [profileName, setProfileName] = useState("");
  const [profileApiKey, setProfileApiKey] = useState("");
  const [profileBaseUrl, setProfileBaseUrl] = useState("");
  const [profileSaving, setProfileSaving] = useState(false);
  const [profileError, setProfileError] = useState<string | null>(null);

  const [showSettings, setShowSettings] = useState(false);
  const [injectRepoOutline, setInjectRepoOutline] = useState(true);
  const [summaryModel, setSummaryModel] = useState<string>("");

  // Persisted sessions dropdown
  const [sessionsOpen, setSessionsOpen] = useState(false);
  const [sessions, setSessions] = useState<SessionListItem[]>([]);
  const [sessionsLoading, setSessionsLoading] = useState(false);
  const [sessionsError, setSessionsError] = useState<string | null>(null);
  const sessionsPickerRef = useRef<HTMLDivElement | null>(null);

  const activeProfile = useMemo(
    () => profiles.find((p) => p.is_active) ?? null,
    [profiles],
  );

  const [sessionSummary, setSessionSummary] = useState<string | null>(null);
  const [canRevert, setCanRevert] = useState(false);
  const [turn, setTurn] = useState<number>(0);
  const [usage, setUsage] = useState<TokenUsage>({
    prompt_tokens: 0,
    completion_tokens: 0,
    total_tokens: 0,
    cost_usd: 0,
  });
  const [lastError, setLastError] = useState<string | null>(null);
  const [timeline, setTimeline] = useState<TimelineItem[]>([]);
  const [promptTimings, setPromptTimings] = useState<PromptTimings[]>([]);
  const [clientFirstDeltaMs, setClientFirstDeltaMs] = useState<number | null>(null);

  const [prompt, setPrompt] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [expandedTools, setExpandedTools] = useState<Record<string, boolean>>({});


  const hasLiveEventsRef = useRef(false);
  const clientSendPerfRef = useRef<number | null>(null);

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

  // Load saved session state, provider profiles, and model catalog on mount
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
          setSessionSummary(sess.summary ?? null);
          setCanRevert(Boolean(sess.can_revert));
          setTurn(sess.turn);
          setUsage(sess.usage);
          setLastError(sess.last_error);
          setTimeline(snapshotToTimeline(sess.messages));
          if (sess.timings) setPromptTimings(sess.timings);
        }
      } catch {
        // Ignore if running in Tauri or server has no active agent session.
      }

      try {
        const settings = await fetchAgentSettings();
        if (!cancelled) {
          setSummaryModel(settings.summary_model ?? "");
        }
      } catch {
        // Ignore
      }

      try {
        const res = await fetchAgentProfiles();
        if (cancelled) return;
        setProfiles(res.profiles);
        setEnvFallbackAvailable(res.env_fallback_available);
        const active = res.profiles.find((p) => p.is_active);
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

  // Close model picker on outside click or Escape
  useEffect(() => {
    if (!modelPickerOpen) return;
    modelSearchRef.current?.focus();
    const onMouseDown = (e: MouseEvent) => {
      if (
        modelPickerRef.current &&
        !modelPickerRef.current.contains(e.target as Node)
      ) {
        setModelPickerOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setModelPickerOpen(false);
    };
    document.addEventListener("mousedown", onMouseDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onMouseDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [modelPickerOpen]);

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
          setTurn(ev.turn);
          break;
        case "assistant_reasoning_delta":
          if (clientSendPerfRef.current !== null) {
            setClientFirstDeltaMs(Math.round(performance.now() - clientSendPerfRef.current));
            clientSendPerfRef.current = null;
          }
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
          if (clientSendPerfRef.current !== null) {
            setClientFirstDeltaMs(Math.round(performance.now() - clientSendPerfRef.current));
            clientSendPerfRef.current = null;
          }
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
                    boundaryWarning: ev.boundary_warning,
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
          break;
        case "status_changed":
          setStatus(ev.status);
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

  const filteredModels = useMemo(() => {
    const q = modelQuery.trim().toLowerCase();
    return models.filter((m) => {
      if (toolsOnly && !m.supports_tools) return false;
      if (!q) return true;
      return (
        m.id.toLowerCase().includes(q) || m.name.toLowerCase().includes(q)
      );
    });
  }, [models, modelQuery, toolsOnly]);

  const visibleModels = useMemo(
    () => filteredModels.slice(0, 60),
    [filteredModels],
  );

  const exactModelMatch = useMemo(() => {
    const q = modelQuery.trim().toLowerCase();
    if (!q) return true;
    return models.some((m) => m.id.toLowerCase() === q);
  }, [models, modelQuery]);

  const isRunning = status === "running";

  const handleSubmit = async (e?: React.FormEvent) => {
    e?.preventDefault();
    const trimmed = prompt.trim();
    if (!trimmed || submitting || isRunning) return;

    setSubmitting(true);
    setLastError(null);
    setPrompt("");
    clientSendPerfRef.current = performance.now();
    setClientFirstDeltaMs(null);
    setTimeline((prev) => [
      ...prev,
      { kind: "user", id: `usr-${Date.now()}`, text: trimmed },
    ]);

    try {
      const snap = await onSendPrompt({
        prompt: trimmed,
        model: model.trim() || FALLBACK_MODELS[0].id,
        profileId: activeProfile?.id,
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

  const openNewProfileForm = () => {
    setEditingProfileId(null);
    setProfileName("");
    setProfileApiKey("");
    setProfileBaseUrl("");
    setProfileError(null);
    setShowProfileForm(true);
  };

  const openEditProfileForm = (p: ProviderProfile) => {
    setEditingProfileId(p.id);
    setProfileName(p.name);
    setProfileApiKey("");
    setProfileBaseUrl(p.base_url ?? "");
    setProfileError(null);
    setShowProfileForm(true);
  };

  const handleSaveProfile = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!profileName.trim()) {
      setProfileError("Profile name is required.");
      return;
    }
    setProfileSaving(true);
    setProfileError(null);
    try {
      const saved = await upsertAgentProfile({
        id: editingProfileId ?? undefined,
        name: profileName.trim(),
        provider: "openrouter",
        api_key: profileApiKey.trim() || undefined,
        base_url: profileBaseUrl.trim() || undefined,
        default_model: model,
        activate: true,
      });
      const listRes = await fetchAgentProfiles();
      setProfiles(listRes.profiles);
      setEnvFallbackAvailable(listRes.env_fallback_available);
      setShowProfileForm(false);
      await loadModels(saved.id, true);
    } catch (err) {
      setProfileError(err instanceof Error ? err.message : String(err));
    } finally {
      setProfileSaving(false);
    }
  };

  const handleActivateProfile = async (id: string) => {
    setProfileError(null);
    try {
      const activated = await activateAgentProfile(id);
      setProfiles((prev) =>
        prev.map((p) => ({ ...p, is_active: p.id === activated.id })),
      );
      if (activated.default_model) {
        setModel(activated.default_model);
      }
      await loadModels(activated.id, false);
    } catch (err) {
      setProfileError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleDeleteProfile = async (id: string) => {
    setProfileError(null);
    try {
      await deleteAgentProfile(id);
      const listRes = await fetchAgentProfiles();
      setProfiles(listRes.profiles);
      setEnvFallbackAvailable(listRes.env_fallback_available);
      if (editingProfileId === id) {
        setShowProfileForm(false);
      }
      const nextActive = listRes.profiles.find((p) => p.is_active);
      await loadModels(nextActive?.id, false);
    } catch (err) {
      setProfileError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleReset = async () => {
    try {
      await onReset();
      setStatus("idle");
      setSessionSummary(null);
      setCanRevert(false);
      setTurn(0);
      setUsage({ prompt_tokens: 0, completion_tokens: 0, total_tokens: 0, cost_usd: 0 });
      setLastError(null);
      setTimeline([]);
      setExpandedTools({});
      setPromptTimings([]);
      setClientFirstDeltaMs(null);
      clientSendPerfRef.current = null;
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
      setSessionSummary(snap.summary ?? null);
      setCanRevert(Boolean(snap.can_revert));
      setTurn(snap.turn);
      setUsage(snap.usage);
      setLastError(snap.last_error);
      setTimeline(snapshotToTimeline(snap.messages));
      setExpandedTools({});
      setPromptTimings(snap.timings ?? []);
      setClientFirstDeltaMs(null);
      clientSendPerfRef.current = null;
    } catch (err) {
      setLastError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleSummaryModelChange = async (nextModel: string) => {
    setSummaryModel(nextModel);
    try {
      await updateAgentSettings({ summary_model: nextModel || null });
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
          <div className={styles.modelPickerWrap} ref={modelPickerRef}>
            <button
              type="button"
              className={styles.modelSelectBtn}
              disabled={isRunning}
              onClick={() => setModelPickerOpen((v) => !v)}
              title={`Model: ${model}`}
            >
              <span className={styles.modelSelectLabel}>{model}</span>
              <span className={styles.modelSelectCaret}>▾</span>
            </button>

            {modelPickerOpen && (
              <div className={styles.modelPopover}>
                <div className={styles.modelSearchRow}>
                  <input
                    ref={modelSearchRef}
                    className={styles.modelSearchInput}
                    value={modelQuery}
                    onChange={(e) => setModelQuery(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && modelQuery.trim()) {
                        e.preventDefault();
                        const first = visibleModels[0];
                        setModel(first ? first.id : modelQuery.trim());
                        setModelPickerOpen(false);
                        setModelQuery("");
                      }
                    }}
                    placeholder="Search models"
                  />
                  <button
                    type="button"
                    className={styles.iconBtn}
                    disabled={modelsLoading}
                    onClick={() => loadModels(activeProfile?.id, true)}
                    title="Refresh model list"
                  >
                    {modelsLoading ? "…" : "↻"}
                  </button>
                </div>

                <div className={styles.modelFilterRow}>
                  <label className={styles.checkboxRow}>
                    <input
                      type="checkbox"
                      checked={toolsOnly}
                      onChange={(e) => setToolsOnly(e.target.checked)}
                    />
                    <span>Tool-calling models only</span>
                  </label>
                  <span className={styles.modelCount}>
                    {filteredModels.length} shown
                  </span>
                </div>

                {modelsError && (
                  <div className={styles.modelErrorBanner}>
                    Using fallback list ({modelsError})
                  </div>
                )}

                <div className={styles.modelList}>
                  {modelQuery.trim() && !exactModelMatch && (
                    <button
                      type="button"
                      className={styles.modelOption}
                      onClick={() => {
                        setModel(modelQuery.trim());
                        setModelPickerOpen(false);
                        setModelQuery("");
                      }}
                    >
                      <span className={styles.modelOptionId}>
                        Use custom: {modelQuery.trim()}
                      </span>
                    </button>
                  )}

                  {visibleModels.length === 0 ? (
                    <div className={styles.modelEmpty}>
                      No matching models. Press Enter to use &ldquo;{modelQuery.trim()}&rdquo;.
                    </div>
                  ) : (
                    visibleModels.map((m) => {
                      const isSelected = m.id === model;
                      return (
                        <button
                          key={m.id}
                          type="button"
                          className={`${styles.modelOption} ${isSelected ? styles.modelOptionActive : ""}`}
                          onClick={() => {
                            setModel(m.id);
                            setModelPickerOpen(false);
                            setModelQuery("");
                          }}
                        >
                          <div className={styles.modelOptionTop}>
                            <span className={styles.modelOptionId}>{m.id}</span>
                            {!m.supports_tools && (
                              <span className={styles.noToolsBadge}>no tools</span>
                            )}
                          </div>
                          <div className={styles.modelOptionMeta}>
                            <span>{m.name}</span>
                            <span>
                              {m.context_length
                                ? `${Math.round(m.context_length / 1000)}k ctx`
                                : ""}
                              {m.pricing?.prompt_per_1m_usd != null &&
                              m.pricing?.completion_per_1m_usd != null
                                ? ` · $${m.pricing.prompt_per_1m_usd.toFixed(2)}/$${m.pricing.completion_per_1m_usd.toFixed(2)} per 1M`
                                : ""}
                            </span>
                          </div>
                        </button>
                      );
                    })
                  )}

                  {filteredModels.length > visibleModels.length && (
                    <div className={styles.modelMoreHint}>
                      Showing first {visibleModels.length} of{" "}
                      {filteredModels.length} matches — type to narrow down.
                    </div>
                  )}
                </div>
              </div>
            )}
          </div>

          <button
            type="button"
            className={`${styles.iconBtn} ${showSettings ? styles.iconBtnActive : ""}`}
            onClick={() => setShowSettings((v) => !v)}
            title="Provider & context settings"
          >
            Settings
          </button>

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
                    {sessions.map((s) => (
                      <button
                        key={s.session_id}
                        type="button"
                        className={styles.sessionOption}
                        onClick={() => void handleSelectSession(s.session_id)}
                      >
                        <div className={styles.sessionOptionTitle}>{s.summary}</div>
                        <div className={styles.sessionOptionMeta}>
                          <span>{s.model}</span>
                          <span>
                            {s.turn} {s.turn === 1 ? "turn" : "turns"} · {formatRelativeTime(s.updated_at)}
                          </span>
                        </div>
                      </button>
                    ))}
                  </div>
                )}
              </div>
            )}
          </div>
        </div>
      </div>

      {showSettings && (
        <div className={styles.settingsPanel}>
          <div className={styles.settingRow}>
            <div className={styles.profileHeaderRow}>
              <span className={styles.settingLabel}>OpenRouter Auth Profile</span>
              <button
                type="button"
                className={styles.linkBtn}
                onClick={openNewProfileForm}
              >
                + New profile
              </button>
            </div>

            {profiles.length > 0 ? (
              <div className={styles.profileSelectRow}>
                <select
                  className={styles.settingInput}
                  value={activeProfile?.id ?? ""}
                  onChange={(e) => {
                    if (e.target.value) {
                      handleActivateProfile(e.target.value);
                    }
                  }}
                >
                  {profiles.map((p) => (
                    <option key={p.id} value={p.id}>
                      {p.name}
                      {p.api_key_preview ? ` (${p.api_key_preview})` : " (env key)"}
                    </option>
                  ))}
                </select>
                {activeProfile && (
                  <>
                    <button
                      type="button"
                      className={styles.iconBtn}
                      onClick={() => openEditProfileForm(activeProfile)}
                    >
                      Edit
                    </button>
                    <button
                      type="button"
                      className={styles.iconBtn}
                      onClick={() => handleDeleteProfile(activeProfile.id)}
                    >
                      Delete
                    </button>
                  </>
                )}
              </div>
            ) : (
              <div className={styles.authStatusNote}>
                {envFallbackAvailable
                  ? "No saved profile — using server OPENROUTER_API_KEY."
                  : "No saved profile and no OPENROUTER_API_KEY env var detected."}
              </div>
            )}
          </div>

          {showProfileForm && (
            <form className={styles.profileForm} onSubmit={handleSaveProfile}>
              <label className={styles.settingRow}>
                <span className={styles.settingLabel}>Profile Name</span>
                <input
                  className={styles.settingInput}
                  value={profileName}
                  onChange={(e) => setProfileName(e.target.value)}
                  placeholder="Personal OpenRouter"
                />
              </label>
              <label className={styles.settingRow}>
                <span className={styles.settingLabel}>
                  API Key{" "}
                  {editingProfileId &&
                  profiles.find((p) => p.id === editingProfileId)?.api_key_preview
                    ? `(saved: ${profiles.find((p) => p.id === editingProfileId)?.api_key_preview} — leave blank to keep)`
                    : "(optional if OPENROUTER_API_KEY is set)"}
                </span>
                <input
                  type="password"
                  className={styles.settingInput}
                  value={profileApiKey}
                  onChange={(e) => setProfileApiKey(e.target.value)}
                  placeholder="sk-or-v1-..."
                />
              </label>
              <label className={styles.settingRow}>
                <span className={styles.settingLabel}>Base URL (optional)</span>
                <input
                  className={styles.settingInput}
                  value={profileBaseUrl}
                  onChange={(e) => setProfileBaseUrl(e.target.value)}
                  placeholder="https://openrouter.ai/api/v1"
                />
              </label>
              {profileError && (
                <div className={styles.profileErr}>{profileError}</div>
              )}
              <div className={styles.profileFormActions}>
                <button
                  type="submit"
                  className={styles.iconBtnActive + " " + styles.iconBtn}
                  disabled={profileSaving}
                >
                  {profileSaving ? "Saving…" : "Save Profile"}
                </button>
                <button
                  type="button"
                  className={styles.iconBtn}
                  onClick={() => setShowProfileForm(false)}
                >
                  Cancel
                </button>
              </div>
            </form>
          )}

          <div className={styles.settingRow}>
            <span className={styles.settingLabel}>Summary model</span>
            <select
              className={styles.settingSelect}
              value={summaryModel}
              onChange={(e) => void handleSummaryModelChange(e.target.value)}
            >
              <option value="">None</option>
              {summaryModel &&
                !models.some((m) => m.id === summaryModel) && (
                  <option value={summaryModel}>{summaryModel}</option>
                )}
              {models.map((m) => (
                <option key={m.id} value={m.id}>
                  {m.id}
                </option>
              ))}
            </select>
          </div>

          <label className={styles.checkboxRow}>
            <input
              type="checkbox"
              checked={injectRepoOutline}
              onChange={(e) => setInjectRepoOutline(e.target.checked)}
            />
            <span>Push &lt;repo_outline&gt; at session start</span>
          </label>
        </div>
      )}

      <div className={styles.metricsBar}>
        <div className={styles.metricsGroup}>
          <span>Turn {turn}</span>
          <span>
            {usage.total_tokens.toLocaleString()} tok ({usage.prompt_tokens.toLocaleString()} in /{" "}
            {usage.completion_tokens.toLocaleString()} out
            {(usage.cached_tokens ?? 0) > 0 && usage.prompt_tokens > 0
              ? ` · ${Math.round(((usage.cached_tokens ?? 0) / usage.prompt_tokens) * 100)}% cached`
              : ""}
            )
          </span>
          <span className={styles.costValue}>${usage.cost_usd.toFixed(4)}</span>
          {(() => {
            const latest = promptTimings[promptTimings.length - 1];
            if (!latest) return null;
            const lastTurn = latest.turns[latest.turns.length - 1];
            const sendToSrv =
              latest.client_send_at_ms !== null
                ? latest.server_received_at_ms - latest.client_send_at_ms
                : null;
            const parts: string[] = [];
            if (sendToSrv !== null) parts.push(`send→srv ${sendToSrv}ms`);
            if (latest.auth_resolved_ms !== null) parts.push(`auth ${latest.auth_resolved_ms}ms`);
            if (latest.checkpoint_ms !== null) parts.push(`ckpt ${latest.checkpoint_ms}ms`);
            if (latest.outline_ms !== null) parts.push(`outline ${latest.outline_ms}ms`);
            if (lastTurn) {
              if (lastTurn.llm_headers_ms !== null) parts.push(`hdr ${lastTurn.llm_headers_ms}ms`);
              if (lastTurn.first_delta_ms !== null) parts.push(`1st ${lastTurn.first_delta_ms}ms`);
              if (lastTurn.llm_stream_completed_ms !== null) {
                parts.push(`llm ${lastTurn.llm_stream_completed_ms}ms`);
              }
              if (lastTurn.tools_ms !== null) parts.push(`tools ${lastTurn.tools_ms}ms`);
              if (lastTurn.post_edit_hook_ms !== null) {
                parts.push(`hook ${lastTurn.post_edit_hook_ms}ms`);
              }
              parts.push(`turn ${lastTurn.completed_ms}ms`);
            }
            if (clientFirstDeltaMs !== null) parts.push(`ui 1st ${clientFirstDeltaMs}ms`);
            const summary = lastTurn?.first_delta_ms !== null && lastTurn?.first_delta_ms !== undefined
              ? `1st ${lastTurn.first_delta_ms}ms · ${lastTurn.completed_ms}ms`
              : clientFirstDeltaMs !== null
                ? `ui 1st ${clientFirstDeltaMs}ms`
                : latest.outline_ms !== null
                  ? `pre ${latest.outline_ms}ms`
                  : null;
            if (!summary) return null;
            return (
              <span className={styles.ckptBadge} title={parts.join(" | ")}>
                {summary}
              </span>
            );
          })()}
        </div>
      </div>

      <div className={styles.timeline}>
        {timeline.length === 0 && !lastError && (
          <div className={styles.emptyState}>
            Ask Topo Code to implement a change in <strong>{repo}</strong>.
            <br />
            Edits stream live into the Topos Inspector on the right.
          </div>
        )}

        {timeline.map((item, idx) => {
          if (item.kind === "user") {
            return (
              <div key={item.id} className={styles.userMsg}>
                {item.text}
              </div>
            );
          }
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

          const isExpanded = Boolean(expandedTools[item.id]);
          const cardCls = [
            styles.toolCard,
            item.isError ? styles.toolCardError : "",
            item.boundaryWarning ? styles.toolCardWarn : "",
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
                  {item.boundaryWarning && (
                    <span className={styles.warnBadge}>boundary</span>
                  )}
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
                  {item.boundaryWarning && (
                    <div className={styles.boundaryBox}>
                      <strong>Boundary Warning:</strong> {item.boundaryWarning}
                    </div>
                  )}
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
              onClick={() => void handleReset()}
            >
              New Session
            </button>
          )}
        </div>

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
              isRunning
                ? "Agent is running…"
                : "Describe a task… (Enter to send, Shift+Enter for newline)"
            }
            disabled={isRunning || submitting}
          />
          <button
            type="submit"
            className={`${styles.btn} ${styles.btnPrimary}`}
            disabled={isRunning || submitting || !prompt.trim()}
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
      obj.path ?? obj.file ?? obj.symbol ?? obj.pattern ?? obj.command ?? obj.package;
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
