import type React from "react";
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  type AgentEvent,
  deleteAgentSession,
  fetchAgentModels,
  fetchAgentSessions,
  fetchAgentStates,
  fetchModelProviders,
  loadAgentSession,
  type ModelInfo,
  type ModelProvider,
  readRepoFile,
  type SessionListItem,
  type SessionSnapshot,
  setAgentSessionResolved,
  unanchorAgentSession,
} from "../../client";
import type { ResolvedSymbol } from "../../Markdown";
import {
  type SystemDelta,
  symbolFile,
  type TaskAnchorFields,
} from "../../types";
import type { AnchorDraft, TargetScopeKind } from "./targeting";
import { cleanAnchor, hasTaskAnchor } from "./taskAnchor";
import {
  anchorFieldsFromView,
  applyEventToSession,
  applySnapshotToList,
  createEmptySessionView,
  createPlaceholderListItem,
  finalizeActiveReasoning,
  isTerminalStatus,
  listItemFromSnapshot,
  mergeSnapshotMetadata,
  type SessionViewState,
  snapshotToView,
  type TaskMode,
} from "./taskModel";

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

export interface ApertureRequest {
  id: number;
  anchor: AnchorDraft;
  baseKind?: TargetScopeKind;
  groupId?: string | null;
  element?: HTMLElement | null;
}

export interface SendPromptRequest {
  sessionId?: string;
  prompt: string;
  model: string;
  reasoningEffort?: string;
  profileId?: string;
  apiKey?: string;
  baseUrl?: string;
  anchor?: TaskAnchorFields | null;
}

export interface TasksProviderProps {
  repo: string;
  snapshotReady: boolean;
  settingsVersion: number;
  delta: SystemDelta | null;
  onOpenSettings: () => void;
  onOpenPath?: (file: string, line?: number, endLine?: number) => void;
  resolveSymbol?: (symbol: string) => ResolvedSymbol | null;
  onSendPrompt: (opts: SendPromptRequest) => Promise<SessionSnapshot>;
  onStop: (sessionId?: string) => Promise<void>;
  onNavigateAnchor: (anchor: TaskAnchorFields) => void;
  subscribeAgentEvents: (listener: (ev: AgentEvent) => void) => () => void;
  children: React.ReactNode;
}

export interface PendingTaskCreate {
  id: string;
  userMsgId: string;
  prompt: string;
  model: string;
  reasoningEffort: string;
  startedAt: number;
}

export interface TasksContextValue {
  repo: string;
  snapshotReady: boolean;
  onOpenSettings: () => void;
  onOpenPath?: (file: string, line?: number, endLine?: number) => void;
  resolveSymbol?: (symbol: string) => ResolvedSymbol | null;
  sessions: SessionListItem[];
  sessionsLoading: boolean;
  sessionsError: string | null;
  viewsById: Record<string, SessionViewState>;
  mode: TaskMode;
  setMode: (mode: TaskMode) => void;
  selectedSessionId: string | null;
  pendingCreate: PendingTaskCreate | null;
  peekSessionId: string | null;
  loadingSessionId: string | null;
  openTasks: SessionListItem[];
  resolvedTasks: SessionListItem[];
  anchorLostIds: Set<string>;
  resolvingId: string | null;
  models: ModelInfo[];
  modelsLoading: boolean;
  modelsError: string | null;
  activeModelProvider: ModelProvider | null;
  hasModelProvider: boolean;
  draftModel: string;
  draftReasoningEffort: string;
  loadModels: (profileId?: string, refresh?: boolean) => Promise<void>;
  setSessionModel: (sessionId: string | null, model: string) => void;
  setSessionReasoningEffort: (sessionId: string | null, effort: string) => void;
  resolveReasoningEffort: (model: string, effort: string) => string;
  sendMessage: (opts: {
    sessionId?: string;
    prompt: string;
    model: string;
    reasoningEffort?: string;
  }) => Promise<{ ok: boolean; error?: string }>;
  createPinnedTask: (
    prompt: string,
    anchor: TaskAnchorFields,
  ) => Promise<{ sessionId?: string; error?: string }>;
  handleNewTask: () => void;
  handleSelectOpenTask: (sessionId: string) => void;
  handleOpenTaskItem: (item: SessionListItem) => void;
  handleToggleResolvedPeek: (sessionId: string) => void;
  handleResolveSelected: () => Promise<void>;
  handleResolveSession: (sessionId: string, resolved: boolean) => Promise<void>;
  handleUnresolve: (sessionId: string) => Promise<void>;
  deleteSession: (sessionId: string) => Promise<void>;
  openPlateTaskId: string | null;
  openPinnedTask: (
    sessionId: string,
    anchor?: TaskAnchorFields | null,
  ) => Promise<void>;
  toggleTaskPlate: (sessionId: string) => void;
  closePlate: () => void;
  requestTaskAperture: (
    anchor: AnchorDraft,
    options?: {
      baseKind?: TargetScopeKind;
      groupId?: string | null;
      element?: HTMLElement | null;
    },
  ) => void;
  registerApertureHandler: (
    handler: ((request: ApertureRequest) => void) | null,
  ) => () => void;
  stopSession: (sessionId?: string) => Promise<void>;
}

const TasksContext = createContext<TasksContextValue | null>(null);

export const useOptionalTasks = (): TasksContextValue | null =>
  useContext(TasksContext);

export const useTasks = (): TasksContextValue => {
  const value = useContext(TasksContext);
  if (!value) {
    throw new Error("useTasks must be used inside TasksProvider");
  }
  return value;
};

function symbolMatches(
  symbol: { id: string; name: string; qualified_name: string },
  needle: string,
) {
  return (
    symbol.id === needle ||
    symbol.name === needle ||
    symbol.qualified_name === needle ||
    symbol.qualified_name.endsWith(`::${needle}`) ||
    symbol.qualified_name.endsWith(`.${needle}`)
  );
}

export const TasksProvider: React.FC<TasksProviderProps> = ({
  repo,
  snapshotReady,
  settingsVersion,
  delta,
  onOpenSettings,
  onOpenPath,
  resolveSymbol,
  onSendPrompt,
  onStop,
  onNavigateAnchor,
  subscribeAgentEvents,
  children,
}) => {
  const [mode, setMode] = useState<TaskMode>("open");
  const [sessions, setSessions] = useState<SessionListItem[]>([]);
  const [sessionsLoading, setSessionsLoading] = useState(true);
  const [sessionsError, setSessionsError] = useState<string | null>(null);
  const [viewsById, setViewsById] = useState<Record<string, SessionViewState>>(
    {},
  );
  const [selectedSessionId, setSelectedSessionId] = useState<string | null>(
    null,
  );
  const [pendingCreate, setPendingCreate] = useState<PendingTaskCreate | null>(
    null,
  );
  const pendingCreateIdRef = useRef<string | null>(null);
  const clearPendingCreate = useCallback(() => {
    pendingCreateIdRef.current = null;
    setPendingCreate(null);
  }, []);
  const [peekSessionId, setPeekSessionId] = useState<string | null>(null);
  const [loadingSessionId, setLoadingSessionId] = useState<string | null>(null);
  const [resolvingId, setResolvingId] = useState<string | null>(null);
  const [openPlateTaskId, setOpenPlateTaskId] = useState<string | null>(null);
  const apertureHandlerRef = useRef<
    ((request: ApertureRequest) => void) | null
  >(null);
  const apertureRequestSeqRef = useRef(0);
  const [anchorLostIds, setAnchorLostIds] = useState<Set<string>>(new Set());

  const [models, setModels] = useState<ModelInfo[]>(FALLBACK_MODELS);
  const [modelsLoading, setModelsLoading] = useState(false);
  const [modelsError, setModelsError] = useState<string | null>(null);
  const [modelProviders, setModelProviders] = useState<ModelProvider[]>([]);
  const [envFallbackAvailable, setEnvFallbackAvailable] = useState(false);
  const [draftModel, setDraftModel] = useState("");
  const [draftReasoningEffort, setDraftReasoningEffort] = useState("");

  const liveEventSessionIdsRef = useRef<Set<string>>(new Set());
  const viewsByIdRef = useRef(viewsById);
  viewsByIdRef.current = viewsById;
  const sessionsRef = useRef(sessions);
  sessionsRef.current = sessions;
  const deltaRef = useRef(delta);
  deltaRef.current = delta;
  const validatedAnchorsRef = useRef<Map<string, string>>(new Map());
  const lostIdsRef = useRef<Set<string>>(new Set());
  lostIdsRef.current = anchorLostIds;
  const openPlateTaskIdRef = useRef<string | null>(openPlateTaskId);
  openPlateTaskIdRef.current = openPlateTaskId;

  const activeModelProvider = useMemo(
    () => modelProviders.find((p) => p.is_active) ?? null,
    [modelProviders],
  );
  const hasModelProvider = Boolean(activeModelProvider) || envFallbackAvailable;

  const updateView = useCallback(
    (
      sessionId: string,
      updater: (session: SessionViewState) => SessionViewState,
    ) => {
      setViewsById((prev) => {
        const existing = prev[sessionId];
        if (!existing) return prev;
        return { ...prev, [sessionId]: updater(existing) };
      });
    },
    [],
  );

  const syncSessions = useCallback(
    async (showError = false) => {
      try {
        const list = await fetchAgentSessions(repo);
        setSessions(list);
        if (showError) setSessionsError(null);
      } catch (err) {
        if (showError) {
          setSessionsError(err instanceof Error ? err.message : String(err));
        }
      }
    },
    [repo],
  );

  const refreshSnapshotAfterSettle = useCallback(async (sessionId: string) => {
    try {
      const snap = await loadAgentSession(sessionId);
      setViewsById((prev) => {
        const current = prev[sessionId];
        if (!current || current.status === "running") return prev;
        return {
          ...prev,
          [sessionId]: mergeSnapshotMetadata(current, snap),
        };
      });
      setSessions((prev) =>
        prev.map((item) =>
          item.session_id === sessionId
            ? applySnapshotToList(item, snap)
            : item,
        ),
      );
    } catch {
      // Ignore if the session disappeared or the server is unavailable.
    }
  }, []);

  const loadModels = useCallback(
    async (profileId?: string, refresh = false) => {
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
    },
    [],
  );

  const applyDraftDefaults = useCallback(
    (defaultModel?: string | null, defaultReasoningEffort?: string | null) => {
      if (defaultModel) {
        setDraftModel((prev) => prev || defaultModel);
      }
      if (defaultReasoningEffort) {
        setDraftReasoningEffort((prev) => prev || defaultReasoningEffort);
      }
    },
    [],
  );

  const ensureSessionLoaded = useCallback(
    async (sessionId: string) => {
      setLoadingSessionId(sessionId);
      try {
        const snap = await loadAgentSession(sessionId);
        setViewsById((prev) => {
          const existing = prev[sessionId];
          if (
            existing &&
            existing.status === "running" &&
            liveEventSessionIdsRef.current.has(sessionId)
          ) {
            return {
              ...prev,
              [sessionId]: mergeSnapshotMetadata(existing, snap),
            };
          }
          return { ...prev, [sessionId]: snapshotToView(snap) };
        });
        setSessions((prev) => {
          const idx = prev.findIndex((s) => s.session_id === sessionId);
          if (idx === -1) {
            return [listItemFromSnapshot(snap, repo), ...prev];
          }
          const copy = prev.slice();
          copy[idx] = applySnapshotToList(copy[idx], snap);
          return copy;
        });
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        setSessionsError(msg);
      } finally {
        setLoadingSessionId((prev) => (prev === sessionId ? null : prev));
      }
    },
    [repo],
  );

  // Load repo-scoped tasks, live sessions, model providers, and model catalog.
  useEffect(() => {
    let cancelled = false;
    (async () => {
      setSessionsLoading(true);
      try {
        const [listResult, statesResult] = await Promise.allSettled([
          fetchAgentSessions(repo),
          fetchAgentStates(),
        ]);
        if (cancelled) return;
        let nextList: SessionListItem[] = [];
        if (listResult.status === "fulfilled") {
          nextList = listResult.value;
          setSessionsError(null);
        } else {
          setSessionsError(
            listResult.reason instanceof Error
              ? listResult.reason.message
              : String(listResult.reason),
          );
        }
        if (statesResult.status === "fulfilled") {
          const state = statesResult.value;
          setViewsById((prev) => {
            const next = { ...prev };
            for (const snap of state.sessions) {
              if (
                !prev[snap.session_id] ||
                !liveEventSessionIdsRef.current.has(snap.session_id)
              ) {
                next[snap.session_id] = snapshotToView(snap);
              }
            }
            return next;
          });
          for (const snap of state.sessions) {
            const idx = nextList.findIndex(
              (s) => s.session_id === snap.session_id,
            );
            if (idx === -1) {
              nextList = [listItemFromSnapshot(snap, repo), ...nextList];
            } else {
              nextList = nextList.map((item) =>
                item.session_id === snap.session_id
                  ? applySnapshotToList(item, snap)
                  : item,
              );
            }
          }
        }
        setSessions(nextList);
      } finally {
        if (!cancelled) setSessionsLoading(false);
      }

      try {
        const res = await fetchModelProviders();
        if (cancelled) return;
        setModelProviders(res.model_providers);
        setEnvFallbackAvailable(res.env_fallback_available);
        const active = res.model_providers.find((p) => p.is_active);
        applyDraftDefaults(
          active?.default_model,
          active?.default_reasoning_effort,
        );
        await loadModels(active?.id, false);
      } catch {
        if (!cancelled) await loadModels(undefined, false);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [repo, loadModels, applyDraftDefaults]);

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
        applyDraftDefaults(
          active?.default_model,
          active?.default_reasoning_effort,
        );
        await loadModels(active?.id, false);
      } catch {
        // Ignore
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [settingsVersion, loadModels, applyDraftDefaults]);

  // Subscribe to SSE agent events and route each event strictly by ev.session_id.
  useEffect(() => {
    return subscribeAgentEvents((ev) => {
      const sid = ev.session_id;
      if (!sid) return;
      liveEventSessionIdsRef.current.add(sid);

      setViewsById((prev) => {
        const base = prev[sid] ?? createEmptySessionView(sid);
        const updated = applyEventToSession(base, ev);
        return { ...prev, [sid]: updated };
      });

      setSessions((prev) => {
        let next = prev;
        let idx = prev.findIndex((s) => s.session_id === sid);
        if (idx === -1) {
          const placeholder = createPlaceholderListItem(sid, repo);
          next = [placeholder, ...prev];
          idx = 0;
        }
        const item = { ...next[idx] };
        switch (ev.type) {
          case "session_started":
            item.model = ev.model || item.model;
            item.status = "running";
            break;
          case "session_summary_updated":
            item.summary = ev.summary;
            break;
          case "turn_started":
            item.turn = ev.turn;
            item.status = "running";
            break;
          case "usage_updated":
            item.usage = ev.session_usage;
            break;
          case "status_changed":
            item.status = ev.status;
            break;
          default:
            break;
        }
        item.updated_at = Date.now();
        if (next === prev) {
          next = prev.slice();
        }
        next[idx] = item;
        return next;
      });

      if (ev.type === "status_changed" && ev.status !== "running") {
        void syncSessions(false);
        void refreshSnapshotAfterSettle(sid);
      }
    });
  }, [subscribeAgentEvents, repo, syncSessions, refreshSnapshotAfterSettle]);

  const openTasks = useMemo(() => {
    const byId = new Map<string, SessionListItem>();
    for (const item of sessions) {
      if (item.resolved_at == null) byId.set(item.session_id, item);
    }
    for (const [id, view] of Object.entries(viewsById)) {
      if (view.resolvedAt != null) continue;
      const existing = byId.get(id);
      if (!existing) {
        byId.set(id, {
          ...createPlaceholderListItem(id, repo),
          summary: view.summary?.trim() || "New task",
          model: view.model,
          status: view.status,
          usage: view.usage,
          turn: 0,
          surface: view.surface,
          file: view.file,
          line_start: view.lineStart,
          line_end: view.lineEnd,
          symbol: view.symbol,
          resolved_at: null,
        });
      }
    }
    return Array.from(byId.values())
      .map((item) => {
        const view = viewsById[item.session_id];
        if (!view) return item;
        return {
          ...item,
          summary: view.summary?.trim() || item.summary,
          model: view.model || item.model,
          status: view.status,
          usage: view.usage,
          surface: view.surface ?? item.surface ?? null,
          file: view.file ?? item.file ?? null,
          line_start: view.lineStart ?? item.line_start ?? null,
          line_end: view.lineEnd ?? item.line_end ?? null,
          symbol: view.symbol ?? item.symbol ?? null,
          resolved_at: view.resolvedAt ?? item.resolved_at ?? null,
        };
      })
      .filter((item) => item.resolved_at == null)
      .sort((a, b) => b.created_at - a.created_at);
  }, [sessions, viewsById, repo]);

  const resolvedTasks = useMemo(() => {
    const byId = new Map<string, SessionListItem>();
    for (const item of sessions) {
      if (item.resolved_at != null) byId.set(item.session_id, item);
    }
    for (const [id, view] of Object.entries(viewsById)) {
      if (view.resolvedAt == null) continue;
      const existing = byId.get(id);
      if (!existing) {
        byId.set(id, {
          ...createPlaceholderListItem(id, repo),
          summary: view.summary?.trim() || "Untitled task",
          model: view.model,
          status: view.status,
          usage: view.usage,
          surface: view.surface,
          file: view.file,
          line_start: view.lineStart,
          line_end: view.lineEnd,
          symbol: view.symbol,
          resolved_at: view.resolvedAt,
        });
      }
    }
    return Array.from(byId.values())
      .map((item) => {
        const view = viewsById[item.session_id];
        if (!view) return item;
        return {
          ...item,
          summary: view.summary?.trim() || item.summary,
          status: view.status,
          surface: view.surface ?? item.surface ?? null,
          file: view.file ?? item.file ?? null,
          line_start: view.lineStart ?? item.line_start ?? null,
          line_end: view.lineEnd ?? item.line_end ?? null,
          symbol: view.symbol ?? item.symbol ?? null,
          resolved_at: view.resolvedAt ?? item.resolved_at,
        };
      })
      .filter((item) => item.resolved_at != null)
      .sort(
        (a, b) =>
          (b.resolved_at ?? b.updated_at) - (a.resolved_at ?? a.updated_at),
      );
  }, [sessions, viewsById, repo]);

  const isAnchorValid = useCallback(
    async (anchor: TaskAnchorFields): Promise<boolean> => {
      if (!hasTaskAnchor(anchor)) return false;
      const surface = anchor.surface === "code" ? "code" : "changes";
      if (surface === "code") {
        if (!anchor.file) return false;
        try {
          const res = await readRepoFile(repo, anchor.file);
          if (typeof res.content === "string") {
            const lineCount = Math.max(1, res.content.split("\n").length);
            if (anchor.line_start != null && anchor.line_start > lineCount) {
              return false;
            }
            if (anchor.line_end != null && anchor.line_end > lineCount) {
              return false;
            }
          }
          return true;
        } catch {
          return false;
        }
      }
      const currentDelta = deltaRef.current;
      if (!currentDelta) return true;
      if (anchor.symbol) {
        const matches = currentDelta.symbols.some((symbol) => {
          if (anchor.file && symbolFile(symbol) !== anchor.file) return false;
          return symbolMatches(symbol, anchor.symbol ?? "");
        });
        if (!matches) return false;
      }
      if (anchor.file) {
        const inDelta =
          currentDelta.files.some((file) => file.file === anchor.file) ||
          currentDelta.symbols.some(
            (symbol) => symbolFile(symbol) === anchor.file,
          );
        if (!inDelta) return false;
      }
      return true;
    },
    [repo],
  );

  const clearLocalAnchor = useCallback((sessionId: string) => {
    setViewsById((prev) => {
      const view = prev[sessionId];
      if (!view) return prev;
      return {
        ...prev,
        [sessionId]: {
          ...view,
          surface: null,
          file: null,
          lineStart: null,
          lineEnd: null,
          symbol: null,
        },
      };
    });
    setSessions((prev) =>
      prev.map((item) =>
        item.session_id === sessionId
          ? {
              ...item,
              surface: null,
              file: null,
              line_start: null,
              line_end: null,
              symbol: null,
            }
          : item,
      ),
    );
  }, []);

  const markAnchorLost = useCallback(
    (sessionId: string) => {
      if (lostIdsRef.current.has(sessionId)) return;
      lostIdsRef.current = new Set(lostIdsRef.current);
      lostIdsRef.current.add(sessionId);
      setAnchorLostIds(lostIdsRef.current);
      const wasOpenOnCanvas = openPlateTaskIdRef.current === sessionId;
      setOpenPlateTaskId((prev) => (prev === sessionId ? null : prev));
      if (wasOpenOnCanvas) {
        clearPendingCreate();
        setMode("open");
        setPeekSessionId(null);
        setSelectedSessionId(sessionId);
      }
      clearLocalAnchor(sessionId);
      void unanchorAgentSession(sessionId).catch(() => {});
    },
    [clearLocalAnchor, clearPendingCreate],
  );

  useEffect(() => {
    void delta;
    validatedAnchorsRef.current.clear();
  }, [delta]);

  // Detect missing anchors and gracefully unanchor them into read-only fallbacks.
  useEffect(() => {
    if (!snapshotReady || !delta) return;
    let cancelled = false;
    (async () => {
      for (const item of openTasks) {
        const id = item.session_id;
        const anchor = cleanAnchor({
          surface: item.surface ?? null,
          file: item.file ?? null,
          line_start: item.line_start ?? null,
          line_end: item.line_end ?? null,
          symbol: item.symbol ?? null,
        });
        if (!anchor || lostIdsRef.current.has(id)) continue;
        const key = [
          anchor.surface,
          anchor.file,
          anchor.line_start,
          anchor.line_end,
          anchor.symbol,
        ].join("|");
        if (validatedAnchorsRef.current.get(id) === key) continue;
        validatedAnchorsRef.current.set(id, key);
        const valid = await isAnchorValid(anchor);
        if (cancelled) return;
        if (!valid) {
          markAnchorLost(id);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [openTasks, snapshotReady, delta, isAnchorValid, markAnchorLost]);

  const resolveReasoningEffort = useCallback(
    (model: string, effort: string) => {
      const info =
        models.find((m) => m.id === model) ??
        FALLBACK_MODELS.find((m) => m.id === model);
      const efforts = (info?.reasoning?.supported_efforts ?? [])
        .map((item) => item.trim())
        .filter(Boolean);
      return efforts.includes(effort) ? effort : "";
    },
    [models],
  );

  const setSessionModel = useCallback(
    (sessionId: string | null, next: string) => {
      if (sessionId && viewsByIdRef.current[sessionId]) {
        updateView(sessionId, (sess) => ({ ...sess, model: next }));
      } else {
        setDraftModel(next);
      }
    },
    [updateView],
  );

  const setSessionReasoningEffort = useCallback(
    (sessionId: string | null, next: string) => {
      if (sessionId && viewsByIdRef.current[sessionId]) {
        updateView(sessionId, (sess) => ({
          ...sess,
          reasoningEffort: next,
        }));
      } else {
        setDraftReasoningEffort(next);
      }
    },
    [updateView],
  );

  const handleNewTask = useCallback(() => {
    clearPendingCreate();
    setMode("open");
    setSelectedSessionId(null);
    setPeekSessionId(null);
    setSessionsError(null);
  }, [clearPendingCreate]);

  const handleSelectOpenTask = useCallback(
    (sessionId: string) => {
      clearPendingCreate();
      setMode("open");
      setPeekSessionId(null);
      setSelectedSessionId(sessionId);
      if (!viewsByIdRef.current[sessionId]) {
        void ensureSessionLoaded(sessionId);
      }
    },
    [clearPendingCreate, ensureSessionLoaded],
  );

  const openPinnedTask = useCallback(
    async (sessionId: string, anchorOverride?: TaskAnchorFields | null) => {
      const view = viewsByIdRef.current[sessionId];
      const item = sessionsRef.current.find((s) => s.session_id === sessionId);
      const rawAnchor =
        anchorOverride ??
        anchorFieldsFromView(
          view ?? {
            ...createEmptySessionView(sessionId),
            surface: item?.surface ?? null,
            file: item?.file ?? null,
            lineStart: item?.line_start ?? null,
            lineEnd: item?.line_end ?? null,
            symbol: item?.symbol ?? null,
          },
        );
      const anchor = cleanAnchor(rawAnchor);
      if (!anchor || lostIdsRef.current.has(sessionId)) {
        if (anchor && lostIdsRef.current.has(sessionId)) {
          handleSelectOpenTask(sessionId);
        }
        return;
      }
      const valid = await isAnchorValid(anchor);
      if (!valid) {
        markAnchorLost(sessionId);
        handleSelectOpenTask(sessionId);
        return;
      }
      if (!viewsByIdRef.current[sessionId]) {
        void ensureSessionLoaded(sessionId);
      }
      onNavigateAnchor(anchor);
      setOpenPlateTaskId(sessionId);
    },
    [
      ensureSessionLoaded,
      handleSelectOpenTask,
      isAnchorValid,
      markAnchorLost,
      onNavigateAnchor,
    ],
  );

  const handleOpenTaskItem = useCallback(
    (item: SessionListItem) => {
      const anchor = cleanAnchor({
        surface: item.surface ?? null,
        file: item.file ?? null,
        line_start: item.line_start ?? null,
        line_end: item.line_end ?? null,
        symbol: item.symbol ?? null,
      });
      if (anchor && !lostIdsRef.current.has(item.session_id)) {
        void openPinnedTask(item.session_id, anchor);
      } else {
        handleSelectOpenTask(item.session_id);
      }
    },
    [handleSelectOpenTask, openPinnedTask],
  );

  const handleToggleResolvedPeek = useCallback(
    (sessionId: string) => {
      if (peekSessionId === sessionId) {
        setPeekSessionId(null);
        return;
      }
      setPeekSessionId(sessionId);
      if (!viewsByIdRef.current[sessionId]) {
        void ensureSessionLoaded(sessionId);
      }
    },
    [ensureSessionLoaded, peekSessionId],
  );

  const handleResolveSession = useCallback(
    async (sessionId: string, resolved: boolean) => {
      if (resolvingId) return;
      setResolvingId(sessionId);
      try {
        const res = await setAgentSessionResolved(sessionId, resolved);
        if (resolved) {
          const resolvedAt = res.resolved_at ?? Date.now();
          updateView(sessionId, (sess) => ({ ...sess, resolvedAt }));
          setSessions((prev) =>
            prev.map((item) =>
              item.session_id === sessionId
                ? { ...item, resolved_at: resolvedAt }
                : item,
            ),
          );
          setSelectedSessionId((prev) => (prev === sessionId ? null : prev));
          setOpenPlateTaskId((prev) => (prev === sessionId ? null : prev));
        } else {
          updateView(sessionId, (sess) => ({ ...sess, resolvedAt: null }));
          setSessions((prev) =>
            prev.map((item) =>
              item.session_id === sessionId
                ? { ...item, resolved_at: res.resolved_at ?? null }
                : item,
            ),
          );
          setPeekSessionId((prev) => (prev === sessionId ? null : prev));
          clearPendingCreate();
          setMode("open");
          setSelectedSessionId(sessionId);
          if (!viewsByIdRef.current[sessionId]) {
            void ensureSessionLoaded(sessionId);
          }
        }
        setSessionsError(null);
      } catch (err) {
        setSessionsError(err instanceof Error ? err.message : String(err));
      } finally {
        setResolvingId((prev) => (prev === sessionId ? null : prev));
      }
    },
    [clearPendingCreate, ensureSessionLoaded, resolvingId, updateView],
  );

  const handleResolveSelected = useCallback(async () => {
    if (!selectedSessionId) return;
    await handleResolveSession(selectedSessionId, true);
  }, [handleResolveSession, selectedSessionId]);

  const handleUnresolve = useCallback(
    async (sessionId: string) => {
      if (resolvingId) return;
      setResolvingId(sessionId);
      try {
        const res = await setAgentSessionResolved(sessionId, false);
        updateView(sessionId, (sess) => ({ ...sess, resolvedAt: null }));
        setSessions((prev) =>
          prev.map((item) =>
            item.session_id === sessionId
              ? { ...item, resolved_at: res.resolved_at ?? null }
              : item,
          ),
        );
        setPeekSessionId((prev) => (prev === sessionId ? null : prev));
        clearPendingCreate();
        setMode("open");
        setSelectedSessionId(sessionId);
        if (!viewsByIdRef.current[sessionId]) {
          void ensureSessionLoaded(sessionId);
        }
        setSessionsError(null);
      } catch (err) {
        setSessionsError(err instanceof Error ? err.message : String(err));
      } finally {
        setResolvingId((prev) => (prev === sessionId ? null : prev));
      }
    },
    [clearPendingCreate, ensureSessionLoaded, resolvingId, updateView],
  );

  const deleteSession = useCallback(async (sessionId: string) => {
    await deleteAgentSession(sessionId);
    liveEventSessionIdsRef.current.delete(sessionId);
    setSessions((prev) => prev.filter((s) => s.session_id !== sessionId));
    setViewsById((prev) => {
      if (!(sessionId in prev)) return prev;
      const next = { ...prev };
      delete next[sessionId];
      return next;
    });
    setSelectedSessionId((prev) => (prev === sessionId ? null : prev));
    setPeekSessionId((prev) => (prev === sessionId ? null : prev));
    setOpenPlateTaskId((prev) => (prev === sessionId ? null : prev));
  }, []);

  const performSubmit = useCallback(
    async (opts: {
      sessionId?: string;
      prompt: string;
      model: string;
      reasoningEffort?: string;
      anchor?: TaskAnchorFields | null;
      selectOnCreate: boolean;
    }): Promise<SessionSnapshot> => {
      const trimmed = opts.prompt.trim();
      const chosenModel = opts.model.trim();
      if (!trimmed) throw new Error("Prompt is required");
      if (!chosenModel) throw new Error("Select a model to start");
      const targetSessionId = opts.sessionId;
      const targetView = targetSessionId
        ? (viewsByIdRef.current[targetSessionId] ?? null)
        : null;
      if (targetView?.status === "running") {
        throw new Error("Agent is running");
      }
      if (!targetSessionId && (!snapshotReady || !hasModelProvider)) {
        throw new Error(
          !snapshotReady
            ? "Waiting for repository snapshot"
            : "Configure a Model Provider in Settings to start",
        );
      }

      const userMsgId = `usr-${Date.now()}`;
      setSessionsError(null);

      let pendingId: string | null = null;
      if (!targetSessionId && opts.selectOnCreate) {
        pendingId = `pending-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`;
        pendingCreateIdRef.current = pendingId;
        setMode("open");
        setPeekSessionId(null);
        setSelectedSessionId(null);
        setPendingCreate({
          id: pendingId,
          userMsgId,
          prompt: trimmed,
          model: chosenModel,
          reasoningEffort: opts.reasoningEffort || "",
          startedAt: performance.now(),
        });
      }

      if (targetSessionId && targetView) {
        updateView(targetSessionId, (existing) => ({
          ...existing,
          model: existing.model || chosenModel,
          lastError: null,
          status: existing.status === "error" ? "idle" : existing.status,
          turnStartedAt: null,
          timeline: [
            ...finalizeActiveReasoning(existing.timeline),
            { kind: "user", id: userMsgId, text: trimmed },
          ],
        }));
      }

      try {
        const snap = await onSendPrompt({
          sessionId: targetSessionId,
          prompt: trimmed,
          model: chosenModel,
          reasoningEffort: opts.reasoningEffort || undefined,
          profileId: activeModelProvider?.id,
          anchor: opts.anchor ?? undefined,
        });
        const sid = snap.session_id;

        setViewsById((prev) => {
          const existing = prev[sid];
          if (!existing) {
            const base = snapshotToView(snap);
            const hasUserMsg = base.timeline.some(
              (item) =>
                item.kind === "user" &&
                (item.id === userMsgId || item.text === trimmed),
            );
            return {
              ...prev,
              [sid]: {
                ...base,
                timeline: hasUserMsg
                  ? base.timeline
                  : [
                      { kind: "user", id: userMsgId, text: trimmed },
                      ...base.timeline,
                    ],
              },
            };
          }
          const hasUserMsg = existing.timeline.some(
            (item) =>
              item.kind === "user" &&
              (item.id === userMsgId || item.text === trimmed),
          );
          return {
            ...prev,
            [sid]: {
              ...existing,
              model: snap.model || existing.model,
              reasoningEffort:
                snap.reasoning_effort ?? existing.reasoningEffort,
              summary: existing.summary ?? snap.summary ?? null,
              usage: snap.usage ?? existing.usage,
              status:
                existing.status === "running"
                  ? "running"
                  : existing.status === "idle"
                    ? snap.status
                    : existing.status,
              resolvedAt: snap.resolved_at ?? existing.resolvedAt,
              surface: snap.surface ?? existing.surface,
              file: snap.file ?? existing.file,
              lineStart: snap.line_start ?? existing.lineStart,
              lineEnd: snap.line_end ?? existing.lineEnd,
              symbol: snap.symbol ?? existing.symbol,
              scopeReceipt: snap.scope_receipt ?? existing.scopeReceipt,
              timeline: hasUserMsg
                ? existing.timeline
                : [
                    { kind: "user", id: userMsgId, text: trimmed },
                    ...existing.timeline,
                  ],
            },
          };
        });

        setSessions((prev) => {
          const idx = prev.findIndex((s) => s.session_id === sid);
          const base = idx >= 0 ? prev[idx] : listItemFromSnapshot(snap, repo);
          const merged = applySnapshotToList(base, snap);
          if (
            idx >= 0 &&
            isTerminalStatus(base.status) &&
            snap.status === "running"
          ) {
            merged.status = base.status;
          }
          const baseSummary = base.summary?.trim();
          if (baseSummary && baseSummary !== "New task") {
            merged.summary = base.summary;
          }
          if (idx >= 0) {
            const copy = prev.slice();
            copy[idx] = merged;
            return copy;
          }
          return [merged, ...prev];
        });

        if (!targetSessionId && opts.selectOnCreate) {
          if (!pendingId || pendingCreateIdRef.current === pendingId) {
            pendingCreateIdRef.current = null;
            setMode("open");
            setPeekSessionId(null);
            setSelectedSessionId(sid);
            setPendingCreate(null);
          }
        }
        return snap;
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        if (pendingId && pendingCreateIdRef.current === pendingId) {
          pendingCreateIdRef.current = null;
          setPendingCreate(null);
        }
        if (targetSessionId) {
          updateView(targetSessionId, (existing) => ({
            ...existing,
            lastError: msg,
            status: existing.status === "running" ? "running" : "error",
          }));
        }
        throw err;
      }
    },
    [
      activeModelProvider?.id,
      hasModelProvider,
      onSendPrompt,
      repo,
      snapshotReady,
      updateView,
    ],
  );

  const sendMessage = useCallback(
    async (opts: {
      sessionId?: string;
      prompt: string;
      model: string;
      reasoningEffort?: string;
    }) => {
      try {
        await performSubmit({
          sessionId: opts.sessionId,
          prompt: opts.prompt,
          model: opts.model,
          reasoningEffort: opts.reasoningEffort,
          selectOnCreate: !opts.sessionId,
        });
        return { ok: true };
      } catch (err) {
        return {
          ok: false,
          error: err instanceof Error ? err.message : String(err),
        };
      }
    },
    [performSubmit],
  );

  const createPinnedTask = useCallback(
    async (prompt: string, rawAnchor: TaskAnchorFields) => {
      const anchor = cleanAnchor(rawAnchor);
      if (!anchor) return { error: "Missing task anchor" };
      const trimmed = prompt.trim();
      if (!trimmed) return { error: "Enter a directive for this task" };
      if (!snapshotReady) return { error: "Waiting for repository snapshot…" };
      if (!hasModelProvider) {
        return { error: "Configure a Model Provider in Settings to start" };
      }
      const model = draftModel.trim();
      if (!model) return { error: "Select a model to start" };
      try {
        const snap = await performSubmit({
          prompt: trimmed,
          model,
          reasoningEffort: resolveReasoningEffort(model, draftReasoningEffort),
          anchor,
          selectOnCreate: false,
        });
        setMode("open");
        setPeekSessionId(null);
        setOpenPlateTaskId(snap.session_id);
        return { sessionId: snap.session_id };
      } catch (err) {
        return { error: err instanceof Error ? err.message : String(err) };
      }
    },
    [
      draftModel,
      draftReasoningEffort,
      hasModelProvider,
      performSubmit,
      resolveReasoningEffort,
      snapshotReady,
    ],
  );

  const toggleTaskPlate = useCallback(
    (sessionId: string) => {
      if (openPlateTaskIdRef.current === sessionId) {
        setOpenPlateTaskId(null);
        return;
      }
      if (!viewsByIdRef.current[sessionId]) {
        void ensureSessionLoaded(sessionId);
      }
      setOpenPlateTaskId(sessionId);
    },
    [ensureSessionLoaded],
  );

  const closePlate = useCallback(() => {
    setOpenPlateTaskId(null);
  }, []);

  const requestTaskAperture = useCallback(
    (
      anchor: AnchorDraft,
      options?: {
        baseKind?: TargetScopeKind;
        groupId?: string | null;
        element?: HTMLElement | null;
      },
    ) => {
      apertureRequestSeqRef.current += 1;
      apertureHandlerRef.current?.({
        id: apertureRequestSeqRef.current,
        anchor,
        baseKind: options?.baseKind,
        groupId: options?.groupId,
        element: options?.element,
      });
    },
    [],
  );

  const registerApertureHandler = useCallback(
    (handler: ((request: ApertureRequest) => void) | null) => {
      apertureHandlerRef.current = handler;
      return () => {
        if (apertureHandlerRef.current === handler) {
          apertureHandlerRef.current = null;
        }
      };
    },
    [],
  );

  const stopSession = useCallback(
    async (sessionId?: string) => {
      try {
        await onStop(sessionId);
      } catch {
        // Stop errors are surfaced through session status/events.
      }
    },
    [onStop],
  );

  const value: TasksContextValue = {
    repo,
    snapshotReady,
    onOpenSettings,
    onOpenPath,
    resolveSymbol,
    sessions,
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
    createPinnedTask,
    handleNewTask,
    handleSelectOpenTask,
    handleOpenTaskItem,
    handleToggleResolvedPeek,
    handleResolveSelected,
    handleResolveSession,
    handleUnresolve,
    deleteSession,
    openPlateTaskId,
    openPinnedTask,
    toggleTaskPlate,
    closePlate,
    requestTaskAperture,
    registerApertureHandler,
    stopSession,
  };

  return (
    <TasksContext.Provider value={value}>{children}</TasksContext.Provider>
  );
};
