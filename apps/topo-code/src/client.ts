import type { NeighborhoodResponse, SystemDelta } from "@topos/ui";

declare global {
  interface Window {
    __TAURI_INTERNALS__?: {
      invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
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
  const q = new URLSearchParams({ repo, base, node_id: nodeId, direction: "callers" });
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

export function subscribeDeltaEvents(
  onDeltaUpdated: (repo: string) => void,
  onStatus?: (connected: boolean) => void,
): () => void {
  if (isTauri() || typeof EventSource === "undefined") {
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
