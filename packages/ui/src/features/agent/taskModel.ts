import type {
  AgentEvent,
  AgentStatus,
  ChatMessage,
  PromptTimings,
  ScopeReceipt,
  SessionListItem,
  SessionSnapshot,
  TokenUsage,
} from "../../client";

export const EMPTY_USAGE: TokenUsage = {
  prompt_tokens: 0,
  cached_tokens: 0,
  completion_tokens: 0,
  total_tokens: 0,
  context_tokens: 0,
  cost_usd: 0,
};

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

export type TimelineSegment =
  | { kind: "item"; index: number; item: TimelineItem }
  | { kind: "run"; id: string; items: TimelineItem[] };

export interface SessionViewState {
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

export type TaskMode = "open" | "resolved";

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

export function snapshotToView(snap: SessionSnapshot): SessionViewState {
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

export function createEmptySessionView(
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

export function listItemFromSnapshot(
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

export function applySnapshotToList(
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

export function createPlaceholderListItem(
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

export function mergeSnapshotMetadata(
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

export function isTerminalStatus(status: AgentStatus): boolean {
  return status === "completed" || status === "cancelled" || status === "error";
}

export function finalizeActiveReasoning(
  timeline: TimelineItem[],
): TimelineItem[] {
  const lastIdx = timeline.length - 1;
  if (lastIdx < 0) return timeline;
  const last = timeline[lastIdx];
  if (last.kind !== "reasoning" || !last.active) return timeline;
  const copy = timeline.slice();
  copy[lastIdx] = { ...last, active: false };
  return copy;
}

export function applyEventToSession(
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

export function buildSegments(timeline: TimelineItem[]): TimelineSegment[] {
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

export function anchorFieldsFromView(view: SessionViewState) {
  return {
    surface: view.surface,
    file: view.file,
    line_start: view.lineStart,
    line_end: view.lineEnd,
    symbol: view.symbol,
  };
}
