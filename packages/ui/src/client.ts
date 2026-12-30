import type {
  NeighborhoodResponse,
  SemanticLocation,
  SystemDelta,
  TaskAnchorFields,
} from "./types";

declare global {
  interface Window {
    __TAURI_INTERNALS__?: {
      invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
    };
  }
}

let apiBasePromise: Promise<string> | null = null;

function getApiBase(): Promise<string> {
  if (typeof window !== "undefined" && window.__TAURI_INTERNALS__) {
    if (!apiBasePromise) {
      apiBasePromise = window.__TAURI_INTERNALS__.invoke<string>("server_url");
    }
    return apiBasePromise;
  }
  return Promise.resolve("");
}

async function apiFetch(path: string, init?: RequestInit): Promise<Response> {
  const base = await getApiBase();
  return fetch(`${base}${path}`, init);
}

export interface HealthStatus {
  status?: string;
  repo?: string | null;
  ready?: boolean;
  phase?: string;
  error?: string | null;
  warmup?: IndexProgressEvent | null;
}

export async function fetchHealth(): Promise<HealthStatus> {
  const res = await apiFetch("/api/health");
  if (!res.ok) throw new Error(`Health check failed (${res.status})`);
  return res.json();
}

export async function loadRepo(
  repo: string,
): Promise<HealthStatus & { repo: string }> {
  const res = await apiFetch("/api/repo/load", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ repo }),
  });
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export interface AgentStateResponse {
  session: SessionSnapshot | null;
  sessions: SessionSnapshot[];
  running_session_ids: string[];
}

export async function fetchAgentState(
  sessionId?: string,
): Promise<SessionSnapshot | null> {
  const qs = sessionId?.trim()
    ? `?session_id=${encodeURIComponent(sessionId.trim())}`
    : "";
  const res = await apiFetch(`/api/agent/state${qs}`);
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { session: SessionSnapshot | null };
  return data.session ?? null;
}

export async function fetchAgentStates(): Promise<AgentStateResponse> {
  const res = await apiFetch("/api/agent/state");
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as Partial<AgentStateResponse>;
  return {
    session: data.session ?? null,
    sessions: data.sessions ?? (data.session ? [data.session] : []),
    running_session_ids: data.running_session_ids ?? [],
  };
}

/**
 * Opens the OS folder picker and returns the selected folder path,
 * or `null` if the user cancelled. Throws when the picked folder
 * is not a git repository. In browser development the native picker
 * is unavailable, so the user is prompted for a path instead.
 */
export async function pickRepoFolder(initial?: string): Promise<string | null> {
  if (typeof window !== "undefined" && window.__TAURI_INTERNALS__) {
    const picked = await window.__TAURI_INTERNALS__.invoke<string | null>(
      "pick_repo_folder",
      { initial: initial ?? null },
    );
    return picked;
  }
  const input = window.prompt("Path to git repository", initial ?? "");
  const trimmed = input?.trim();
  return trimmed ? trimmed : null;
}

export interface DeltaResponse {
  delta: SystemDelta;
  version: string;
}

export async function fetchDelta(repo: string): Promise<DeltaResponse> {
  const q = new URLSearchParams({ repo });
  const res = await apiFetch(`/api/delta?${q}`);
  if (!res.ok) throw new Error(await extractErr(res));
  const delta = (await res.json()) as SystemDelta;
  return { delta, version: res.headers.get("x-delta-version") ?? "" };
}

export async function fetchNeighborhood(
  repo: string,
  symbolId: string,
): Promise<NeighborhoodResponse> {
  const q = new URLSearchParams({
    repo,
    symbol_id: symbolId,
    direction: "both",
  });
  const res = await apiFetch(`/api/neighborhood?${q}`);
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
  const params: Record<string, string> = {
    repo,
    file,
    start: String(start),
    end: String(end),
  };
  if (ref) params.ref = ref;
  const q = new URLSearchParams(params);
  const res = await apiFetch(`/api/file-lines?${q}`);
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
  const res = await apiFetch("/api/index/repos");
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { repos: MappedRepoInfo[] };
  return data.repos;
}

export async function deleteMappedRepo(repoKey: string): Promise<void> {
  const q = new URLSearchParams({ repo_key: repoKey });
  const res = await apiFetch(`/api/index/repos?${q}`, { method: "DELETE" });
  if (!res.ok) throw new Error(await extractErr(res));
}

export type AgentStatus =
  "idle" | "running" | "completed" | "cancelled" | "error";

export interface TokenUsage {
  prompt_tokens: number;
  cached_tokens: number;
  completion_tokens: number;
  total_tokens: number;
  context_tokens: number;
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
  completed_ms: number;
  completed_at_ms: number;
}

export interface PromptTimings {
  prompt_index: number;
  client_send_at_ms: number | null;
  server_received_at_ms: number;
  auth_resolved_ms: number | null;
  turns: TurnTimings[];
}

export interface ScopeReceipt {
  files: number;
  additions: number;
  deletions: number;
}

export interface SessionSnapshot {
  session_id: string;
  summary?: string | null;
  status: AgentStatus;
  model: string;
  reasoning_effort?: string | null;
  messages: ChatMessage[];
  usage: TokenUsage;
  turn: number;
  last_error: string | null;
  timings?: PromptTimings[];
  surface?: string | null;
  file?: string | null;
  line_start?: number | null;
  line_end?: number | null;
  symbol?: string | null;
  resolved_at?: number | null;
  scope_receipt?: ScopeReceipt | null;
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
  surface?: string | null;
  file?: string | null;
  line_start?: number | null;
  line_end?: number | null;
  symbol?: string | null;
  resolved_at?: number | null;
}

export interface AgentSettings {
  summary_model: string | null;
}

export type AgentEvent =
  | {
      type: "session_started";
      session_id: string;
      model: string;
    }
  | {
      type: "session_summary_updated";
      session_id: string;
      summary: string;
    }
  | { type: "turn_started"; session_id: string; turn: number }
  | { type: "assistant_reasoning_delta"; session_id: string; text: string }
  | { type: "assistant_delta"; session_id: string; text: string }
  | {
      type: "tool_call_started";
      session_id: string;
      id: string;
      name: string;
      arguments: string;
    }
  | {
      type: "tool_call_completed";
      session_id: string;
      id: string;
      name: string;
      output: string;
      is_error: boolean;
      duration_ms: number;
    }
  | {
      type: "usage_updated";
      session_id: string;
      turn_usage: TokenUsage;
      session_usage: TokenUsage;
    }
  | {
      type: "turn_completed";
      session_id: string;
      turn: number;
      finish_reason: string | null;
      timings?: TurnTimings | null;
    }
  | { type: "timings_updated"; session_id: string; timings: PromptTimings }
  | {
      type: "status_changed";
      session_id: string;
      status: AgentStatus;
      message: string | null;
    };

export interface AgentPromptRequest {
  session_id?: string;
  repo?: string;
  model?: string;
  reasoning_effort?: string;
  model_provider_id?: string;
  prompt: string;
  api_key?: string;
  base_url?: string;
  max_turns?: number;
  client_send_at_ms?: number;
  anchor?: TaskAnchorFields | null;
}

export interface ModelPricing {
  prompt_per_1m_usd: number | null;
  completion_per_1m_usd: number | null;
}

export interface ModelReasoning {
  supported_efforts?: string[] | null;
  default_effort?: string | null;
  default_enabled?: boolean | null;
  mandatory?: boolean | null;
  supports_max_tokens?: boolean | null;
}

export interface ModelInfo {
  id: string;
  name: string;
  provider: string;
  context_length: number | null;
  supports_tools: boolean;
  pricing: ModelPricing | null;
  reasoning?: ModelReasoning | null;
}

export interface ModelsResponse {
  provider: string;
  models: ModelInfo[];
  cached: boolean;
}

export interface ModelProvider {
  id: string;
  name: string;
  provider: string;
  has_api_key: boolean;
  api_key_preview: string | null;
  base_url: string | null;
  default_model: string | null;
  default_reasoning_effort: string | null;
  is_active: boolean;
  created_at: number;
  updated_at: number;
}

export interface ModelProvidersResponse {
  model_providers: ModelProvider[];
  env_fallback_available: boolean;
}

export interface UpsertModelProviderRequest {
  id?: string;
  name: string;
  provider?: string;
  api_key?: string;
  clear_api_key?: boolean;
  base_url?: string;
  default_model?: string;
  activate?: boolean;
}

export interface SearchProviderConfig {
  mode?: string | null;
  max_results?: number | null;
  model?: string | null;
}

export interface SearchProvider {
  id: string;
  name: string;
  provider: string;
  has_api_key: boolean;
  api_key_preview: string | null;
  base_url: string | null;
  config: SearchProviderConfig;
  is_active: boolean;
  created_at: number;
  updated_at: number;
}

export interface SearchProvidersResponse {
  search_providers: SearchProvider[];
}

export interface UpsertSearchProviderRequest {
  id?: string;
  name: string;
  provider: string;
  api_key?: string;
  clear_api_key?: boolean;
  base_url?: string;
  config?: SearchProviderConfig;
  activate?: boolean;
}

export async function fetchAgentSessions(
  repo?: string,
): Promise<SessionListItem[]> {
  const params = new URLSearchParams();
  if (repo?.trim()) params.set("repo", repo.trim());
  const qs = params.toString();
  const res = await apiFetch(`/api/agent/sessions${qs ? `?${qs}` : ""}`);
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { sessions: SessionListItem[] };
  return data.sessions ?? [];
}

export async function loadAgentSession(
  sessionId: string,
): Promise<SessionSnapshot> {
  const res = await apiFetch(
    `/api/agent/sessions/${encodeURIComponent(sessionId)}/load`,
    { method: "POST" },
  );
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { session: SessionSnapshot };
  return data.session;
}

export async function deleteAgentSession(sessionId: string): Promise<boolean> {
  const res = await apiFetch(
    `/api/agent/sessions/${encodeURIComponent(sessionId)}`,
    { method: "DELETE" },
  );
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { deleted: boolean };
  return data.deleted;
}

export interface ResolveAgentSessionResponse {
  session_id: string;
  resolved: boolean;
  resolved_at: number | null;
}

export async function setAgentSessionResolved(
  sessionId: string,
  resolved: boolean,
): Promise<ResolveAgentSessionResponse> {
  const action = resolved ? "resolve" : "unresolve";
  const res = await apiFetch(
    `/api/agent/sessions/${encodeURIComponent(sessionId)}/${action}`,
    {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ resolved }),
    },
  );
  if (!res.ok) throw new Error(await extractErr(res));
  return (await res.json()) as ResolveAgentSessionResponse;
}

export async function unanchorAgentSession(
  sessionId: string,
): Promise<boolean> {
  const res = await apiFetch(
    `/api/agent/sessions/${encodeURIComponent(sessionId)}/unanchor`,
    { method: "POST" },
  );
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { unanchored?: boolean };
  return Boolean(data.unanchored);
}

export async function fetchAgentSettings(): Promise<AgentSettings> {
  const res = await apiFetch("/api/agent/settings");
  if (!res.ok) throw new Error(await extractErr(res));
  return (await res.json()) as AgentSettings;
}

export async function updateAgentSettings(
  settings: Partial<AgentSettings>,
): Promise<AgentSettings> {
  const res = await apiFetch("/api/agent/settings", {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(settings),
  });
  if (!res.ok) throw new Error(await extractErr(res));
  return (await res.json()) as AgentSettings;
}

export async function fetchRecentModels(scenario: string): Promise<string[]> {
  const res = await apiFetch(
    `/api/agent/recent-models?scenario=${encodeURIComponent(scenario)}`,
  );
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { scenario: string; models: string[] };
  return data.models ?? [];
}

export async function recordRecentModel(
  scenario: string,
  model: string,
): Promise<string[]> {
  const res = await apiFetch("/api/agent/recent-models", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ scenario, model }),
  });
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { scenario: string; models: string[] };
  return data.models ?? [];
}

export async function sendAgentPrompt(
  req: AgentPromptRequest,
): Promise<SessionSnapshot> {
  const payload: AgentPromptRequest = {
    ...req,
    client_send_at_ms: req.client_send_at_ms ?? Date.now(),
  };
  const res = await apiFetch("/api/agent/prompt", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(payload),
  });
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { session: SessionSnapshot };
  return data.session;
}

export async function stopAgent(sessionId?: string): Promise<boolean> {
  const res = await apiFetch("/api/agent/stop", {
    method: "POST",
    headers: sessionId ? { "Content-Type": "application/json" } : undefined,
    body: sessionId ? JSON.stringify({ session_id: sessionId }) : undefined,
  });
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { stopped: boolean };
  return data.stopped;
}

export async function resetAgent(sessionId?: string): Promise<void> {
  const res = await apiFetch("/api/agent/reset", {
    method: "POST",
    headers: sessionId ? { "Content-Type": "application/json" } : undefined,
    body: sessionId ? JSON.stringify({ session_id: sessionId }) : undefined,
  });
  if (!res.ok) throw new Error(await extractErr(res));
}

export async function fetchModelProviders(): Promise<ModelProvidersResponse> {
  const res = await apiFetch("/api/agent/model-providers");
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export async function upsertModelProvider(
  req: UpsertModelProviderRequest,
): Promise<ModelProvider> {
  const res = await apiFetch("/api/agent/model-providers", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(req),
  });
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { model_provider: ModelProvider };
  return data.model_provider;
}

export async function activateModelProvider(
  id: string,
): Promise<ModelProvider> {
  const res = await apiFetch(
    `/api/agent/model-providers/${encodeURIComponent(id)}/activate`,
    { method: "POST" },
  );
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { model_provider: ModelProvider };
  return data.model_provider;
}

export async function deleteModelProvider(id: string): Promise<boolean> {
  const res = await apiFetch(
    `/api/agent/model-providers/${encodeURIComponent(id)}`,
    {
      method: "DELETE",
    },
  );
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { deleted: boolean };
  return data.deleted;
}

export async function deactivateModelProviders(): Promise<void> {
  const res = await apiFetch("/api/agent/model-providers/deactivate", {
    method: "POST",
  });
  if (!res.ok) throw new Error(await extractErr(res));
}

export async function fetchSearchProviders(): Promise<SearchProvidersResponse> {
  const res = await apiFetch("/api/agent/search-providers");
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export async function upsertSearchProvider(
  req: UpsertSearchProviderRequest,
): Promise<SearchProvider> {
  const res = await apiFetch("/api/agent/search-providers", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(req),
  });
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { search_provider: SearchProvider };
  return data.search_provider;
}

export async function activateSearchProvider(
  id: string,
): Promise<SearchProvider> {
  const res = await apiFetch(
    `/api/agent/search-providers/${encodeURIComponent(id)}/activate`,
    { method: "POST" },
  );
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { search_provider: SearchProvider };
  return data.search_provider;
}

export async function deactivateSearchProviders(): Promise<void> {
  const res = await apiFetch("/api/agent/search-providers/deactivate", {
    method: "POST",
  });
  if (!res.ok) throw new Error(await extractErr(res));
}

export async function deleteSearchProvider(id: string): Promise<boolean> {
  const res = await apiFetch(
    `/api/agent/search-providers/${encodeURIComponent(id)}`,
    { method: "DELETE" },
  );
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { deleted: boolean };
  return data.deleted;
}

export async function fetchAgentModels(opts?: {
  profileId?: string;
  searchProviderId?: string;
  refresh?: boolean;
}): Promise<ModelsResponse> {
  const params = new URLSearchParams();
  if (opts?.profileId) params.set("model_provider_id", opts.profileId);
  if (opts?.searchProviderId)
    params.set("search_provider_id", opts.searchProviderId);
  if (opts?.refresh) params.set("refresh", "true");
  const qs = params.toString();
  const res = await apiFetch(`/api/agent/models${qs ? `?${qs}` : ""}`);
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export interface IndexProgressEvent {
  repo: string;
  phase?: string;
  done: number;
  total: number;
  elapsed_ms: number;
  finished: boolean;
}

export interface SemanticProgressEvent {
  repo: string;
  phase: string;
  pack_id?: string | null;
  root?: string | null;
  current: number;
  total: number;
  elapsed_ms: number;
  finished: boolean;
  state?: LspServerState;
  message?: string | null;
  error?: string | null;
  progress?: LspProgress | null;
}

export function subscribeServerEvents(
  onDeltaUpdated: (repo: string) => void,
  onAgentEvent?: (event: AgentEvent) => void,
  onIndexProgress?: (event: IndexProgressEvent) => void,
  onSemanticProgress?: (event: SemanticProgressEvent) => void,
): () => void {
  if (typeof EventSource === "undefined") {
    return () => {};
  }

  let closed = false;
  let es: EventSource | null = null;

  getApiBase()
    .then((base) => {
      if (closed) return;
      es = new EventSource(`${base}/api/events`);
      es.addEventListener("delta_updated", (ev) => {
        try {
          const data = JSON.parse((ev as MessageEvent).data) as {
            repo?: string;
          };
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
            const data = JSON.parse(
              (ev as MessageEvent).data,
            ) as IndexProgressEvent;
            onIndexProgress(data);
          } catch {
            // Ignore malformed progress payloads.
          }
        });
      }
      if (onSemanticProgress) {
        es.addEventListener("semantic_progress", (ev) => {
          try {
            const data = JSON.parse(
              (ev as MessageEvent).data,
            ) as SemanticProgressEvent;
            onSemanticProgress(data);
          } catch {
            // Ignore malformed progress payloads.
          }
        });
      }
    })
    .catch(() => {
      // Ignore: SSE connection failure is surfaced via onerror/readyState.
    });

  return () => {
    closed = true;
    es?.close();
  };
}

export type LanguagePackStatus =
  "ready" | "missing_prerequisite" | "not_installed" | "error";

export interface PrerequisiteStatus {
  name: string;
  found: boolean;
  path?: string | null;
}

export interface LanguagePackInfo {
  id: string;
  name: string;
  languages: string[];
  description: string;
  distribution: string;
  server: string;
  installed: boolean;
  status: LanguagePackStatus;
  prerequisites: PrerequisiteStatus[];
  server_path?: string | null;
  diagnostics: string[];
  can_install: boolean;
}

export interface LanguagePacksResponse {
  packs: LanguagePackInfo[];
  needs_setup: boolean;
  data_dir: string;
}

export async function fetchLanguagePacks(
  repo?: string | null,
): Promise<LanguagePacksResponse> {
  const qs = repo ? `?repo=${encodeURIComponent(repo)}` : "";
  const res = await apiFetch(`/api/language-packs${qs}`);
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export async function configureLanguagePacks(
  languages: string[],
): Promise<LanguagePacksResponse> {
  const res = await apiFetch("/api/language-packs/configure", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ languages }),
  });
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export async function installLanguagePack(
  id: string,
): Promise<LanguagePackInfo> {
  const res = await apiFetch(
    `/api/language-packs/${encodeURIComponent(id)}/install`,
    {
      method: "POST",
    },
  );
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export async function removeLanguagePack(
  id: string,
): Promise<LanguagePackInfo> {
  const res = await apiFetch(`/api/language-packs/${encodeURIComponent(id)}`, {
    method: "DELETE",
  });
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export type LspServerState =
  "stopped" | "starting" | "idle" | "indexing" | "ready" | "error";

export interface LspProgress {
  percentage?: number | null;
  message?: string | null;
  title?: string | null;
}

export interface LspTargetStatus {
  pack_id: string;
  root: string;
  state: LspServerState;
  error?: string | null;
  message?: string | null;
  progress?: LspProgress | null;
  pid?: number | null;
  restart_count: number;
}

export interface SemanticStatusResponse {
  repo?: string | null;
  targets: LspTargetStatus[];
  packs: LanguagePackInfo[];
  needs_setup: boolean;
  data_dir: string;
}

export async function fetchSemanticStatus(
  repo?: string | null,
): Promise<SemanticStatusResponse> {
  const qs = repo ? `?repo=${encodeURIComponent(repo)}` : "";
  const res = await apiFetch(`/api/semantic/status${qs}`);
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export interface FileTreeEntry {
  name: string;
  path: string;
  kind: "dir" | "file";
  language?: string | null;
}

export interface FileTreeResponse {
  path: string;
  entries: FileTreeEntry[];
  truncated: boolean;
}

export async function fetchFileTree(
  repo: string,
  path = "",
): Promise<FileTreeResponse> {
  const q = new URLSearchParams({ repo });
  if (path) q.set("path", path);
  const res = await apiFetch(`/api/files/tree?${q}`);
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export interface RepoFileEntry {
  path: string;
  language?: string | null;
}

export interface RepoFileListResponse {
  files: RepoFileEntry[];
  truncated: boolean;
}

export async function listRepoFiles(
  repo: string,
  signal?: AbortSignal,
): Promise<RepoFileListResponse> {
  const q = new URLSearchParams({ repo });
  const res = await apiFetch(`/api/files/list?${q}`, { signal });
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export interface FileReadResponse {
  file: string;
  content: string | null;
  hash: string | null;
  mtime_ms: number | null;
  size: number;
  binary: boolean;
  too_large: boolean;
  read_only: boolean;
  reason?: string | null;
}

export async function readRepoFile(
  repo: string,
  file: string,
): Promise<FileReadResponse> {
  const q = new URLSearchParams({ repo, file });
  const res = await apiFetch(`/api/files/read?${q}`);
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export interface SaveFileRequest {
  repo: string;
  file: string;
  content: string;
  base_hash?: string | null;
  base_mtime_ms?: number | null;
}

export interface SaveFileResponse {
  file: string;
  hash: string;
  mtime_ms: number;
  size: number;
}

export class FileConflictError extends Error {
  currentHash: string | null;
  currentMtimeMs: number | null;
  currentContent: string | null;

  constructor(
    message: string,
    currentHash: string | null,
    currentMtimeMs: number | null,
    currentContent: string | null,
  ) {
    super(message);
    this.name = "FileConflictError";
    this.currentHash = currentHash;
    this.currentMtimeMs = currentMtimeMs;
    this.currentContent = currentContent;
  }
}

export async function saveRepoFile(
  req: SaveFileRequest,
): Promise<SaveFileResponse> {
  const res = await apiFetch("/api/files/save", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(req),
  });
  if (!res.ok) {
    try {
      const body = (await res.json()) as {
        error?: string;
        code?: string;
        current_hash?: string | null;
        current_mtime_ms?: number | null;
        current_content?: string | null;
      };
      if (res.status === 409 || body.code === "conflict") {
        throw new FileConflictError(
          body.error ?? "File changed on disk",
          body.current_hash ?? null,
          body.current_mtime_ms ?? null,
          body.current_content ?? null,
        );
      }
      throw new Error(body.error ?? `Request failed (${res.status})`);
    } catch (err) {
      if (err instanceof FileConflictError) throw err;
      throw err instanceof Error
        ? err
        : new Error(`Request failed (${res.status})`);
    }
  }
  return res.json();
}

export interface SearchMatchSpan {
  start: number;
  end: number;
}

export interface SearchLineMatch {
  line: number;
  text: string;
  matches: SearchMatchSpan[];
}

export interface SearchFileResult {
  file: string;
  hash: string;
  lines: SearchLineMatch[];
}

export interface SearchFilesRequest {
  repo?: string;
  query: string;
  case_sensitive?: boolean;
  whole_word?: boolean;
  regex?: boolean;
  include?: string;
  exclude?: string;
  max_matches?: number;
}

export interface SearchFilesResponse {
  files: SearchFileResult[];
  total_matches: number;
  total_files: number;
  truncated: boolean;
}

export async function searchRepoFiles(
  req: SearchFilesRequest,
  signal?: AbortSignal,
): Promise<SearchFilesResponse> {
  const res = await apiFetch("/api/files/search", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(req),
    signal,
  });
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export interface ReplaceFileTarget {
  file: string;
  expected_hash?: string | null;
  lines?: number[];
}

export interface ReplaceFilesRequest {
  repo?: string;
  query: string;
  replacement: string;
  case_sensitive?: boolean;
  whole_word?: boolean;
  regex?: boolean;
  files: ReplaceFileTarget[];
}

export interface ReplacedFileEntry {
  file: string;
  count: number;
  hash: string;
  mtime_ms: number;
  size: number;
  content: string;
}

export interface ReplaceIssue {
  file: string;
  reason: string;
}

export interface ReplaceFilesResponse {
  replaced: ReplacedFileEntry[];
  conflicts: ReplaceIssue[];
  skipped: ReplaceIssue[];
  total_replaced: number;
  total_files: number;
}

export async function replaceInRepoFiles(
  req: ReplaceFilesRequest,
): Promise<ReplaceFilesResponse> {
  const res = await apiFetch("/api/files/replace", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(req),
  });
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export interface EditorBufferRequest {
  repo: string;
  file: string;
  content?: string;
  dirty: boolean;
}

export async function updateEditorBuffer(
  req: EditorBufferRequest,
  options?: { keepalive?: boolean },
): Promise<void> {
  const res = await apiFetch("/api/editor/buffer", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(req),
    keepalive: options?.keepalive,
  });
  if (!res.ok) throw new Error(await extractErr(res));
}

export interface SemanticPositionResponse {
  file: string;
  line: number;
  column: number;
  state: LspServerState;
  fidelity: "semantic" | "syntax";
  definitions: SemanticLocation[];
  references: SemanticLocation[];
  hover: string | null;
  stale_files: string[];
  error: string | null;
}

export async function fetchSemanticPosition(opts: {
  repo: string;
  file: string;
  line: number;
  column: number;
  timeoutMs?: number;
}): Promise<SemanticPositionResponse> {
  const q = new URLSearchParams({
    repo: opts.repo,
    file: opts.file,
    line: String(opts.line),
    column: String(opts.column),
  });
  const res = await apiFetch(`/api/semantic/position?${q}`);
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export interface ConsoleSessionInfo {
  id: string;
  title: string;
  shell: string;
  repo: string;
  exited: boolean;
  exit_code: number | null;
}

export interface CreatedConsoleSession extends ConsoleSessionInfo {
  token: string;
}

export async function listConsoleSessions(
  repo?: string,
): Promise<ConsoleSessionInfo[]> {
  const qs = repo?.trim() ? `?repo=${encodeURIComponent(repo.trim())}` : "";
  const res = await apiFetch(`/api/console/sessions${qs}`);
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { sessions?: ConsoleSessionInfo[] };
  return data.sessions ?? [];
}

export async function createConsoleSession(opts: {
  repo: string;
  cols?: number;
  rows?: number;
}): Promise<CreatedConsoleSession> {
  const res = await apiFetch("/api/console/sessions", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(opts),
  });
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export async function deleteConsoleSession(id: string): Promise<void> {
  const res = await apiFetch(
    `/api/console/sessions/${encodeURIComponent(id)}`,
    { method: "DELETE" },
  );
  if (!res.ok && res.status !== 404) {
    throw new Error(await extractErr(res));
  }
}

export async function consoleSessionWsUrl(
  id: string,
  token: string,
): Promise<string> {
  const base = await getApiBase();
  const httpOrigin = base || window.location.origin;
  const url = new URL(
    `/api/console/sessions/${encodeURIComponent(id)}/ws`,
    httpOrigin,
  );
  url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
  url.searchParams.set("token", token);
  return url.toString();
}

export interface GitStatusFile {
  path: string;
  staged: boolean;
}

export interface GitBranchInfo {
  branch: string | null;
  detached: boolean;
  head_oid: string | null;
  upstream: string | null;
}

export interface GitRemoteBranch {
  remote: string;
  branch: string;
}

export interface GitBranches {
  current: string | null;
  detached: boolean;
  local: string[];
  remotes: GitRemoteBranch[];
}

export async function fetchGitStatus(repo?: string): Promise<GitStatusFile[]> {
  const qs = repo?.trim() ? `?repo=${encodeURIComponent(repo.trim())}` : "";
  const res = await apiFetch(`/api/git/status${qs}`);
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { files?: GitStatusFile[] };
  return data.files ?? [];
}

export async function fetchGitInfo(repo?: string): Promise<GitBranchInfo> {
  const qs = repo?.trim() ? `?repo=${encodeURIComponent(repo.trim())}` : "";
  const res = await apiFetch(`/api/git/info${qs}`);
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export async function fetchGitBranches(repo?: string): Promise<GitBranches> {
  const qs = repo?.trim() ? `?repo=${encodeURIComponent(repo.trim())}` : "";
  const res = await apiFetch(`/api/git/branches${qs}`);
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export async function switchGitBranch(
  repo: string,
  branch: string,
): Promise<void> {
  const res = await apiFetch("/api/git/switch", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ repo, branch }),
  });
  if (!res.ok) throw new Error(await extractErr(res));
}

export async function stageGitFiles(
  repo: string,
  files: string[],
  staged: boolean,
): Promise<GitStatusFile[]> {
  const res = await apiFetch("/api/git/stage", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ repo, files, staged }),
  });
  if (!res.ok) throw new Error(await extractErr(res));
  const data = (await res.json()) as { files?: GitStatusFile[] };
  return data.files ?? [];
}

export async function stashGitChanges(repo: string): Promise<void> {
  const res = await apiFetch("/api/git/stash", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ repo }),
  });
  if (!res.ok) throw new Error(await extractErr(res));
}

export async function applyGitStash(repo: string): Promise<void> {
  const res = await apiFetch("/api/git/stash/apply", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ repo }),
  });
  if (!res.ok) throw new Error(await extractErr(res));
}

export async function commitGitChanges(
  repo: string,
  message: string,
): Promise<void> {
  const res = await apiFetch("/api/git/commit", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ repo, message }),
  });
  if (!res.ok) throw new Error(await extractErr(res));
}

export async function startGitPush(
  repo: string,
): Promise<CreatedConsoleSession> {
  const res = await apiFetch("/api/git/push", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ repo }),
  });
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export async function startGitFetch(
  repo: string,
): Promise<CreatedConsoleSession> {
  const res = await apiFetch("/api/git/fetch", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ repo }),
  });
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export async function startGitPull(
  repo: string,
): Promise<CreatedConsoleSession> {
  const res = await apiFetch("/api/git/pull", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ repo }),
  });
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

export async function startGitPullBranch(
  repo: string,
  remote: string,
  branch: string,
): Promise<CreatedConsoleSession> {
  const res = await apiFetch("/api/git/pull-branch", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ repo, remote, branch }),
  });
  if (!res.ok) throw new Error(await extractErr(res));
  return res.json();
}

async function extractErr(res: Response): Promise<string> {
  try {
    const body = await res.json();
    return body.error ?? `Request failed (${res.status})`;
  } catch {
    return `Request failed (${res.status})`;
  }
}
