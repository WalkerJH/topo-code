import type { ReviewSectionKind } from "../review/groupLayout";
import type { SidebarMode } from "../review/ImpactOutline";

export type WorkspaceSurface = "changes" | "code";

export type Coordinate =
  | {
      kind: "symbol";
      id: string;
      label: string;
      file?: string;
      line?: number;
      surface?: WorkspaceSurface;
      changesMode?: SidebarMode;
    }
  | {
      kind: "group";
      id: string;
      label: string;
      surface?: WorkspaceSurface;
    }
  | {
      kind: "section";
      section: ReviewSectionKind;
      label: string;
      surface?: WorkspaceSurface;
    }
  | {
      kind: "hunk";
      file: string;
      lineStart: number;
      lineEnd?: number;
      symbolId?: string;
      label: string;
      surface?: WorkspaceSurface;
    }
  | {
      kind: "file";
      file: string;
      line?: number;
      endLine?: number;
      label: string;
      surface?: WorkspaceSurface;
      changesMode?: SidebarMode;
    }
  | {
      kind: "file_section";
      file: string;
      label: string;
      surface?: WorkspaceSurface;
    }
  | {
      kind: "task";
      taskId: string;
      label: string;
      file?: string;
      line?: number;
      surface?: WorkspaceSurface;
    };

export interface TrailEntry {
  id: number;
  coordinate: Coordinate;
  label: string;
}

export interface TrailState {
  entries: TrailEntry[];
  index: number;
  nextId: number;
}

export const MAX_TRAIL_ENTRIES = 24;

export const EMPTY_TRAIL_STATE: TrailState = {
  entries: [],
  index: -1,
  nextId: 1,
};

export function fileBasename(file: string): string {
  const idx = Math.max(file.lastIndexOf("/"), file.lastIndexOf("\\"));
  return idx >= 0 ? file.slice(idx + 1) || file : file;
}

export function formatFileLineLabel(
  file: string,
  line?: number,
  endLine?: number,
): string {
  const base = fileBasename(file);
  if (typeof line !== "number" || line <= 0) {
    return base;
  }
  if (typeof endLine === "number" && endLine > line) {
    return `${base}:${line}-${endLine}`;
  }
  return `${base}:${line}`;
}

export function coordinateKey(coord: Coordinate): string {
  const surface = coord.surface ?? "";
  switch (coord.kind) {
    case "symbol":
      return `symbol:${surface}:${coord.changesMode ?? ""}:${coord.id}`;
    case "group":
      return `group:${surface}:${coord.id}`;
    case "section":
      return `section:${surface}:${coord.section}`;
    case "hunk":
      return `hunk:${surface}:${coord.file}:${coord.lineStart}:${coord.lineEnd ?? ""}`;
    case "file":
      return `file:${surface}:${coord.changesMode ?? ""}:${coord.file}:${coord.line ?? ""}`;
    case "file_section":
      return `file_section:${surface}:${coord.file}`;
    case "task":
      return `task:${coord.taskId}`;
  }
}

export function pushTrailEntry(
  state: TrailState,
  coordinate: Coordinate,
): TrailState {
  const key = coordinateKey(coordinate);
  const current = state.index >= 0 ? state.entries[state.index] : undefined;
  if (current && coordinateKey(current.coordinate) === key) {
    // Keep position stable and refresh label/metadata in place when identical.
    if (
      current.label === coordinate.label &&
      current.coordinate.surface === coordinate.surface
    ) {
      return state;
    }
    const entries = state.entries.slice();
    entries[state.index] = {
      ...current,
      coordinate,
      label: coordinate.label,
    };
    return { ...state, entries };
  }

  const base = state.index >= 0 ? state.entries.slice(0, state.index + 1) : [];
  const nextEntry: TrailEntry = {
    id: state.nextId,
    coordinate,
    label: coordinate.label,
  };
  base.push(nextEntry);

  const overflow = Math.max(0, base.length - MAX_TRAIL_ENTRIES);
  const entries = overflow > 0 ? base.slice(overflow) : base;

  return {
    entries,
    index: entries.length - 1,
    nextId: state.nextId + 1,
  };
}

export function stepTrailBack(state: TrailState): {
  state: TrailState;
  entry: TrailEntry | null;
} {
  if (state.index <= 0) {
    return { state, entry: null };
  }
  const index = state.index - 1;
  return {
    state: { ...state, index },
    entry: state.entries[index] ?? null,
  };
}

export function stepTrailForward(state: TrailState): {
  state: TrailState;
  entry: TrailEntry | null;
} {
  if (state.index < 0 || state.index >= state.entries.length - 1) {
    return { state, entry: null };
  }
  const index = state.index + 1;
  return {
    state: { ...state, index },
    entry: state.entries[index] ?? null,
  };
}

export function jumpToTrailIndex(
  state: TrailState,
  targetIndex: number,
): { state: TrailState; entry: TrailEntry | null } {
  if (targetIndex < 0 || targetIndex >= state.entries.length) {
    return { state, entry: null };
  }
  if (targetIndex === state.index) {
    return { state, entry: state.entries[targetIndex] ?? null };
  }
  return {
    state: { ...state, index: targetIndex },
    entry: state.entries[targetIndex] ?? null,
  };
}

export function activeTrailEntry(state: TrailState): TrailEntry | null {
  if (state.index < 0 || state.index >= state.entries.length) {
    return null;
  }
  return state.entries[state.index] ?? null;
}
