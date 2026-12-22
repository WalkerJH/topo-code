import { Check, Loader2, Plus, RotateCcw, Trash2 } from "lucide-react";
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
  type ScopeReceipt,
  type SessionListItem,
  type SessionSnapshot,
  setAgentSessionResolved,
  type TokenUsage,
} from "../../client";
import { Markdown, type ResolvedSymbol } from "../../Markdown";
import { Button } from "../../primitives/Button";
import { Chevron } from "../../primitives/Chevron";
import { EmptyState } from "../../primitives/EmptyState";
import { ErrorBanner } from "../../primitives/ErrorBanner";
import { Modal } from "../../primitives/Modal";
import { ModelSelect } from "../../primitives/ModelSelect";
import { Select } from "../../primitives/Select";
import { Textarea } from "../../primitives/Textarea";
import { ICON_SIZE } from "../../tokens";
import styles from "./AgentPane.module.css";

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
  surface: string | null;
  file: string | null;
  lineStart: number | null;
  lineEnd: number | null;
  symbol: string | null;
  resolvedAt: number | null;
  scopeReceipt: ScopeReceipt | null;
}

interface TaskAnchorFields {
  surface?: string | null;
  file?: string | null;
  line_start?: number | null;
  line_end?: number | null;
  symbol?: string | null;
}

type TaskMode = "open" | "resolved";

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
          const isError = rawOutput.trimStart().startsWith("Error:");
          items[existingIdx] = {
            ...existing,
            output: rawOutput,
            isError,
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
    surface: snap.surface ?? null,
    file: snap.file ?? null,
    lineStart: snap.line_start ?? null,
    lineEnd: snap.line_end ?? null,
    symbol: snap.symbol ?? null,
    resolvedAt: snap.resolved_at ?? null,
    scopeReceipt: snap.scope_receipt ?? null,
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
    surface: null,
    file: null,
    lineStart: null,
    lineEnd: null,
    symbol: null,
    resolvedAt: null,
    scopeReceipt: null,
  };
}

function listItemFromSnapshot(
  snap: SessionSnapshot,
  repo: string,
): SessionListItem {
  const now = Date.now();
  return {
    session_id: snap.session_id,
    summary: snap.summary?.trim() || "Untitled task",
    repo,
    model: snap.model,
    status: snap.status,
    turn: snap.turn,
    usage: snap.usage,
    created_at: now,
    updated_at: now,
    surface: snap.surface ?? null,
    file: snap.file ?? null,
    line_start: snap.line_start ?? null,
    line_end: snap.line_end ?? null,
    symbol: snap.symbol ?? null,
    resolved_at: snap.resolved_at ?? null,
  };
}

function applySnapshotToList(
  item: SessionListItem,
  snap: SessionSnapshot,
): SessionListItem {
  return {
    ...item,
    summary: snap.summary?.trim() || item.summary || "Untitled task",
    model: snap.model || item.model,
    status: snap.status,
    turn: snap.turn,
    usage: snap.usage,
    surface: snap.surface ?? null,
    file: snap.file ?? null,
    line_start: snap.line_start ?? null,
    line_end: snap.line_end ?? null,
    symbol: snap.symbol ?? null,
    resolved_at: snap.resolved_at ?? null,
    updated_at: Date.now(),
  };
}

function createPlaceholderListItem(
  sessionId: string,
  repo: string,
): SessionListItem {
  const now = Date.now();
  return {
    session_id: sessionId,
    summary: "New task",
    repo,
    model: "",
    status: "running",
    turn: 0,
    usage: { ...EMPTY_USAGE },
    created_at: now,
    updated_at: now,
    surface: null,
    file: null,
    line_start: null,
    line_end: null,
    symbol: null,
    resolved_at: null,
  };
}

function mergeSnapshotMetadata(
  current: SessionViewState,
  snap: SessionSnapshot,
): SessionViewState {
  const next = snapshotToView(snap);
  return {
    ...current,
    status: current.status === "running" ? current.status : next.status,
    model: next.model || current.model,
    reasoningEffort: next.reasoningEffort || current.reasoningEffort,
    summary: current.summary ?? next.summary,
    usage: next.usage,
    lastError: next.lastError ?? current.lastError,
    promptTimings:
      next.promptTimings.length > 0
        ? next.promptTimings
        : current.promptTimings,
    timeline: current.timeline.length > 0 ? current.timeline : next.timeline,
    surface: next.surface,
    file: next.file,
    lineStart: next.lineStart,
    lineEnd: next.lineEnd,
    symbol: next.symbol,
    resolvedAt: next.resolvedAt,
    scopeReceipt: next.scopeReceipt,
  };
}

function isTerminalStatus(status: AgentStatus): boolean {
  return status === "completed" || status === "cancelled" || status === "error";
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
      return {
        ...prev,
        promptTimings: [...prev.promptTimings, ev.timings],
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

function buildSegments(timeline: TimelineItem[]): TimelineSegment[] {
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
  onReset?: (sessionId?: string) => Promise<void>;
  onOpenPath?: (file: string, line?: number, endLine?: number) => void;
  resolveSymbol?: (symbol: string) => ResolvedSymbol | null;
}

function hasTaskAnchor(item: TaskAnchorFields): boolean {
  return Boolean(
    item.surface ||
      item.file ||
      item.symbol ||
      item.line_start != null ||
      item.line_end != null,
  );
}

function formatTaskAnchor(item: TaskAnchorFields): string {
  const file = item.file?.trim();
  if (file) {
    const base = file.split(/[\\/]/).pop() || file;
    if (item.line_start != null) {
      const end =
        item.line_end != null && item.line_end !== item.line_start
          ? `-${item.line_end}`
          : "";
      return `${base}:${item.line_start}${end}`;
    }
    return base;
  }
  if (item.symbol?.trim()) return item.symbol.trim();
  if (item.surface?.trim()) return item.surface.trim();
  return "";
}

function formatScopeReceipt(receipt: ScopeReceipt): string {
  const fileLabel = `${receipt.files} ${receipt.files === 1 ? "file" : "files"}`;
  return `Edited ${fileLabel} · +${receipt.additions} −${receipt.deletions}`;
}

export const AgentPane: React.FC<AgentPaneProps> = ({
  repo,
  snapshotReady,
  settingsVersion,
  onOpenSettings,
  subscribeAgentEvents,
  onSendPrompt,
  onStop,
  onOpenPath,
  resolveSymbol,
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
  const [peekSessionId, setPeekSessionId] = useState<string | null>(null);
  const [loadingSessionId, setLoadingSessionId] = useState<string | null>(null);
  const [expandedTools, setExpandedTools] = useState<Record<string, boolean>>(
    {},
  );
  const [expandedRuns, setExpandedRuns] = useState<Record<string, boolean>>({});

  // Dynamic model catalog shared by selectors
  const [models, setModels] = useState<ModelInfo[]>(FALLBACK_MODELS);
  const [modelsLoading, setModelsLoading] = useState(false);
  const [modelsError, setModelsError] = useState<string | null>(null);

  // Persistent model providers
  const [modelProviders, setModelProviders] = useState<ModelProvider[]>([]);
  const [envFallbackAvailable, setEnvFallbackAvailable] = useState(false);

  // Draft (fresh unpinned Task) selections
  const [draftModel, setDraftModel] = useState("");
  const [draftReasoningEffort, setDraftReasoningEffort] = useState("");

  const [prompt, setPrompt] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [composerError, setComposerError] = useState<string | null>(null);
  const [resolvingId, setResolvingId] = useState<string | null>(null);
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

  const liveEventSessionIdsRef = useRef<Set<string>>(new Set());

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

  // Load repo-scoped tasks, live sessions, model providers, and model catalog on mount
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

  // Subscribe to SSE agent events and route each event strictly by ev.session_id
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

  const activeSession = selectedSessionId
    ? (viewsById[selectedSessionId] ?? null)
    : null;
  const peekSession = peekSessionId ? (viewsById[peekSessionId] ?? null) : null;

  const model = activeSession ? activeSession.model : draftModel;
  const hasSelectedModel = model.trim().length > 0;
  const reasoningEffort = activeSession
    ? activeSession.reasoningEffort
    : draftReasoningEffort;
  const usage = activeSession ? activeSession.usage : EMPTY_USAGE;
  const status: AgentStatus = activeSession ? activeSession.status : "idle";
  const isRunning = status === "running";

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

  const contextLength = selectedModelInfo?.context_length ?? 200000;
  const contextTokens = usage.context_tokens;
  const contextRemainingPct = Math.max(
    0,
    Math.min(100, Math.round((1 - contextTokens / contextLength) * 100)),
  );

  const totalWorkingMs = useMemo(() => {
    if (!activeSession) return 0;
    let sum = 0;
    for (const pt of activeSession.promptTimings) {
      for (const t of pt.turns) sum += t.completed_ms;
    }
    return sum;
  }, [activeSession]);

  const activeTurnStartedAt = activeSession?.turnStartedAt ?? null;
  const workingMs =
    totalWorkingMs +
    (isRunning && activeTurnStartedAt !== null ? liveTurnMs : 0);
  const workingTimeLabel = `${Math.floor(workingMs / 60000)}m ${String(
    Math.floor((workingMs % 60000) / 1000),
  ).padStart(2, "0")}s`;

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
      .sort((a, b) => b.updated_at - a.updated_at);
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

  const toggleExpandedTool = (id: string) => {
    setExpandedTools((prev) => ({ ...prev, [id]: !prev[id] }));
  };

  const toggleExpandedRun = (id: string) => {
    setExpandedRuns((prev) => ({ ...prev, [id]: !prev[id] }));
  };

  const setModel = (next: string) => {
    if (selectedSessionId && activeSession) {
      updateView(selectedSessionId, (sess) => ({ ...sess, model: next }));
    } else {
      setDraftModel(next);
    }
  };

  const setReasoningEffort = (next: string) => {
    if (selectedSessionId && activeSession) {
      updateView(selectedSessionId, (sess) => ({
        ...sess,
        reasoningEffort: next,
      }));
    } else {
      setDraftReasoningEffort(next);
    }
  };

  const handleNewTask = () => {
    setMode("open");
    setSelectedSessionId(null);
    setPeekSessionId(null);
    setPrompt("");
    setComposerError(null);
  };

  const handleSelectOpenTask = (sessionId: string) => {
    setMode("open");
    setPeekSessionId(null);
    setSelectedSessionId(sessionId);
    setPrompt("");
    setComposerError(null);
    if (!viewsById[sessionId]) {
      void ensureSessionLoaded(sessionId);
    }
  };

  const handleToggleResolvedPeek = (sessionId: string) => {
    if (peekSessionId === sessionId) {
      setPeekSessionId(null);
      return;
    }
    setPeekSessionId(sessionId);
    if (!viewsById[sessionId]) {
      void ensureSessionLoaded(sessionId);
    }
  };

  const handleResolveSelected = async () => {
    if (!selectedSessionId || resolvingId) return;
    const id = selectedSessionId;
    setResolvingId(id);
    try {
      const res = await setAgentSessionResolved(id, true);
      const resolvedAt = res.resolved_at ?? Date.now();
      updateView(id, (sess) => ({ ...sess, resolvedAt }));
      setSessions((prev) =>
        prev.map((item) =>
          item.session_id === id ? { ...item, resolved_at: resolvedAt } : item,
        ),
      );
      setSelectedSessionId((prev) => (prev === id ? null : prev));
      setPrompt("");
      setSessionsError(null);
    } catch (err) {
      setSessionsError(err instanceof Error ? err.message : String(err));
    } finally {
      setResolvingId((prev) => (prev === id ? null : prev));
    }
  };

  const handleUnresolve = async (sessionId: string) => {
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
      setMode("open");
      setSelectedSessionId(sessionId);
      if (!viewsById[sessionId]) {
        void ensureSessionLoaded(sessionId);
      }
      setSessionsError(null);
    } catch (err) {
      setSessionsError(err instanceof Error ? err.message : String(err));
    } finally {
      setResolvingId((prev) => (prev === sessionId ? null : prev));
    }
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
      setPendingDelete(null);
    } catch (err) {
      setDeleteError(err instanceof Error ? err.message : String(err));
    } finally {
      setDeletingSessionId(null);
    }
  };

  const handleSubmit = async (e?: React.SubmitEvent) => {
    e?.preventDefault();
    const trimmed = prompt.trim();
    const targetView = selectedSessionId
      ? (viewsById[selectedSessionId] ?? null)
      : null;
    const targetSessionId =
      selectedSessionId && targetView ? selectedSessionId : undefined;
    const chosenModel = (targetView ? targetView.model : draftModel).trim();
    if (
      !trimmed ||
      submitting ||
      (targetView && targetView.status === "running") ||
      !hasModelProvider ||
      !chosenModel
    ) {
      return;
    }

    const userMsgId = `usr-${Date.now()}`;
    setSubmitting(true);
    setPrompt("");
    setComposerError(null);
    setSessionsError(null);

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
        reasoningEffort: effectiveReasoningEffort || undefined,
        profileId: activeModelProvider?.id,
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
            reasoningEffort: snap.reasoning_effort ?? existing.reasoningEffort,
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

      if (!targetSessionId) {
        setMode("open");
        setPeekSessionId(null);
        setSelectedSessionId(sid);
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (targetSessionId) {
        updateView(targetSessionId, (existing) => ({
          ...existing,
          lastError: msg,
          status: existing.status === "running" ? "running" : "error",
        }));
      } else {
        setComposerError(msg);
      }
      setPrompt(trimmed);
    } finally {
      setSubmitting(false);
    }
  };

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

  const renderTimeline = (session: SessionViewState): React.ReactNode => {
    const segments = buildSegments(session.timeline);
    return (
      <div className={styles.timeline}>
        {session.timeline.length === 0 && !session.lastError && (
          <EmptyState fill={false} className={styles.emptyState}>
            No messages yet.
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
              session.status === "running" &&
              idx === session.timeline.length - 1;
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

        {session.lastError && <ErrorBanner>{session.lastError}</ErrorBanner>}
      </div>
    );
  };

  const renderComposer = (placeholder: string) => {
    const richPlaceholder = !snapshotReady
      ? "Waiting for repository snapshot…"
      : !hasModelProvider
        ? "Configure a Model Provider in Settings to start…"
        : !hasSelectedModel
          ? "Select a model to start…"
          : isRunning
            ? "Agent is running…"
            : placeholder;
    return (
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
          placeholder={richPlaceholder}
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
            {isRunning && selectedSessionId ? (
              <Button
                variant="danger"
                disabled={!snapshotReady}
                onClick={() => void onStop(selectedSessionId)}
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
    );
  };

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
          {composerError && (
            <div className={styles.composerError}>
              <ErrorBanner tone="warning" variant="strip">
                {composerError}
              </ErrorBanner>
            </div>
          )}
          {renderComposer("Describe a task…")}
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
          <Button
            size="xs"
            disabled={resolvingId === activeSession.sessionId}
            onClick={() => void handleResolveSelected()}
            title="Mark task done and move it to Resolved"
          >
            <Check size={ICON_SIZE.xs} aria-hidden="true" />
            {resolvingId === activeSession.sessionId ? "Resolving…" : "Done ✓"}
          </Button>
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
        </div>
        {renderTimeline(activeSession)}
        {renderComposer("Reply…")}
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
        {renderTimeline(peekSession)}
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
                  const isSelected = item.session_id === selectedSessionId;
                  return (
                    <div
                      key={item.session_id}
                      className={`${styles.taskRow} ${
                        isSelected ? styles.taskRowActive : ""
                      }`}
                    >
                      <button
                        type="button"
                        className={styles.taskRowMain}
                        onClick={() => handleSelectOpenTask(item.session_id)}
                        title={summary}
                      >
                        <div className={styles.taskRowTitle}>{summary}</div>
                        <div className={styles.taskRowMeta}>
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
                          {renderAnchorChip(item)}
                          <span className={styles.taskRowTime}>
                            {formatRelativeTime(item.updated_at)}
                          </span>
                        </div>
                      </button>
                    </div>
                  );
                })
              )}
            </div>
            <div className={styles.listFooter}>
              <button
                type="button"
                className={styles.newTaskBtn}
                onClick={handleNewTask}
                title="Start a new unpinned task"
              >
                <Plus size={ICON_SIZE.sm} aria-hidden="true" />
                <span>New Task</span>
              </button>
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
                          {renderAnchorChip(item)}
                          <span className={styles.taskRowTime}>
                            {formatRelativeTime(
                              item.resolved_at ?? item.updated_at,
                            )}
                          </span>
                        </div>
                      </button>
                      <div className={styles.taskRowActions}>
                        <button
                          type="button"
                          className={styles.rowActionBtn}
                          disabled={resolvingId === item.session_id}
                          onClick={(e) => {
                            e.stopPropagation();
                            void handleUnresolve(item.session_id);
                          }}
                          aria-label={`Unresolve ${summary}`}
                          title="Unresolve task"
                        >
                          <RotateCcw size={ICON_SIZE.sm} aria-hidden="true" />
                        </button>
                        <button
                          type="button"
                          className={`${styles.rowActionBtn} ${styles.rowActionDanger}`}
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
                          <Trash2 size={ICON_SIZE.sm} aria-hidden="true" />
                        </button>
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
