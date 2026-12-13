import type { NeighborhoodResponse, SystemDelta } from "@topos/ui";

declare global {
  interface Window {
    __TAURI_INTERNALS__?: {
      invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
      listen?: (
        event: string,
        handler: (e: { payload: unknown }) => void,
      ) => Promise<() => void>;
    };
  }
}

const isTauri = () => typeof window !== "undefined" && !!window.__TAURI_INTERNALS__;

export async function fetchHealth(): Promise<{ default_repo: string }> {
  if (isTauri()) {
    return { default_repo: "." };
  }
  const res = await fetch("/api/health");
  if (!res.ok) throw new Error(`Health check failed (${res.status})`);
  return res.json();
}

export async function fetchBranches(repo: string): Promise<string[]> {
  if (isTauri()) {
    return window.__TAURI_INTERNALS__!.invoke<string[]>("list_branches", { repo });
  }
  const q = new URLSearchParams({ repo });
  const res = await fetch(`/api/branches?${q}`);
  if (!res.ok) throw new Error(await extractErr(res));
  const data = await res.json();
  return data.branches;
}

export async function fetchDelta(
  repo: string,
  base: string,
): Promise<SystemDelta> {
  if (isTauri()) {
    return window.__TAURI_INTERNALS__!.invoke<SystemDelta>("compute_delta", {
      repo,
      base,
    });
  }
  const q = new URLSearchParams({ repo, base });
  const res = await fetch(`/api/delta?${q}`);
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export async function fetchNeighborhood(
  repo: string,
  base: string,
  nodeId: string,
): Promise<NeighborhoodResponse> {
  if (isTauri()) {
    return window.__TAURI_INTERNALS__!.invoke<NeighborhoodResponse>(
      "get_neighborhood",
      { repo, base, nodeId },
    );
  }
  const q = new URLSearchParams({ repo, base, node_id: nodeId, direction: "both" });
  const res = await fetch(`/api/neighborhood?${q}`);
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export async function fetchFileLines(
  repo: string,
  file: string,
  start: number,
  end: number,
  ref?: string,
): Promise<string[]> {
  if (isTauri()) {
    return window.__TAURI_INTERNALS__!.invoke<string[]>("read_file_lines", {
      repo,
      file,
      start,
      end,
      gitRef: ref ?? null,
    });
  }
  const params: Record<string, string> = {
    repo,
    file,
    start: String(start),
    end: String(end),
  };
  if (ref) params.ref = ref;
  const q = new URLSearchParams(params);
  const res = await fetch(`/api/file-lines?${q}`);
  if (!res.ok) throw new Error(await extractErr(res));
  const data = await res.json();
  return data.lines;
}

export interface MappedRepoInfo {
  repo_key: string;
  file_count: number;
  complete: boolean;
  last_accessed_at: number;
}

export async function fetchMappedRepos(): Promise<MappedRepoInfo[]> {
  if (isTauri()) {
    return window.__TAURI_INTERNALS__!.invoke<MappedRepoInfo[]>(
      "list_mapped_repos",
    );
  }
  const res = await fetch("/api/index/repos");
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { repos: MappedRepoInfo[] };
  return data.repos;
}

export async function deleteMappedRepo(repoKey: string): Promise<void> {
  if (isTauri()) {
    await window.__TAURI_INTERNALS__!.invoke<void>("delete_mapped_repo", {
      repoKey,
    });
    return;
  }
  const q = new URLSearchParams({ repo_key: repoKey });
  const res = await fetch(`/api/index/repos?${q}`, { method: "DELETE" });
  if (!res.ok) throw new Error(await extractErr(res));
}

export type AgentStatus =
  | "idle"
  | "running"
  | "completed"
  | "cancelled"
  | "error";

export interface TokenUsage {
  prompt_tokens: number;
  cached_tokens?: number;
  completion_tokens: number;
  total_tokens: number;
  cost_usd: number;
}

export interface ToolCallFunction {
  name: string;
  arguments: string;
}

export interface ToolCall {
  id: string;
  type: string;
  function: ToolCallFunction;
}

export interface ChatMessage {
  role: string;
  content?: string;
  tool_calls?: ToolCall[];
  tool_call_id?: string;
  name?: string;
}

export interface TurnTimings {
  turn: number;
  started_at_ms: number;
  started_elapsed_ms: number;
  llm_request_sent_ms: number | null;
  llm_headers_ms: number | null;
  first_delta_ms: number | null;
  llm_stream_completed_ms: number | null;
  tools_ms: number | null;
  post_edit_hook_ms: number | null;
  completed_ms: number;
  completed_at_ms: number;
}

export interface PromptTimings {
  prompt_index: number;
  client_send_at_ms: number | null;
  server_received_at_ms: number;
  auth_resolved_ms: number | null;
  checkpoint_ms: number | null;
  outline_ms: number | null;
  turns: TurnTimings[];
}

export interface SessionSnapshot {
  session_id: string;
  summary?: string | null;
  status: AgentStatus;
  model: string;
  checkpoint_sha: string | null;
  can_revert?: boolean;
  messages: ChatMessage[];
  usage: TokenUsage;
  turn: number;
  last_error: string | null;
  timings?: PromptTimings[];
}

export interface SessionListItem {
  session_id: string;
  summary: string;
  repo: string;
  model: string;
  status: AgentStatus;
  turn: number;
  usage: TokenUsage;
  created_at: number;
  updated_at: number;
  can_revert: boolean;
}

export interface AgentSettings {
  summary_model: string | null;
}

export type AgentEvent =
  | {
      type: "session_started";
      session_id: string;
      model: string;
      checkpoint_sha: string | null;
    }
  | {
      type: "session_summary_updated";
      session_id: string;
      summary: string;
    }
  | { type: "turn_started"; turn: number }
  | { type: "assistant_reasoning_delta"; text: string }
  | { type: "assistant_delta"; text: string }
  | {
      type: "tool_call_started";
      id: string;
      name: string;
      arguments: string;
    }
  | {
      type: "tool_call_completed";
      id: string;
      name: string;
      output: string;
      is_error: boolean;
      duration_ms: number;
      post_edit_hook_ms?: number | null;
      boundary_warning: string | null;
    }
  | { type: "delta_updated"; repo: string; boundary_warnings: string[] }
  | {
      type: "usage_updated";
      turn_usage: TokenUsage;
      session_usage: TokenUsage;
    }
  | {
      type: "turn_completed";
      turn: number;
      finish_reason: string | null;
      timings?: TurnTimings | null;
    }
  | { type: "timings_updated"; timings: PromptTimings }
  | { type: "status_changed"; status: AgentStatus; message: string | null }
  | { type: "reverted"; sha: string };

export interface AgentPromptRequest {
  repo?: string;
  model?: string;
  profile_id?: string;
  prompt: string;
  api_key?: string;
  base_url?: string;
  inject_repo_outline?: boolean;
  max_outline_lines?: number;
  max_turns?: number;
  client_send_at_ms?: number;
}

export interface ModelPricing {
  prompt_per_1m_usd: number | null;
  completion_per_1m_usd: number | null;
}

export interface ModelInfo {
  id: string;
  name: string;
  provider: string;
  context_length: number | null;
  supports_tools: boolean;
  pricing: ModelPricing | null;
}

export interface ModelsResponse {
  provider: string;
  models: ModelInfo[];
  cached: boolean;
}

export interface ProviderProfile {
  id: string;
  name: string;
  provider: string;
  has_api_key: boolean;
  api_key_preview: string | null;
  base_url: string | null;
  default_model: string | null;
  is_active: boolean;
  created_at: number;
  updated_at: number;
}

export interface ProfilesResponse {
  profiles: ProviderProfile[];
  env_fallback_available: boolean;
}

export interface UpsertProfileRequest {
  id?: string;
  name: string;
  provider?: string;
  api_key?: string;
  clear_api_key?: boolean;
  base_url?: string;
  default_model?: string;
  activate?: boolean;
}

export async function fetchAgentState(): Promise<SessionSnapshot | null> {
  if (isTauri()) {
    return window.__TAURI_INTERNALS__!.invoke<SessionSnapshot | null>("agent_state");
  }
  const res = await fetch("/api/agent/state");
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { session: SessionSnapshot | null };
  return data.session;
}

export async function fetchAgentSessions(
  repo?: string,
): Promise<SessionListItem[]> {
  if (isTauri()) {
    return window.__TAURI_INTERNALS__!.invoke<SessionListItem[]>("agent_sessions_list", {
      repo: repo ?? ".",
    });
  }
  const params = new URLSearchParams();
  if (repo?.trim()) params.set("repo", repo.trim());
  const qs = params.toString();
  const res = await fetch(`/api/agent/sessions${qs ? `?${qs}` : ""}`);
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { sessions: SessionListItem[] };
  return data.sessions ?? [];
}

export async function loadAgentSession(
  sessionId: string,
): Promise<SessionSnapshot> {
  if (isTauri()) {
    return window.__TAURI_INTERNALS__!.invoke<SessionSnapshot>("agent_session_load", {
      id: sessionId,
    });
  }
  const res = await fetch(
    `/api/agent/sessions/${encodeURIComponent(sessionId)}/load`,
    { method: "POST" },
  );
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { session: SessionSnapshot };
  return data.session;
}

export async function fetchAgentSettings(): Promise<AgentSettings> {
  if (isTauri()) {
    return window.__TAURI_INTERNALS__!.invoke<AgentSettings>("agent_settings_get");
  }
  const res = await fetch("/api/agent/settings");
  if (!res.ok) throw new Error(await extractErr(res));
  return (await res.json()) as AgentSettings;
}

export async function updateAgentSettings(
  settings: Partial<AgentSettings>,
): Promise<AgentSettings> {
  if (isTauri()) {
    return window.__TAURI_INTERNALS__!.invoke<AgentSettings>("agent_settings_put", {
      summaryModel: settings.summary_model,
    });
  }
  const res = await fetch("/api/agent/settings", {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(settings),
  });
  if (!res.ok) throw new Error(await extractErr(res));
  return (await res.json()) as AgentSettings;
}

export async function sendAgentPrompt(
  req: AgentPromptRequest,
): Promise<SessionSnapshot> {
  const payload: AgentPromptRequest = {
    ...req,
    client_send_at_ms: req.client_send_at_ms ?? Date.now(),
  };
  if (isTauri()) {
    return window.__TAURI_INTERNALS__!.invoke<SessionSnapshot>("agent_prompt", payload);
  }
  const res = await fetch("/api/agent/prompt", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(payload),
  });
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { session: SessionSnapshot };
  return data.session;
}

export async function stopAgent(): Promise<boolean> {
  if (isTauri()) {
    return window.__TAURI_INTERNALS__!.invoke<boolean>("agent_stop");
  }
  const res = await fetch("/api/agent/stop", { method: "POST" });
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { stopped: boolean };
  return data.stopped;
}

export async function revertAgent(): Promise<string> {
  if (isTauri()) {
    return window.__TAURI_INTERNALS__!.invoke<string>("agent_revert");
  }
  const res = await fetch("/api/agent/revert", { method: "POST" });
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { sha: string };
  return data.sha;
}

export async function resetAgent(): Promise<void> {
  if (isTauri()) {
    await window.__TAURI_INTERNALS__!.invoke<void>("agent_reset");
    return;
  }
  const res = await fetch("/api/agent/reset", { method: "POST" });
  if (!res.ok) throw new Error(await extractErr(res));
}

export async function fetchAgentProfiles(): Promise<ProfilesResponse> {
  if (isTauri()) {
    return window.__TAURI_INTERNALS__!.invoke<ProfilesResponse>("agent_profiles_list");
  }
  const res = await fetch("/api/agent/profiles");
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export async function upsertAgentProfile(
  req: UpsertProfileRequest,
): Promise<ProviderProfile> {
  if (isTauri()) {
    const data = await window.__TAURI_INTERNALS__!.invoke<{ profile: ProviderProfile }>(
      "agent_profiles_upsert",
      req,
    );
    return data.profile;
  }
  const res = await fetch("/api/agent/profiles", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(req),
  });
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { profile: ProviderProfile };
  return data.profile;
}

export async function activateAgentProfile(
  id: string,
): Promise<ProviderProfile> {
  if (isTauri()) {
    const data = await window.__TAURI_INTERNALS__!.invoke<{ profile: ProviderProfile }>(
      "agent_profiles_activate",
      { id },
    );
    return data.profile;
  }
  const res = await fetch(
    `/api/agent/profiles/${encodeURIComponent(id)}/activate`,
    { method: "POST" },
  );
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { profile: ProviderProfile };
  return data.profile;
}

export async function deleteAgentProfile(id: string): Promise<boolean> {
  if (isTauri()) {
    const data = await window.__TAURI_INTERNALS__!.invoke<{ deleted: boolean }>(
      "agent_profiles_delete",
      { id },
    );
    return data.deleted;
  }
  const res = await fetch(`/api/agent/profiles/${encodeURIComponent(id)}`, {
    method: "DELETE",
  });
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { deleted: boolean };
  return data.deleted;
}

export async function fetchAgentModels(opts?: {
  provider?: string;
  profileId?: string;
  refresh?: boolean;
}): Promise<ModelsResponse> {
  if (isTauri()) {
    return window.__TAURI_INTERNALS__!.invoke<ModelsResponse>("agent_models", {
      provider: opts?.provider,
      profileId: opts?.profileId,
      refresh: opts?.refresh,
    });
  }
  const params = new URLSearchParams();
  if (opts?.provider) params.set("provider", opts.provider);
  if (opts?.profileId) params.set("profile_id", opts.profileId);
  if (opts?.refresh) params.set("refresh", "true");
  const qs = params.toString();
  const res = await fetch(`/api/agent/models${qs ? `?${qs}` : ""}`);
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export interface IndexProgressEvent {
  repo: string;
  done: number;
  total: number;
  elapsed_ms: number;
  finished: boolean;
}

export function subscribeDeltaEvents(
  onDeltaUpdated: (repo: string) => void,
  onStatus?: (connected: boolean) => void,
  onAgentEvent?: (event: AgentEvent) => void,
  onIndexProgress?: (event: IndexProgressEvent) => void,
): () => void {
  if (isTauri()) {
    const internals = window.__TAURI_INTERNALS__!;
    // Try real-time Tauri events first, fall back to polling if listen isn't available.
    if (internals.listen) {
      let cancelled = false;
      const unlisteners: (() => void)[] = [];
      onStatus?.(true);

      internals.listen("delta_updated", (e) => {
        if (cancelled) return;
        try {
          const data = e.payload as { repo?: string };
          onDeltaUpdated(data.repo ?? ".");
        } catch {
          onDeltaUpdated(".");
        }
      }).then((un) => unlisteners.push(un));

      if (onAgentEvent) {
        internals.listen("agent_event", (e) => {
          if (cancelled) return;
          try {
            onAgentEvent(e.payload as AgentEvent);
          } catch {
            // Ignore malformed event payloads.
          }
        }).then((un) => unlisteners.push(un));
      }

      return () => {
        cancelled = true;
        onStatus?.(false);
        for (const un of unlisteners) un();
      };
    }

    // Fallback: poll is_delta_enriched.
    let cancelled = false;
    let attempts = 0;
    const timer = window.setInterval(async () => {
      if (cancelled || attempts >= 60) {
        window.clearInterval(timer);
        return;
      }
      attempts += 1;
      try {
        const enriched = await internals.invoke<boolean>(
          "is_delta_enriched",
          { repo: ".", base: "HEAD" },
        );
        if (enriched && !cancelled) {
          window.clearInterval(timer);
          onDeltaUpdated(".");
        }
      } catch {
        // Ignore transient invoke errors during startup.
      }
    }, 500);
    onStatus?.(true);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }
  if (typeof EventSource === "undefined") {
    return () => {};
  }
  const es = new EventSource("/api/events");
  es.onopen = () => onStatus?.(true);
  es.onerror = () => onStatus?.(false);
  es.addEventListener("delta_updated", (ev) => {
    try {
      const data = JSON.parse((ev as MessageEvent).data) as { repo?: string };
      onDeltaUpdated(data.repo ?? ".");
    } catch {
      onDeltaUpdated(".");
    }
  });
  if (onAgentEvent) {
    es.addEventListener("agent_event", (ev) => {
      try {
        const data = JSON.parse((ev as MessageEvent).data) as AgentEvent;
        onAgentEvent(data);
      } catch {
        // Ignore malformed event payloads.
      }
    });
  }
  if (onIndexProgress) {
    es.addEventListener("index_progress", (ev) => {
      try {
        const data = JSON.parse((ev as MessageEvent).data) as IndexProgressEvent;
        onIndexProgress(data);
      } catch {
        // Ignore malformed progress payloads.
      }
    });
  }
  return () => {
    onStatus?.(false);
    es.close();
  };
}

async function extractErr(res: Response): Promise<string> {
  try {
    const body = await res.json();
    return body.error ?? `Request failed (${res.status})`;
  } catch {
    return `Request failed (${res.status})`;
  }
}