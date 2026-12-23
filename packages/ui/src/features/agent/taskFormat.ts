import type { ScopeReceipt } from "../../client";

export function formatScopeReceipt(receipt: ScopeReceipt): string {
  const fileLabel = `${receipt.files} ${receipt.files === 1 ? "file" : "files"}`;
  return `Edited ${fileLabel} · +${receipt.additions} −${receipt.deletions}`;
}

export function formatRelativeTime(epochMs: number): string {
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

export function extractToolFilePath(raw: string): string | null {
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

export function formatArgPreview(raw: string): string {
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

export function prettyJson(raw: string): string {
  try {
    return JSON.stringify(JSON.parse(raw), null, 2);
  } catch {
    return raw;
  }
}
