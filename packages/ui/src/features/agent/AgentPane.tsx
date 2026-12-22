import { Ellipsis, Plus, Trash2, X } from "lucide-react";
import type React from "react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  type AgentEvent,
  type AgentStatus,
  type ChatMessage,
  deleteAgentSession,
  fetchAgentModels,
  fetchAgentSessions,
  fetchAgentStates,
  fetchModelProviders,
  loadAgentSession,
  type ModelInfo,
  type ModelProvider,
  type PromptTimings,
  type SessionListItem,
  type SessionSnapshot,
  type TokenUsage,
} from "../../client";
import { Markdown, type ResolvedSymbol } from "../../Markdown";
import { Button } from "../../primitives/Button";
import { Chevron } from "../../primitives/Chevron";
import { EmptyState } from "../../primitives/EmptyState";
import { ErrorBanner } from "../../primitives/ErrorBanner";
import { Modal } from "../../primitives/Modal";
import { ModelSelect } from "../../primitives/ModelSelect";
import { Popover } from "../../primitives/Popover";
import { Select } from "../../primitives/Select";
import { Textarea } from "../../primitives/Textarea";
import { ICON_SIZE } from "../../tokens";
import styles from "./AgentPane.module.css";

const MAX_CACHED_IDLE_SESSIONS = 6;
const MAX_RETAINED_PROMPT_TIMINGS = 32;

const EMPTY_USAGE: TokenUsage = {
  prompt_tokens: 0,
  cached_tokens: 0,
  completion_tokens: 0,
  total_tokens: 0,
  context_tokens: 0,
  cost_usd: 0,
};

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

interface SessionViewState {
  sessionId: string;
  status: AgentStatus;
  model: string;
  reasoningEffort: string;
  summary: string | null;
  usage: TokenUsage;
  lastError: string | null;
  timeline: TimelineItem[];
  promptTimings: PromptTimings[];
  turnStartedAt: number | null;
  /** True for client-only empty sessions that have not been sent to the server yet. */
  isDraft: boolean;
}

let draftSessionCounter = 0;

function createDraftSessionId(): string {
  draftSessionCounter += 1;
  return `draft-${Date.now().toString(36)}-${draftSessionCounter}`;
}

function snapshotToTimeline(messages: ChatMessage[]): TimelineItem[] {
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

function snapshotToView(snap: SessionSnapshot): SessionViewState {
  return {
    sessionId: snap.session_id,
    status: snap.status,
    model: snap.model,
    reasoningEffort: snap.reasoning_effort ?? "",
    summary: snap.summary ?? null,
    usage: snap.usage ?? { ...EMPTY_USAGE },
    lastError: snap.last_error,
    timeline: snapshotToTimeline(snap.messages),
    promptTimings: snap.timings ?? [],
    turnStartedAt: snap.status === "running" ? performance.now() : null,
    isDraft: false,
  };
}

function createEmptySessionView(
  sessionId: string,
  model = "",
): SessionViewState {
  return {
    sessionId,
    status: "idle",
    model,
    reasoningEffort: "",
    summary: null,
    usage: { ...EMPTY_USAGE },
    lastError: null,
    timeline: [],
    promptTimings: [],
    turnStartedAt: null,
    isDraft: false,
  };
}

function createDraftSessionView(
  sessionId: string,
  model = "",
  reasoningEffort = "",
): SessionViewState {
  return {
    sessionId,
    status: "idle",
    model,
    reasoningEffort,
    summary: null,
    usage: { ...EMPTY_USAGE },
    lastError: null,
    timeline: [],
    promptTimings: [],
    turnStartedAt: null,
    isDraft: true,
  };
}

function finalizeActiveReasoning(timeline: TimelineItem[]): TimelineItem[] {
  const lastIdx = timeline.length - 1;
  if (lastIdx < 0) return timeline;
  const last = timeline[lastIdx];
  if (last.kind !== "reasoning" || !last.active) return timeline;
  const copy = timeline.slice();
  copy[lastIdx] = { ...last, active: false };
  return copy;
}

function applyEventToSession(
  prev: SessionViewState,
  ev: AgentEvent,
): SessionViewState {
  switch (ev.type) {
    case "session_started":
      return {
        ...prev,
        model: ev.model || prev.model,
        status: "running",
        lastError: null,
      };
    case "session_summary_updated":
      return {
        ...prev,
        summary: ev.summary,
      };
    case "turn_started":
      return {
        ...prev,
        turnStartedAt: performance.now(),
      };
    case "assistant_reasoning_delta": {
      const timeline = prev.timeline;
      const last = timeline[timeline.length - 1];
      if (last && last.kind === "reasoning" && last.active) {
        const copy = timeline.slice();
        copy[copy.length - 1] = { ...last, text: last.text + ev.text };
        return { ...prev, timeline: copy };
      }
      return {
        ...prev,
        timeline: [
          ...timeline,
          {
            kind: "reasoning",
            id: `reason-${Date.now()}-${timeline.length}`,
            text: ev.text,
            active: true,
          },
        ],
      };
    }
    case "assistant_delta": {
      const finalized = finalizeActiveReasoning(prev.timeline);
      const last = finalized[finalized.length - 1];
      if (last && last.kind === "assistant") {
        const copy = finalized.slice();
        copy[copy.length - 1] = { ...last, text: last.text + ev.text };
        return { ...prev, timeline: copy };
      }
      return {
        ...prev,
        timeline: [
          ...finalized,
          {
            kind: "assistant",
            id: `asst-${Date.now()}-${finalized.length}`,
            text: ev.text,
          },
        ],
      };
    }
    case "tool_call_started":
      return {
        ...prev,
        timeline: [
          ...finalizeActiveReasoning(prev.timeline),
          {
            kind: "tool",
            id: ev.id,
            name: ev.name,
            arguments: ev.arguments,
            running: true,
          },
        ],
      };
    case "tool_call_completed": {
      const timeline = prev.timeline;
      let idx = -1;
      for (let i = timeline.length - 1; i >= 0; i--) {
        const item = timeline[i];
        if (item.kind === "tool" && item.id === ev.id) {
          idx = i;
          break;
        }
      }
      if (idx === -1) return prev;
      const existing = timeline[idx];
      if (existing.kind !== "tool") return prev;
      const copy = timeline.slice();
      copy[idx] = {
        ...existing,
        output: ev.output,
        isError: ev.is_error,
        durationMs: ev.duration_ms,
        running: false,
      };
      return { ...prev, timeline: copy };
    }
    case "usage_updated":
      return {
        ...prev,
        usage: ev.session_usage,
      };
    case "timings_updated": {
      const idx = prev.promptTimings.findIndex(
        (p) => p.prompt_index === ev.timings.prompt_index,
      );
      if (idx >= 0) {
        const copy = prev.promptTimings.slice();
        copy[idx] = ev.timings;
        return { ...prev, promptTimings: copy };
      }
      const next = [...prev.promptTimings, ev.timings];
      return {
        ...prev,
        promptTimings:
          next.length > MAX_RETAINED_PROMPT_TIMINGS
            ? next.slice(next.length - MAX_RETAINED_PROMPT_TIMINGS)
            : next,
      };
    }
    case "turn_completed":
      return {
        ...prev,
        timeline: finalizeActiveReasoning(prev.timeline),
        turnStartedAt: null,
      };
    case "status_changed": {
      const finalized = finalizeActiveReasoning(prev.timeline);
      const nextTimeline =
        ev.status === "cancelled"
          ? [
              ...finalized,
              {
                kind: "system" as const,
                id: `sys-${Date.now()}-${finalized.length}`,
                text: "Run cancelled.",
              },
            ]
          : finalized;
      return {
        ...prev,
        status: ev.status,
        turnStartedAt: ev.status === "running" ? prev.turnStartedAt : null,
        timeline: nextTimeline,
        lastError:
          ev.status === "error" && ev.message ? ev.message : prev.lastError,
      };
    }
    default:
      return prev;
  }
}

interface AgentPaneProps {
  repo: string;
  snapshotReady: boolean;
  settingsVersion: number;
  onOpenSettings: () => void;
  subscribeAgentEvents: (listener: (ev: AgentEvent) => void) => () => void;
  onSendPrompt: (opts: {
    sessionId?: string;
    prompt: string;
    model: string;
    reasoningEffort?: string;
    profileId?: string;
    apiKey?: string;
    baseUrl?: string;
  }) => Promise<SessionSnapshot>;
  onStop: (sessionId?: string) => Promise<void>;
  onReset: (sessionId?: string) => Promise<void>;
  onOpenPath?: (file: string, line?: number, endLine?: number) => void;
  resolveSymbol?: (symbol: string) => ResolvedSymbol | null;
}

function collectSessionItemIds(session: SessionViewState): string[] {
  const ids: string[] = [];
  for (const item of session.timeline) {
    ids.push(item.id);
  }
  return ids;
}

function findIdleSessionsToEvict(
  sessionsById: Record<string, SessionViewState>,
  keepId: string | null,
  lastAccessed: Record<string, number>,
): string[] {
  const idle: Array<{ id: string; touched: number }> = [];
  for (const [id, sess] of Object.entries(sessionsById)) {
    if (id === keepId || sess.status === "running" || sess.isDraft) continue;
    idle.push({ id, touched: lastAccessed[id] ?? 0 });
  }
  if (idle.length <= MAX_CACHED_IDLE_SESSIONS) return [];
  idle.sort((a, b) => a.touched - b.touched || a.id.localeCompare(b.id));
  return idle.slice(0, idle.length - MAX_CACHED_IDLE_SESSIONS).map((e) => e.id);
}

function pruneRecordKeys(
  prev: Record<string, boolean>,
  idsToRemove: Set<string>,
): Record<string, boolean> {
  let changed = false;
  for (const id of idsToRemove) {
    if (id in prev) {
      changed = true;
      break;
    }
  }
  if (!changed) return prev;
  const next = { ...prev };
  for (const id of idsToRemove) {
    delete next[id];
  }
  return next;
}

interface TabsState {
  sessionsById: Record<string, SessionViewState>;
  sessionOrder: string[];
  activeSessionId: string | null;
  expandedTools: Record<string, boolean>;
  expandedRuns: Record<string, boolean>;
  lastAccessed: Record<string, number>;
  accessSeq: number;
}

const INITIAL_TABS_STATE: TabsState = {
  sessionsById: {},
  sessionOrder: [],
  activeSessionId: null,
  expandedTools: {},
  expandedRuns: {},
  lastAccessed: {},
  accessSeq: 0,
};

function touchTabsState(state: TabsState, id: string): TabsState {
  const nextSeq = state.accessSeq + 1;
  return {
    ...state,
    accessSeq: nextSeq,
    lastAccessed: { ...state.lastAccessed, [id]: nextSeq },
  };
}

function addDraftTab(state: TabsState, draft: SessionViewState): TabsState {
  return touchTabsState(
    {
      ...state,
      sessionsById: { ...state.sessionsById, [draft.sessionId]: draft },
      sessionOrder: [...state.sessionOrder, draft.sessionId],
      activeSessionId: draft.sessionId,
    },
    draft.sessionId,
  );
}

function ensureDraftTab(
  state: TabsState,
  createDraft: () => SessionViewState,
): TabsState {
  if (state.sessionOrder.length > 0) return state;
  return addDraftTab(state, createDraft());
}

function evictIdleFromTabsState(state: TabsState): TabsState {
  const evictedIds = findIdleSessionsToEvict(
    state.sessionsById,
    state.activeSessionId,
    state.lastAccessed,
  );
  if (evictedIds.length === 0) return state;
  const evictedSet = new Set(evictedIds);
  const evictedItemIds: string[] = [];
  const nextById: Record<string, SessionViewState> = {};
  for (const [id, sess] of Object.entries(state.sessionsById)) {
    if (
      evictedSet.has(id) &&
      id !== state.activeSessionId &&
      sess.status !== "running"
    ) {
      evictedItemIds.push(...collectSessionItemIds(sess));
    } else {
      nextById[id] = sess;
    }
  }
  const nextOrder = state.sessionOrder.filter((id) => !evictedSet.has(id));
  const nextLastAccessed = { ...state.lastAccessed };
  for (const id of evictedIds) {
    delete nextLastAccessed[id];
  }
  const idSet = evictedItemIds.length > 0 ? new Set(evictedItemIds) : null;
  return {
    ...state,
    sessionsById: nextById,
    sessionOrder:
      nextOrder.length === state.sessionOrder.length
        ? state.sessionOrder
        : nextOrder,
    lastAccessed: nextLastAccessed,
    expandedTools: idSet
      ? pruneRecordKeys(state.expandedTools, idSet)
      : state.expandedTools,
    expandedRuns: idSet
      ? pruneRecordKeys(state.expandedRuns, idSet)
      : state.expandedRuns,
  };
}

function removeSessionFromTabsState(
  state: TabsState,
  sessionId: string,
): TabsState {
  const removing = state.sessionsById[sessionId];
  const nextOrder = state.sessionOrder.filter((id) => id !== sessionId);
  let nextById = state.sessionsById;
  if (removing) {
    nextById = { ...state.sessionsById };
    delete nextById[sessionId];
  }
  const nextLastAccessed = { ...state.lastAccessed };
  delete nextLastAccessed[sessionId];
  const itemIds = removing ? collectSessionItemIds(removing) : [];
  const idSet = itemIds.length > 0 ? new Set(itemIds) : null;
  const nextActiveId =
    state.activeSessionId === sessionId
      ? (nextOrder[nextOrder.length - 1] ?? null)
      : state.activeSessionId;
  let nextState: TabsState = {
    ...state,
    sessionsById: nextById,
    sessionOrder: nextOrder,
    activeSessionId: nextActiveId,
    lastAccessed: nextLastAccessed,
    expandedTools: idSet
      ? pruneRecordKeys(state.expandedTools, idSet)
      : state.expandedTools,
    expandedRuns: idSet
      ? pruneRecordKeys(state.expandedRuns, idSet)
      : state.expandedRuns,
  };
  if (nextActiveId && nextActiveId !== state.activeSessionId) {
    nextState = touchTabsState(nextState, nextActiveId);
  }
  return nextState;
}

export const AgentPane: React.FC<AgentPaneProps> = ({
  repo,
  snapshotReady,
  settingsVersion,
  onOpenSettings,
  subscribeAgentEvents,
  onSendPrompt,
  onStop,
  onReset,
  onOpenPath,
  resolveSymbol,
}) => {
  const [initialDraftId] = useState(() => createDraftSessionId());
  const [tabsState, setTabsState] = useState<TabsState>(() =>
    addDraftTab(INITIAL_TABS_STATE, createDraftSessionView(initialDraftId)),
  );
  const {
    sessionsById,
    sessionOrder,
    activeSessionId,
    expandedTools,
    expandedRuns,
  } = tabsState;

  // Dynamic model catalog shared by selectors
  const [models, setModels] = useState<ModelInfo[]>(FALLBACK_MODELS);
  const [modelsLoading, setModelsLoading] = useState(false);
  const [modelsError, setModelsError] = useState<string | null>(null);

  // Persistent model providers
  const [modelProviders, setModelProviders] = useState<ModelProvider[]>([]);
  const [envFallbackAvailable, setEnvFallbackAvailable] = useState(false);

  // Persisted sessions dropdown & deletion confirmation
  const [sessionsOpen, setSessionsOpen] = useState(false);
  const [sessions, setSessions] = useState<SessionListItem[]>([]);
  const [sessionsLoading, setSessionsLoading] = useState(false);
  const [sessionsError, setSessionsError] = useState<string | null>(null);
  const [deletingSessionId, setDeletingSessionId] = useState<string | null>(
    null,
  );
  const [confirmDeleteSessionId, setConfirmDeleteSessionId] = useState<
    string | null
  >(null);
  const [pendingDeleteSession, setPendingDeleteSession] = useState<{
    sessionId: string;
    summary: string;
    isRunning: boolean;
  } | null>(null);
  const [deleteModalError, setDeleteModalError] = useState<string | null>(null);
  const [moreMenuOpen, setMoreMenuOpen] = useState(false);
  const sessionsPickerRef = useRef<HTMLDivElement | null>(null);
  const moreMenuRef = useRef<HTMLDivElement | null>(null);

  const activeModelProvider = useMemo(
    () => modelProviders.find((p) => p.is_active) ?? null,
    [modelProviders],
  );
  const hasModelProvider = Boolean(activeModelProvider) || envFallbackAvailable;

  const applyDraftDefaults = useCallback(
    (defaultModel?: string | null, defaultReasoningEffort?: string | null) => {
      if (!defaultModel && !defaultReasoningEffort) return;
      setTabsState((prev) => {
        let changed = false;
        const nextById = { ...prev.sessionsById };
        for (const [id, sess] of Object.entries(prev.sessionsById)) {
          if (!sess.isDraft) continue;
          const nextModel = sess.model || defaultModel || "";
          const nextReasoning =
            sess.reasoningEffort || defaultReasoningEffort || "";
          if (
            nextModel !== sess.model ||
            nextReasoning !== sess.reasoningEffort
          ) {
            nextById[id] = {
              ...sess,
              model: nextModel,
              reasoningEffort: nextReasoning,
            };
            changed = true;
          }
        }
        return changed ? { ...prev, sessionsById: nextById } : prev;
      });
    },
    [],
  );

  const [prompt, setPrompt] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [liveTurnMs, setLiveTurnMs] = useState(0);

  const liveEventSessionIdsRef = useRef<Set<string>>(new Set());

  const closeSessionsPopover = useCallback(() => {
    setSessionsOpen(false);
    setConfirmDeleteSessionId(null);
  }, []);

  const selectActiveSession = useCallback((nextId: string | null) => {
    setMoreMenuOpen(false);
    setTabsState((prev) => {
      let next: TabsState = { ...prev, activeSessionId: nextId };
      if (nextId) {
        next = touchTabsState(next, nextId);
      }
      return evictIdleFromTabsState(next);
    });
  }, []);

  const toggleExpandedTool = (id: string) => {
    setTabsState((prev) => ({
      ...prev,
      expandedTools: {
        ...prev.expandedTools,
        [id]: !prev.expandedTools[id],
      },
    }));
  };

  const toggleExpandedRun = (id: string) => {
    setTabsState((prev) => ({
      ...prev,
      expandedRuns: {
        ...prev.expandedRuns,
        [id]: !prev.expandedRuns[id],
      },
    }));
  };

  const activeSession = activeSessionId
    ? (sessionsById[activeSessionId] ?? null)
    : null;
  const status: AgentStatus = activeSession ? activeSession.status : "idle";
  const model = activeSession ? activeSession.model : "";
  const hasSelectedModel = model.trim().length > 0;
  const reasoningEffort = activeSession ? activeSession.reasoningEffort : "";
  const usage = activeSession ? activeSession.usage : EMPTY_USAGE;
  const lastError = activeSession ? activeSession.lastError : null;
  const timeline = activeSession ? activeSession.timeline : [];
  const promptTimings = activeSession ? activeSession.promptTimings : [];
  const isRunning = status === "running";

  const runningCount = useMemo(
    () =>
      Object.values(sessionsById).filter((s) => s.status === "running").length,
    [sessionsById],
  );

  const setModel = (next: string) => {
    if (!activeSessionId) return;
    setTabsState((prev) => {
      const existing = prev.sessionsById[activeSessionId];
      if (!existing) return prev;
      return {
        ...prev,
        sessionsById: {
          ...prev.sessionsById,
          [activeSessionId]: { ...existing, model: next },
        },
      };
    });
  };

  const setReasoningEffort = (next: string) => {
    if (!activeSessionId) return;
    setTabsState((prev) => {
      const existing = prev.sessionsById[activeSessionId];
      if (!existing) return prev;
      return {
        ...prev,
        sessionsById: {
          ...prev.sessionsById,
          [activeSessionId]: { ...existing, reasoningEffort: next },
        },
      };
    });
  };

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

  // Load saved live sessions, model providers, and model catalog on mount
  useEffect(() => {
    let cancelled = false;
    (async () => {
      try {
        const state = await fetchAgentStates();
        if (!cancelled && state.sessions.length > 0) {
          const initialViews: Record<string, SessionViewState> = {};
          const ids: string[] = [];
          for (const snap of state.sessions) {
            if (!liveEventSessionIdsRef.current.has(snap.session_id)) {
              initialViews[snap.session_id] = snapshotToView(snap);
            }
            ids.push(snap.session_id);
          }
          setTabsState((prev) => {
            const dropInitialDraft = Boolean(
              prev.sessionsById[initialDraftId]?.isDraft,
            );
            const nextById: Record<string, SessionViewState> = {
              ...initialViews,
              ...prev.sessionsById,
            };
            const mergedOrder: string[] = [];
            for (const id of prev.sessionOrder) {
              if (dropInitialDraft && id === initialDraftId) continue;
              if (!mergedOrder.includes(id)) mergedOrder.push(id);
            }
            if (dropInitialDraft) {
              delete nextById[initialDraftId];
            }
            for (const id of ids) {
              if (!mergedOrder.includes(id)) mergedOrder.push(id);
            }
            let nextActiveId = prev.activeSessionId;
            if (
              !nextActiveId ||
              (dropInitialDraft && nextActiveId === initialDraftId)
            ) {
              nextActiveId = ids[0] ?? mergedOrder[0] ?? null;
            }
            const nextLastAccessed = dropInitialDraft
              ? { ...prev.lastAccessed }
              : prev.lastAccessed;
            if (dropInitialDraft) {
              delete nextLastAccessed[initialDraftId];
            }
            let next: TabsState = {
              ...prev,
              sessionsById: nextById,
              sessionOrder: mergedOrder,
              activeSessionId: nextActiveId,
              lastAccessed: nextLastAccessed,
            };
            if (nextActiveId && nextActiveId !== prev.activeSessionId) {
              next = touchTabsState(next, nextActiveId);
            }
            return evictIdleFromTabsState(next);
          });
        }
      } catch {
        // Ignore if server has no active agent sessions.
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
        await loadModels(undefined, false);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [initialDraftId, loadModels, applyDraftDefaults]);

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

  // Close sessions dropdown on outside click or Escape
  useEffect(() => {
    if (!sessionsOpen) return;
    const onMouseDown = (e: MouseEvent) => {
      if (
        sessionsPickerRef.current &&
        !sessionsPickerRef.current.contains(e.target as Node)
      ) {
        closeSessionsPopover();
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") closeSessionsPopover();
    };
    document.addEventListener("mousedown", onMouseDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onMouseDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [sessionsOpen, closeSessionsPopover]);

  // Close active session overflow menu on outside click or Escape
  useEffect(() => {
    if (!moreMenuOpen) return;
    const onMouseDown = (e: MouseEvent) => {
      if (
        moreMenuRef.current &&
        !moreMenuRef.current.contains(e.target as Node)
      ) {
        setMoreMenuOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setMoreMenuOpen(false);
    };
    document.addEventListener("mousedown", onMouseDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onMouseDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [moreMenuOpen]);

  // Subscribe to SSE agent events and route each event strictly by ev.session_id
  useEffect(() => {
    return subscribeAgentEvents((ev) => {
      const sid = ev.session_id;
      if (!sid) return;
      liveEventSessionIdsRef.current.add(sid);

      setTabsState((prev) => {
        const isNew = !prev.sessionsById[sid];
        const base = prev.sessionsById[sid] ?? createEmptySessionView(sid);
        const updated = applyEventToSession(base, ev);
        const nextOrder = prev.sessionOrder.includes(sid)
          ? prev.sessionOrder
          : [...prev.sessionOrder, sid];
        const next = touchTabsState(
          {
            ...prev,
            sessionsById: { ...prev.sessionsById, [sid]: updated },
            sessionOrder: nextOrder,
          },
          sid,
        );
        const becameIdle =
          ev.type === "status_changed" && ev.status !== "running";
        return isNew || becameIdle ? evictIdleFromTabsState(next) : next;
      });
    });
  }, [subscribeAgentEvents]);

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
            onClick={() => toggleExpandedTool(item.id)}
          >
            <span className={styles.toolTitle}>
              <Chevron open={isExpanded} />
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
    const cardCls = [styles.toolCard, item.isError ? styles.toolCardError : ""]
      .filter(Boolean)
      .join(" ");
    const toolPath = extractToolFilePath(item.arguments);
    const argPreview = formatArgPreview(item.arguments);
    return (
      <div key={item.id} className={cardCls}>
        <div className={styles.toolHeader}>
          <button
            type="button"
            className={styles.toolTitle}
            onClick={() => toggleExpandedTool(item.id)}
            title={isExpanded ? "Collapse tool call" : "Expand tool call"}
          >
            <Chevron open={isExpanded} />
            <span className={styles.toolName}>{item.name}</span>
          </button>
          {toolPath && onOpenPath ? (
            <button
              type="button"
              className={styles.toolPathLink}
              onClick={() => onOpenPath(toolPath)}
              title={`Open ${toolPath} in Code`}
            >
              {argPreview}
            </button>
          ) : (
            <span className={styles.toolArgPreview}>{argPreview}</span>
          )}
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
        </div>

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

  const contextTokens = usage.context_tokens;
  const contextRemainingPct = Math.max(
    0,
    Math.min(100, Math.round((1 - contextTokens / contextLength) * 100)),
  );

  const totalWorkingMs = useMemo(() => {
    let sum = 0;
    for (const pt of promptTimings) {
      for (const t of pt.turns) sum += t.completed_ms;
    }
    return sum;
  }, [promptTimings]);

  const activeTurnStartedAt = activeSession?.turnStartedAt ?? null;
  const workingMs =
    totalWorkingMs +
    (isRunning && activeTurnStartedAt !== null ? liveTurnMs : 0);
  const workingTimeLabel = `${Math.floor(workingMs / 60000)}m ${String(
    Math.floor((workingMs % 60000) / 1000),
  ).padStart(2, "0")}s`;

  useEffect(() => {
    if (!isRunning || activeTurnStartedAt === null) {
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

  const handleNewSession = () => {
    setMoreMenuOpen(false);
    const draft = createDraftSessionView(
      createDraftSessionId(),
      activeModelProvider?.default_model || model,
      activeModelProvider?.default_reasoning_effort || reasoningEffort,
    );
    setTabsState((prev) => evictIdleFromTabsState(addDraftTab(prev, draft)));
    setPrompt("");
  };

  const closeSessionTab = async (sessionId: string) => {
    const closing = sessionsById[sessionId];
    if (!closing?.isDraft) {
      if (closing?.status === "running") {
        try {
          await onStop(sessionId);
        } catch {
          // Proceed with closing tab view.
        }
      }
      try {
        await onReset(sessionId);
      } catch {
        // Ignore if session wasn't in server memory.
      }
    }
    liveEventSessionIdsRef.current.delete(sessionId);
    setMoreMenuOpen(false);
    const fallbackDraftId = createDraftSessionId();
    const fallbackModel = activeModelProvider?.default_model || model;
    const fallbackReasoning =
      activeModelProvider?.default_reasoning_effort || reasoningEffort;
    setTabsState((prev) =>
      ensureDraftTab(removeSessionFromTabsState(prev, sessionId), () =>
        createDraftSessionView(
          fallbackDraftId,
          fallbackModel,
          fallbackReasoning,
        ),
      ),
    );
  };

  const handleCloseTab = async (e: React.MouseEvent, sessionId: string) => {
    e.stopPropagation();
    await closeSessionTab(sessionId);
  };

  const handleSubmit = async (e?: React.SubmitEvent) => {
    e?.preventDefault();
    const trimmed = prompt.trim();
    if (
      !trimmed ||
      submitting ||
      isRunning ||
      !hasModelProvider ||
      !hasSelectedModel
    ) {
      return;
    }

    const sourceSessionId = activeSessionId;
    const submittedFromDraft = Boolean(activeSession?.isDraft);
    const draftSessionId = activeSession?.isDraft
      ? activeSession.sessionId
      : undefined;
    const targetSessionId =
      activeSession && !activeSession.isDraft
        ? activeSession.sessionId
        : undefined;
    const isNewSession = !targetSessionId;
    const chosenModel = model.trim();
    const userMsgId = `usr-${Date.now()}`;

    setSubmitting(true);
    setPrompt("");

    if (sourceSessionId) {
      setTabsState((prev) => {
        const existing =
          prev.sessionsById[sourceSessionId] ??
          createEmptySessionView(sourceSessionId, chosenModel);
        return {
          ...prev,
          sessionsById: {
            ...prev.sessionsById,
            [sourceSessionId]: {
              ...existing,
              model: existing.model || chosenModel,
              lastError: null,
              status:
                existing.isDraft && existing.status === "error"
                  ? "idle"
                  : existing.status,
              turnStartedAt: null,
              timeline: [
                ...finalizeActiveReasoning(existing.timeline),
                { kind: "user", id: userMsgId, text: trimmed },
              ],
            },
          },
        };
      });
    }

    try {
      const snap = await onSendPrompt({
        sessionId: targetSessionId,
        prompt: trimmed,
        model: chosenModel,
        reasoningEffort: effectiveReasoningEffort || undefined,
        profileId: activeModelProvider?.id,
      });
      const sid = snap.session_id;
      if (submittedFromDraft) {
        setMoreMenuOpen(false);
      }
      setTabsState((prev) => {
        const existing = prev.sessionsById[sid];
        let nextSession: SessionViewState;
        if (!existing) {
          nextSession = {
            ...snapshotToView(snap),
            timeline: [
              ...snapshotToTimeline(snap.messages),
              { kind: "user", id: userMsgId, text: trimmed },
            ],
          };
        } else {
          // Preserve live events that may have already arrived via SSE; ensure the
          // optimistic user message is present at the start for a newly created session.
          const hasThisUserMsg = existing.timeline.some(
            (item) =>
              item.id === userMsgId ||
              (item.kind === "user" && item.text === trimmed),
          );
          nextSession = {
            ...existing,
            model: snap.model || existing.model,
            reasoningEffort: snap.reasoning_effort ?? existing.reasoningEffort,
            summary: existing.summary ?? snap.summary ?? null,
            status: existing.status === "idle" ? snap.status : existing.status,
            isDraft: false,
            timeline:
              isNewSession && !hasThisUserMsg
                ? [
                    { kind: "user", id: userMsgId, text: trimmed },
                    ...existing.timeline,
                  ]
                : existing.timeline,
          };
        }

        const nextById = { ...prev.sessionsById };
        let baseOrder = prev.sessionOrder;
        if (draftSessionId) {
          delete nextById[draftSessionId];
          baseOrder = baseOrder.filter((id) => id !== draftSessionId);
        }
        nextById[sid] = nextSession;

        let nextOrder: string[];
        if (draftSessionId) {
          const draftIndex = prev.sessionOrder.indexOf(draftSessionId);
          const withoutSid = baseOrder.filter((id) => id !== sid);
          if (draftIndex >= 0) {
            const insertAt = Math.min(draftIndex, withoutSid.length);
            nextOrder = [
              ...withoutSid.slice(0, insertAt),
              sid,
              ...withoutSid.slice(insertAt),
            ];
          } else {
            nextOrder = [...withoutSid, sid];
          }
        } else {
          nextOrder = baseOrder.includes(sid) ? baseOrder : [...baseOrder, sid];
        }

        const activateNewSession =
          isNewSession &&
          (prev.activeSessionId === draftSessionId || !prev.activeSessionId);
        const nextActiveId = activateNewSession ? sid : prev.activeSessionId;
        let next: TabsState = {
          ...prev,
          sessionsById: nextById,
          sessionOrder: nextOrder,
          activeSessionId: nextActiveId,
        };
        if (activateNewSession) {
          next = touchTabsState(next, sid);
        }
        return evictIdleFromTabsState(next);
      });
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      const failedSessionId = draftSessionId ?? targetSessionId;
      if (failedSessionId) {
        setTabsState((prev) => {
          const existing = prev.sessionsById[failedSessionId];
          if (!existing) return prev;
          return {
            ...prev,
            sessionsById: {
              ...prev.sessionsById,
              [failedSessionId]: {
                ...existing,
                lastError: msg,
                status: existing.status === "running" ? "running" : "error",
              },
            },
          };
        });
      }
    } finally {
      setSubmitting(false);
    }
  };

  const handleToggleSessions = async () => {
    if (sessionsOpen) {
      closeSessionsPopover();
      return;
    }
    setSessionsOpen(true);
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
  };

  const handleSelectSession = async (sessionId: string) => {
    closeSessionsPopover();
    // If already live in memory, switch straight to it without clobbering live SSE state.
    if (sessionsById[sessionId]) {
      setMoreMenuOpen(false);
      setTabsState((prev) => {
        const nextOrder = prev.sessionOrder.includes(sessionId)
          ? prev.sessionOrder
          : [...prev.sessionOrder, sessionId];
        return evictIdleFromTabsState(
          touchTabsState(
            { ...prev, sessionOrder: nextOrder, activeSessionId: sessionId },
            sessionId,
          ),
        );
      });
      return;
    }
    try {
      const snap = await loadAgentSession(sessionId);
      setMoreMenuOpen(false);
      setTabsState((prev) => {
        const sid = snap.session_id;
        const keepLive =
          prev.sessionsById[sid] && liveEventSessionIdsRef.current.has(sid);
        const nextById = keepLive
          ? prev.sessionsById
          : { ...prev.sessionsById, [sid]: snapshotToView(snap) };
        const nextOrder = prev.sessionOrder.includes(sid)
          ? prev.sessionOrder
          : [...prev.sessionOrder, sid];
        return evictIdleFromTabsState(
          touchTabsState(
            {
              ...prev,
              sessionsById: nextById,
              sessionOrder: nextOrder,
              activeSessionId: sid,
            },
            sid,
          ),
        );
      });
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setTabsState((prev) => {
        const activeId = prev.activeSessionId;
        const existing = activeId ? prev.sessionsById[activeId] : null;
        if (!activeId || !existing) return prev;
        return {
          ...prev,
          sessionsById: {
            ...prev.sessionsById,
            [activeId]: { ...existing, lastError: msg },
          },
        };
      });
    }
  };

  const performDeleteSession = async (
    sessionId: string,
    source: "popover" | "modal",
  ) => {
    if (deletingSessionId) return;
    setDeletingSessionId(sessionId);
    if (source === "popover") {
      setSessionsError(null);
    } else {
      setDeleteModalError(null);
    }
    try {
      await deleteAgentSession(sessionId);
      liveEventSessionIdsRef.current.delete(sessionId);
      setMoreMenuOpen(false);
      setSessions((prev) => prev.filter((s) => s.session_id !== sessionId));
      const fallbackDraftId = createDraftSessionId();
      const fallbackModel = activeModelProvider?.default_model || "";
      const fallbackReasoning =
        activeModelProvider?.default_reasoning_effort || "";
      setTabsState((prev) =>
        ensureDraftTab(removeSessionFromTabsState(prev, sessionId), () =>
          createDraftSessionView(
            fallbackDraftId,
            fallbackModel,
            fallbackReasoning,
          ),
        ),
      );
      setConfirmDeleteSessionId((prev) => (prev === sessionId ? null : prev));
      if (source === "modal") {
        setPendingDeleteSession(null);
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (source === "popover") {
        setSessionsError(msg);
      } else {
        setDeleteModalError(msg);
      }
    } finally {
      setDeletingSessionId(null);
    }
  };

  const handleRequestDeleteFromPopover = (
    e: React.MouseEvent,
    sessionId: string,
    summary: string,
    isRunningSession: boolean,
  ) => {
    e.stopPropagation();
    if (isRunningSession) {
      closeSessionsPopover();
      setDeleteModalError(null);
      setPendingDeleteSession({ sessionId, summary, isRunning: true });
      return;
    }
    setConfirmDeleteSessionId(sessionId);
  };

  const handleRequestDeleteActive = () => {
    if (!activeSession || activeSession.isDraft) return;
    setMoreMenuOpen(false);
    setDeleteModalError(null);
    setPendingDeleteSession({
      sessionId: activeSession.sessionId,
      summary: activeSession.summary || "Untitled session",
      isRunning: activeSession.status === "running",
    });
  };

  const openTabs = sessionOrder
    .map((id) => sessionsById[id])
    .filter((s): s is SessionViewState => Boolean(s));

  return (
    <aside className={styles.pane} aria-label="Agent Session">
      <div className={styles.sessionBar}>
        <div className={styles.sessionTabs}>
          <div
            className={styles.sessionTabsList}
            role="tablist"
            aria-label="Open agent sessions"
          >
            {openTabs.map((sess) => {
              const isActive = sess.sessionId === activeSessionId;
              const label = sess.summary || "New session";
              return (
                <div
                  key={sess.sessionId}
                  className={`${styles.sessionTab} ${isActive ? styles.sessionTabActive : ""}`}
                >
                  <button
                    type="button"
                    role="tab"
                    aria-selected={isActive}
                    className={styles.sessionTabBtn}
                    onClick={() => selectActiveSession(sess.sessionId)}
                    title={`${label} (${sess.status})`}
                  >
                    <span className={styles.sessionTabTitle}>{label}</span>
                  </button>
                  <button
                    type="button"
                    className={styles.sessionTabClose}
                    onClick={(e) => void handleCloseTab(e, sess.sessionId)}
                    aria-label={`Close session ${label}`}
                    title={
                      sess.status === "running"
                        ? "Stop and close tab"
                        : "Close tab"
                    }
                  >
                    <X size={ICON_SIZE.md} aria-hidden="true" />
                  </button>
                </div>
              );
            })}
          </div>

          <button
            type="button"
            className={styles.newTabBtn}
            onClick={handleNewSession}
            title="New session"
            aria-label="New session"
          >
            <Plus size={ICON_SIZE.md} aria-hidden="true" />
          </button>
        </div>

        <div className={styles.sessionBarActions}>
          <div className={styles.sessionsPickerWrap} ref={sessionsPickerRef}>
            <button
              type="button"
              className={`${styles.iconBtn} ${sessionsOpen ? styles.iconBtnActive : ""}`}
              onClick={() => void handleToggleSessions()}
              title={
                runningCount > 0
                  ? `${runningCount} running\nBrowse sessions for this repository`
                  : "Browse prior sessions for this repository"
              }
            >
              Sessions <Chevron />
            </button>

            {sessionsOpen && (
              <Popover
                placement="bottom-end"
                className={styles.sessionsPopover}
              >
                <div className={styles.sessionsPopoverHeader}>
                  <span>Sessions</span>
                </div>
                {sessionsLoading ? (
                  <EmptyState compact>Loading sessions…</EmptyState>
                ) : sessionsError ? (
                  <ErrorBanner tone="warning" variant="strip">
                    {sessionsError}
                  </ErrorBanner>
                ) : sessions.length === 0 ? (
                  <EmptyState compact>
                    No prior sessions for this repository yet.
                  </EmptyState>
                ) : (
                  <div className={styles.sessionsList}>
                    {sessions.map((s) => {
                      const isDeleting = deletingSessionId === s.session_id;
                      const isConfirming =
                        confirmDeleteSessionId === s.session_id;
                      const live = sessionsById[s.session_id];
                      const displayStatus = live ? live.status : s.status;
                      const summary =
                        live?.summary || s.summary || "Untitled session";
                      if (isConfirming) {
                        return (
                          <div
                            key={s.session_id}
                            className={`${styles.sessionOption} ${styles.sessionConfirmRow}`}
                          >
                            <span
                              className={styles.sessionConfirmText}
                              title={summary}
                            >
                              Delete &ldquo;{summary}&rdquo;?
                            </span>
                            <div className={styles.sessionConfirmActions}>
                              <Button
                                size="xs"
                                disabled={isDeleting}
                                onClick={() => setConfirmDeleteSessionId(null)}
                              >
                                Cancel
                              </Button>
                              <Button
                                size="xs"
                                variant="danger"
                                disabled={isDeleting}
                                onClick={() =>
                                  void performDeleteSession(
                                    s.session_id,
                                    "popover",
                                  )
                                }
                              >
                                {isDeleting ? "Deleting…" : "Delete"}
                              </Button>
                            </div>
                          </div>
                        );
                      }
                      return (
                        <div
                          key={s.session_id}
                          className={styles.sessionOption}
                        >
                          <button
                            type="button"
                            className={styles.sessionSelectBtn}
                            onClick={() =>
                              void handleSelectSession(s.session_id)
                            }
                          >
                            <div className={styles.sessionOptionTitle}>
                              {summary}
                            </div>
                            <div className={styles.sessionOptionMeta}>
                              <span>{s.model}</span>
                              <span className={styles.sessionOptionMetaDetails}>
                                {displayStatus === "running" && (
                                  <span>running</span>
                                )}
                                <span>
                                  {s.turn} {s.turn === 1 ? "turn" : "turns"}
                                </span>
                                <span>{formatRelativeTime(s.updated_at)}</span>
                              </span>
                            </div>
                          </button>
                          <button
                            type="button"
                            className={styles.sessionDeleteBtn}
                            disabled={isDeleting}
                            onClick={(e) =>
                              handleRequestDeleteFromPopover(
                                e,
                                s.session_id,
                                summary,
                                displayStatus === "running",
                              )
                            }
                            aria-label={`Delete session ${summary}`}
                            title={
                              displayStatus === "running"
                                ? "Stop and permanently delete running session"
                                : "Permanently delete saved session"
                            }
                          >
                            <Trash2 size={ICON_SIZE.md} aria-hidden="true" />
                          </button>
                        </div>
                      );
                    })}
                  </div>
                )}
              </Popover>
            )}
          </div>
        </div>
      </div>

      <div className={styles.statusBar}>
        <span
          className={styles.contextLabel}
          title={`${contextTokens.toLocaleString()} of ${contextLength.toLocaleString()} tokens in current context`}
        >
          {contextRemainingPct}% Context Remaining
        </span>
        <span
          className={styles.costValue}
          title="Total session cost (AI + web search)"
        >
          ${usage.cost_usd.toFixed(4)}
        </span>
        <span
          className={styles.timeValue}
          title="Total working time across the session"
        >
          {workingTimeLabel}
        </span>

        {activeSession && !activeSession.isDraft && (
          <div className={styles.moreMenuWrap} ref={moreMenuRef}>
            <button
              type="button"
              className={`${styles.moreMenuBtn} ${moreMenuOpen ? styles.iconBtnActive : ""}`}
              onClick={() => setMoreMenuOpen((v) => !v)}
              aria-label="Session actions"
              aria-expanded={moreMenuOpen}
              title="Session actions"
            >
              <Ellipsis size={ICON_SIZE.md} aria-hidden="true" />
            </button>
            {moreMenuOpen && (
              <Popover placement="bottom-end" className={styles.morePopover}>
                <button
                  type="button"
                  className={styles.moreMenuItem}
                  onClick={() => {
                    setMoreMenuOpen(false);
                    void closeSessionTab(activeSession.sessionId);
                  }}
                >
                  <span className={styles.moreMenuIcon} aria-hidden="true">
                    <X size={ICON_SIZE.md} />
                  </span>
                  <span>{isRunning ? "Stop & close tab" : "Close tab"}</span>
                </button>
                <button
                  type="button"
                  className={`${styles.moreMenuItem} ${styles.moreMenuItemDanger}`}
                  onClick={handleRequestDeleteActive}
                >
                  <span className={styles.moreMenuIcon} aria-hidden="true">
                    <Trash2 size={ICON_SIZE.md} />
                  </span>
                  <span>Delete session…</span>
                </button>
              </Popover>
            )}
          </div>
        )}
      </div>

      <div className={styles.timeline}>
        {timeline.length === 0 && !lastError && (
          <EmptyState fill={false} className={styles.emptyState}>
            Ask the AI agent to implement, brainstorm, or research.
          </EmptyState>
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
                  onClick={() => toggleExpandedRun(segment.id)}
                  aria-expanded={runExpanded}
                >
                  <Chevron open={runExpanded} />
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
                <Markdown
                  streaming={isStreamingMsg}
                  onOpenPath={onOpenPath}
                  resolveSymbol={resolveSymbol}
                >
                  {item.text}
                </Markdown>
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

        {lastError && <ErrorBanner>{lastError}</ErrorBanner>}
      </div>

      <form className={styles.composer} onSubmit={handleSubmit}>
        {!hasModelProvider && (
          <div className={styles.authStatusNote}>
            No Model Provider configured.{" "}
            <Button variant="link" onClick={onOpenSettings}>
              Open Settings
            </Button>{" "}
            to add one.
          </div>
        )}

        <Textarea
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
                : !hasSelectedModel
                  ? "Select a model to start…"
                  : isRunning
                    ? "Agent is running…"
                    : "Describe a task…"
          }
          disabled={
            !snapshotReady ||
            !hasModelProvider ||
            !hasSelectedModel ||
            isRunning ||
            submitting
          }
        />

        <div className={styles.composerFooter}>
          <div className={styles.composerPickers}>
            <ModelSelect
              scenario="chat"
              value={model}
              onChange={(next) => setModel(next)}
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
            </Select>
          </div>

          <div className={styles.composerActions}>
            {isRunning && activeSessionId ? (
              <Button
                variant="danger"
                disabled={!snapshotReady}
                onClick={() => void onStop(activeSessionId)}
              >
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
                  submitting ||
                  !prompt.trim()
                }
              >
                {submitting ? "Sending…" : "Send"}
              </Button>
            )}
          </div>
        </div>
      </form>

      {pendingDeleteSession && (
        <Modal
          aria-label="Delete session"
          onClose={() => {
            if (!deletingSessionId) {
              setPendingDeleteSession(null);
              setDeleteModalError(null);
            }
          }}
          header={
            <h3 className={styles.modalTitle}>
              {pendingDeleteSession.isRunning
                ? "Stop and delete running session?"
                : "Delete session permanently?"}
            </h3>
          }
          actions={
            <>
              <Button
                disabled={Boolean(deletingSessionId)}
                onClick={() => {
                  setPendingDeleteSession(null);
                  setDeleteModalError(null);
                }}
              >
                Cancel
              </Button>
              <Button
                variant="danger"
                disabled={Boolean(deletingSessionId)}
                onClick={() =>
                  void performDeleteSession(
                    pendingDeleteSession.sessionId,
                    "modal",
                  )
                }
              >
                {deletingSessionId === pendingDeleteSession.sessionId
                  ? "Deleting…"
                  : pendingDeleteSession.isRunning
                    ? "Stop & delete"
                    : "Delete session"}
              </Button>
            </>
          }
        >
          <p className={styles.modalBody}>
            {pendingDeleteSession.isRunning ? (
              <>
                <strong>&ldquo;{pendingDeleteSession.summary}&rdquo;</strong> is
                currently running. Deleting it will stop the active turn and
                permanently remove its saved history.
              </>
            ) : (
              <>
                Permanently delete{" "}
                <strong>&ldquo;{pendingDeleteSession.summary}&rdquo;</strong>{" "}
                and its saved history? This cannot be undone.
              </>
            )}
          </p>
          {deleteModalError && (
            <ErrorBanner tone="warning" variant="strip">
              {deleteModalError}
            </ErrorBanner>
          )}
        </Modal>
      )}
    </aside>
  );
};

function extractToolFilePath(raw: string): string | null {
  try {
    const obj = JSON.parse(raw) as Record<string, unknown>;
    const candidate =
      typeof obj.path === "string"
        ? obj.path
        : typeof obj.file === "string"
          ? obj.file
          : null;
    if (!candidate) return null;
    const trimmed = candidate.trim();
    if (!trimmed || trimmed.endsWith("/") || /^[a-z]+:\/\//i.test(trimmed)) {
      return null;
    }
    return trimmed;
  } catch {
    return null;
  }
}

function formatArgPreview(raw: string): string {
  try {
    const obj = JSON.parse(raw) as Record<string, unknown>;
    const first =
      obj.path ??
      obj.file ??
      obj.name ??
      obj.symbol ??
      obj.pattern ??
      obj.command ??
      obj.package;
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
