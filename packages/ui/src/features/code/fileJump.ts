import type { RepoFileEntry } from "../../client";

export interface OpenFileEntry {
  path: string;
  dirty: boolean;
}

export interface FileJumpResult {
  path: string;
  language: string | null;
  open: boolean;
  dirty: boolean;
  matchIndices: number[];
}

export interface FileJumpRanking {
  results: FileJumpResult[];
  totalMatches: number;
}

export const MAX_FILE_JUMP_RESULTS = 60;

const OPEN_TAB_BOOST = 120;
const BASENAME_MATCH_BOOST = 60;
const EXACT_BASENAME_BOOST = 1000;
const BASENAME_PREFIX_BOOST = 400;

export function fileJumpShortcutHint(): string {
  const platform =
    typeof navigator !== "undefined"
      ? `${navigator.platform ?? ""} ${navigator.userAgent ?? ""}`
      : "";
  return /mac|iphone|ipad|ipod/i.test(platform) ? "⌘P" : "Ctrl+P";
}

function basenameStartOf(path: string): number {
  return path.lastIndexOf("/") + 1;
}

interface TokenMatch {
  score: number;
  indices: number[];
}

function matchTokenRange(
  path: string,
  lowerPath: string,
  token: string,
  start: number,
  end: number,
  basenameStart: number,
): TokenMatch | null {
  let tokenIndex = 0;
  let prev = -2;
  let score = 0;
  const indices: number[] = [];
  for (let i = start; i < end && tokenIndex < token.length; i += 1) {
    if (lowerPath[i] !== token[tokenIndex]) continue;
    score += 10;
    if (i === basenameStart) {
      score += 24;
    } else if (i === 0 || path[i - 1] === "/") {
      score += 18;
    } else if (
      path[i - 1] === "." ||
      path[i - 1] === "_" ||
      path[i - 1] === "-"
    ) {
      score += 12;
    }
    if (i >= basenameStart) score += 6;
    if (i === prev + 1) score += 10;
    indices.push(i);
    prev = i;
    tokenIndex += 1;
  }
  return tokenIndex === token.length ? { score, indices } : null;
}

function scorePath(
  path: string,
  tokens: string[],
  isOpen: boolean,
): { score: number; indices: number[] } | null {
  const lowerPath = path.toLowerCase();
  const basenameStart = basenameStartOf(path);
  let score = 0;
  const indices = new Set<number>();
  for (const token of tokens) {
    const inBasename = matchTokenRange(
      path,
      lowerPath,
      token,
      basenameStart,
      path.length,
      basenameStart,
    );
    const match = inBasename
      ? {
          score: inBasename.score + BASENAME_MATCH_BOOST,
          indices: inBasename.indices,
        }
      : matchTokenRange(path, lowerPath, token, 0, path.length, basenameStart);
    if (!match) return null;
    score += match.score;
    for (const index of match.indices) indices.add(index);
  }
  if (tokens.length === 1) {
    const token = tokens[0];
    const lowerBase = lowerPath.slice(basenameStart);
    const dot = lowerBase.lastIndexOf(".");
    const stem = dot > 0 ? lowerBase.slice(0, dot) : lowerBase;
    if (lowerBase === token || stem === token) {
      score += EXACT_BASENAME_BOOST;
    } else if (lowerBase.startsWith(token) || stem.startsWith(token)) {
      score += BASENAME_PREFIX_BOOST;
    }
  }
  if (isOpen) score += OPEN_TAB_BOOST;
  return { score, indices: Array.from(indices).sort((a, b) => a - b) };
}

function directorySegments(path: string): string[] {
  const slash = path.lastIndexOf("/");
  if (slash < 0) return [];
  const dir = path.slice(0, slash);
  return dir ? dir.split("/") : [];
}

function proximityScore(path: string, contextSegments: string[]): number {
  const segments = directorySegments(path);
  let common = 0;
  while (
    common < contextSegments.length &&
    common < segments.length &&
    contextSegments[common] === segments[common]
  ) {
    common += 1;
  }
  const sameDirectory =
    common === contextSegments.length && common === segments.length;
  return (
    (sameDirectory ? 100_000 : 0) +
    common * 100 -
    Math.abs(contextSegments.length - segments.length)
  );
}

function comparePaths(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0;
}

/**
 * Ranks repository files for the jump plate.
 *
 * - Empty query: open tabs first in tab order, then remaining files by proximity
 *   to `contextFile` (same directory first, then deepest shared prefix, then path).
 * - Non-empty query: fuzzy subsequence match across whitespace-separated tokens;
 *   basename matches outrank directory matches and matching open tabs get a boost.
 */
export function rankFileJump(
  files: RepoFileEntry[],
  openFiles: OpenFileEntry[],
  query: string,
  contextFile: string | null,
): FileJumpRanking {
  const allFiles = new Map<string, RepoFileEntry>();
  for (const file of files) {
    allFiles.set(file.path, file);
  }
  const openByPath = new Map<string, OpenFileEntry>();
  for (const open of openFiles) {
    openByPath.set(open.path, open);
    if (!allFiles.has(open.path)) {
      allFiles.set(open.path, { path: open.path, language: null });
    }
  }

  const tokens = query.trim().toLowerCase().split(/\s+/).filter(Boolean);

  if (tokens.length === 0) {
    const contextSegments = contextFile ? directorySegments(contextFile) : [];
    const openResults: FileJumpResult[] = [];
    const seenOpen = new Set<string>();
    for (const open of openFiles) {
      if (seenOpen.has(open.path)) continue;
      seenOpen.add(open.path);
      const entry = allFiles.get(open.path);
      openResults.push({
        path: open.path,
        language: entry?.language ?? null,
        open: true,
        dirty: open.dirty,
        matchIndices: [],
      });
    }
    const rest = Array.from(allFiles.values())
      .filter((file) => !seenOpen.has(file.path))
      .map((file) => ({
        file,
        proximity: contextSegments.length
          ? proximityScore(file.path, contextSegments)
          : 0,
      }))
      .sort(
        (a, b) =>
          b.proximity - a.proximity || comparePaths(a.file.path, b.file.path),
      );
    const restResults: FileJumpResult[] = rest.map(({ file }) => ({
      path: file.path,
      language: file.language ?? null,
      open: false,
      dirty: false,
      matchIndices: [],
    }));
    const combined = [...openResults, ...restResults];
    return {
      results: combined.slice(0, MAX_FILE_JUMP_RESULTS),
      totalMatches: combined.length,
    };
  }

  const scored: { result: FileJumpResult; score: number }[] = [];
  for (const file of allFiles.values()) {
    const open = openByPath.get(file.path);
    const match = scorePath(file.path, tokens, Boolean(open));
    if (!match) continue;
    scored.push({
      result: {
        path: file.path,
        language: file.language ?? null,
        open: Boolean(open),
        dirty: open?.dirty ?? false,
        matchIndices: match.indices,
      },
      score: match.score,
    });
  }
  scored.sort(
    (a, b) =>
      b.score - a.score ||
      a.result.path.length - b.result.path.length ||
      comparePaths(a.result.path, b.result.path),
  );
  return {
    results: scored.slice(0, MAX_FILE_JUMP_RESULTS).map((item) => item.result),
    totalMatches: scored.length,
  };
}
