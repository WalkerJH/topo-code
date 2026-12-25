import { Loader2, Replace, X } from "lucide-react";
import type React from "react";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  type ReplacedFileEntry,
  replaceInRepoFiles,
  type SearchFileResult,
  type SearchLineMatch,
  type SearchMatchSpan,
  searchRepoFiles,
} from "../../client";
import { Chevron } from "../../primitives/Chevron";
import { ICON_SIZE } from "../../tokens";
import styles from "./ProjectSearchPanel.module.css";

export interface OpenTabReplaceQuery {
  query: string;
  replacement: string;
  caseSensitive: boolean;
  wholeWord: boolean;
  regexp: boolean;
  lines: number[];
}

export interface ProjectSearchPanelProps {
  repoRoot: string;
  focusSeq: number;
  expandReplaceSeq?: number;
  seedQuery?: { text: string; seq: number } | null;
  dirtyOpenFiles: Set<string>;
  onNavigate: (file: string, line: number) => void;
  onDiskFileReplaced: (entry: ReplacedFileEntry) => void;
  onReplaceDirtyTab: (file: string, req: OpenTabReplaceQuery) => number;
}

const DEBOUNCE_MS = 220;
const LOADING_INDICATOR_DELAY_MS = 200;
const MAX_MATCHES = 1000;
const SNIPPET_LEAD_CHARS = 24;

function splitFilePath(file: string): { base: string; dir: string } {
  const idx = file.lastIndexOf("/");
  if (idx < 0) return { base: file, dir: "" };
  return { base: file.slice(idx + 1), dir: file.slice(0, idx) };
}

function escapeRegExp(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function previewReplacement(
  matched: string,
  opts: {
    query: string;
    replacement: string;
    caseSensitive: boolean;
    wholeWord: boolean;
    regexp: boolean;
  },
): string {
  if (!opts.regexp) return opts.replacement;
  try {
    const flags = opts.caseSensitive ? "" : "i";
    const source = opts.wholeWord ? `\\b(?:${opts.query})\\b` : opts.query;
    const re = new RegExp(source, flags);
    return matched.replace(re, opts.replacement);
  } catch {
    return opts.replacement;
  }
}

function renderHighlightedLine(
  text: string,
  spans: SearchMatchSpan[],
  replacePreview: {
    query: string;
    replacement: string;
    caseSensitive: boolean;
    wholeWord: boolean;
    regexp: boolean;
  } | null,
) {
  if (spans.length === 0) return text;
  const firstStart = spans[0].start;
  let offset = 0;
  const leadingTrim = text.length - text.trimStart().length;
  if (firstStart > leadingTrim + SNIPPET_LEAD_CHARS) {
    offset = firstStart - SNIPPET_LEAD_CHARS;
  } else {
    offset = leadingTrim;
  }
  const nodes: React.ReactNode[] = [];
  if (offset > leadingTrim) {
    nodes.push("…");
  }
  let cursor = offset;
  for (let i = 0; i < spans.length; i += 1) {
    const span = spans[i];
    if (span.end <= cursor) continue;
    const start = Math.max(span.start, cursor);
    if (start > cursor) {
      nodes.push(text.slice(cursor, start));
    }
    const matched = text.slice(start, span.end);
    if (replacePreview) {
      const nextText = previewReplacement(matched, replacePreview);
      nodes.push(
        <span key={`${span.start}-${span.end}-${i}`}>
          <span className={styles.matchDel}>{matched}</span>
          {nextText.length > 0 && (
            <span className={styles.matchAdd}>{nextText}</span>
          )}
        </span>,
      );
    } else {
      nodes.push(
        <mark
          key={`${span.start}-${span.end}-${i}`}
          className={styles.matchMark}
        >
          {matched}
        </mark>,
      );
    }
    cursor = span.end;
  }
  if (cursor < text.length) {
    nodes.push(text.slice(cursor));
  }
  return nodes;
}

export const ProjectSearchPanel: React.FC<ProjectSearchPanelProps> = ({
  repoRoot,
  focusSeq,
  expandReplaceSeq = 0,
  seedQuery,
  dirtyOpenFiles,
  onNavigate,
  onDiskFileReplaced,
  onReplaceDirtyTab,
}) => {
  const inputRef = useRef<HTMLInputElement | null>(null);
  const replaceInputRef = useRef<HTMLInputElement | null>(null);
  const lastFocusSeqRef = useRef<number | null>(null);
  const lastExpandReplaceSeqRef = useRef<number>(0);
  const abortRef = useRef<AbortController | null>(null);

  const [prevSeedSeq, setPrevSeedSeq] = useState<number | null>(
    seedQuery?.seq ?? null,
  );
  const [prevExpandReplaceSeq, setPrevExpandReplaceSeq] =
    useState<number>(expandReplaceSeq);
  const [query, setQuery] = useState(() => seedQuery?.text ?? "");
  const [replaceText, setReplaceText] = useState("");
  const [showReplace, setShowReplace] = useState(() => expandReplaceSeq > 0);
  const [caseSensitive, setCaseSensitive] = useState(false);
  const [wholeWord, setWholeWord] = useState(false);
  const [regexp, setRegexp] = useState(false);
  const [filtersOpen, setFiltersOpen] = useState(false);
  const [includeGlob, setIncludeGlob] = useState("");
  const [excludeGlob, setExcludeGlob] = useState("");

  if (seedQuery && seedQuery.seq !== prevSeedSeq) {
    setPrevSeedSeq(seedQuery.seq);
    if (seedQuery.text) {
      setQuery(seedQuery.text);
    }
  }

  if (expandReplaceSeq !== prevExpandReplaceSeq) {
    setPrevExpandReplaceSeq(expandReplaceSeq);
    setShowReplace(true);
  }

  const [loading, setLoading] = useState(false);
  const [loadingDelayed, setLoadingDelayed] = useState(false);
  const [replacing, setReplacing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [receipt, setReceipt] = useState<string | null>(null);
  const [armedConfirm, setArmedConfirm] = useState(false);
  const [results, setResults] = useState<SearchFileResult[]>([]);
  const [truncated, setTruncated] = useState(false);
  const [hasSearched, setHasSearched] = useState(false);
  const [collapsedFiles, setCollapsedFiles] = useState<Set<string>>(
    () => new Set(),
  );

  useEffect(() => {
    if (lastFocusSeqRef.current === focusSeq) return;
    lastFocusSeqRef.current = focusSeq;
    const input = inputRef.current;
    if (!input) return;
    input.focus();
    input.select();
  }, [focusSeq]);

  useEffect(() => {
    if (expandReplaceSeq === lastExpandReplaceSeqRef.current) return;
    lastExpandReplaceSeqRef.current = expandReplaceSeq;
    replaceInputRef.current?.focus();
    replaceInputRef.current?.select();
  }, [expandReplaceSeq]);

  const runSearch = useCallback(
    async (
      q: string,
      opts: {
        caseSensitive: boolean;
        wholeWord: boolean;
        regexp: boolean;
        include: string;
        exclude: string;
      },
    ) => {
      abortRef.current?.abort();
      setArmedConfirm(false);
      if (!q) {
        setLoading(false);
        setError(null);
        setResults([]);
        setTruncated(false);
        setHasSearched(false);
        return;
      }

      const controller = new AbortController();
      abortRef.current = controller;
      setLoading(true);
      setError(null);

      try {
        const res = await searchRepoFiles(
          {
            repo: repoRoot,
            query: q,
            case_sensitive: opts.caseSensitive,
            whole_word: opts.wholeWord,
            regex: opts.regexp,
            include: opts.include.trim() || undefined,
            exclude: opts.exclude.trim() || undefined,
            max_matches: MAX_MATCHES,
          },
          controller.signal,
        );
        if (controller.signal.aborted) return;
        setResults(res.files);
        setTruncated(res.truncated);
        setHasSearched(true);
        setCollapsedFiles(new Set());
      } catch (err) {
        if (controller.signal.aborted) return;
        const message =
          err instanceof Error ? err.message : "Project search failed";
        setError(message);
        setResults([]);
        setTruncated(false);
        setHasSearched(true);
      } finally {
        if (!controller.signal.aborted) {
          setLoading(false);
        }
      }
    },
    [repoRoot],
  );

  useEffect(() => {
    const timer = window.setTimeout(() => {
      void runSearch(query, {
        caseSensitive,
        wholeWord,
        regexp,
        include: includeGlob,
        exclude: excludeGlob,
      });
    }, DEBOUNCE_MS);
    return () => {
      window.clearTimeout(timer);
    };
  }, [
    query,
    caseSensitive,
    wholeWord,
    regexp,
    includeGlob,
    excludeGlob,
    runSearch,
  ]);

  useEffect(() => {
    if (!loading) {
      setLoadingDelayed(false);
      return;
    }
    const timer = window.setTimeout(() => {
      setLoadingDelayed(true);
    }, LOADING_INDICATOR_DELAY_MS);
    return () => {
      window.clearTimeout(timer);
    };
  }, [loading]);

  useEffect(() => {
    return () => {
      abortRef.current?.abort();
    };
  }, []);

  const toggleFileCollapsed = (file: string) => {
    setCollapsedFiles((prev) => {
      const next = new Set(prev);
      if (next.has(file)) {
        next.delete(file);
      } else {
        next.add(file);
      }
      return next;
    });
  };

  const dismissFile = (file: string) => {
    setArmedConfirm(false);
    setResults((prev) => prev.filter((item) => item.file !== file));
  };

  const dismissLine = (file: string, lineNo: number) => {
    setArmedConfirm(false);
    setResults((prev) =>
      prev
        .map((item) =>
          item.file === file
            ? { ...item, lines: item.lines.filter((l) => l.line !== lineNo) }
            : item,
        )
        .filter((item) => item.lines.length > 0),
    );
  };

  const executeReplace = useCallback(
    async (targets: SearchFileResult[]) => {
      if (!query || targets.length === 0 || replacing) return;
      setArmedConfirm(false);
      setReplacing(true);
      setError(null);
      setReceipt(null);

      let replacedCount = 0;
      let replacedFiles = 0;
      const doneFiles = new Set<string>();
      const conflictMessages: string[] = [];

      const diskTargets: SearchFileResult[] = [];
      for (const target of targets) {
        if (dirtyOpenFiles.has(target.file)) {
          const count = onReplaceDirtyTab(target.file, {
            query,
            replacement: replaceText,
            caseSensitive,
            wholeWord,
            regexp,
            lines: target.lines.map((l) => l.line),
          });
          if (count > 0) {
            replacedCount += count;
            replacedFiles += 1;
            doneFiles.add(target.file);
          }
        } else {
          diskTargets.push(target);
        }
      }

      if (diskTargets.length > 0) {
        try {
          const res = await replaceInRepoFiles({
            repo: repoRoot,
            query,
            replacement: replaceText,
            case_sensitive: caseSensitive,
            whole_word: wholeWord,
            regex: regexp,
            files: diskTargets.map((item) => ({
              file: item.file,
              expected_hash: item.hash,
              lines: item.lines.map((l) => l.line),
            })),
          });
          for (const entry of res.replaced) {
            onDiskFileReplaced(entry);
            doneFiles.add(entry.file);
          }
          replacedCount += res.total_replaced;
          replacedFiles += res.total_files;
          for (const conflict of res.conflicts) {
            conflictMessages.push(`${conflict.file}: ${conflict.reason}`);
          }
          for (const skipped of res.skipped) {
            conflictMessages.push(`${skipped.file}: ${skipped.reason}`);
          }
        } catch (err) {
          setError(err instanceof Error ? err.message : "Replace failed");
        }
      }

      if (doneFiles.size > 0) {
        setResults((prev) => prev.filter((item) => !doneFiles.has(item.file)));
      }
      if (replacedFiles > 0) {
        setReceipt(
          `Replaced ${replacedCount} ${replacedCount === 1 ? "match" : "matches"} in ${replacedFiles} ${replacedFiles === 1 ? "file" : "files"}`,
        );
      }
      if (conflictMessages.length > 0) {
        setError(conflictMessages[0]);
      }
      setReplacing(false);
    },
    [
      query,
      replaceText,
      caseSensitive,
      wholeWord,
      regexp,
      replacing,
      dirtyOpenFiles,
      onReplaceDirtyTab,
      onDiskFileReplaced,
      repoRoot,
    ],
  );

  const handleReplaceAllClick = () => {
    if (results.length === 0 || !query || replacing) return;
    if (results.length > 1 && !armedConfirm) {
      setArmedConfirm(true);
      return;
    }
    void executeReplace(results);
  };

  const countFileMatches = (lines: SearchLineMatch[]) =>
    lines.reduce((acc, line) => acc + line.matches.length, 0);

  const totalMatches = results.reduce(
    (acc, file) => acc + countFileMatches(file.lines),
    0,
  );
  const totalFiles = results.length;
  const showLoading = loading && loadingDelayed;
  const hasFilters = Boolean(includeGlob.trim() || excludeGlob.trim());

  const replacePreviewOpts = showReplace
    ? {
        query: regexp ? query : escapeRegExp(query),
        replacement: replaceText,
        caseSensitive,
        wholeWord,
        regexp,
      }
    : null;

  return (
    <search
      className={styles.panel}
      aria-label="Project search and replace"
      onKeyDown={(event) => {
        if (event.key === "Escape" && armedConfirm) {
          event.stopPropagation();
          setArmedConfirm(false);
        }
      }}
    >
      <div className={styles.controls}>
        <div className={styles.searchRow}>
          <button
            type="button"
            className={styles.expandBtn}
            aria-label={showReplace ? "Hide replace" : "Show replace"}
            aria-expanded={showReplace}
            title={
              showReplace ? "Hide replace" : "Show replace (Ctrl/Cmd+Shift+H)"
            }
            onClick={() => {
              setShowReplace((v) => !v);
              setArmedConfirm(false);
            }}
          >
            <Chevron open={showReplace} />
          </button>

          <div
            className={`${styles.inputWell} ${error ? styles.inputWellInvalid : ""}`}
          >
            <input
              ref={inputRef}
              type="text"
              className={styles.input}
              value={query}
              placeholder="Search project"
              aria-label="Search across project"
              aria-invalid={error ? true : undefined}
              spellCheck={false}
              autoComplete="off"
              onChange={(event) => {
                setQuery(event.target.value);
                setReceipt(null);
              }}
              onKeyDown={(event) => {
                if (event.key === "Enter") {
                  event.preventDefault();
                  void runSearch(query, {
                    caseSensitive,
                    wholeWord,
                    regexp,
                    include: includeGlob,
                    exclude: excludeGlob,
                  });
                }
              }}
            />
            <fieldset className={styles.flags} aria-label="Search options">
              <button
                type="button"
                className={styles.flagBtn}
                aria-pressed={caseSensitive}
                title="Match case"
                onClick={() => setCaseSensitive((v) => !v)}
              >
                Aa
              </button>
              <button
                type="button"
                className={styles.flagBtn}
                aria-pressed={wholeWord}
                title="Match whole word"
                onClick={() => setWholeWord((v) => !v)}
              >
                ab
              </button>
              <button
                type="button"
                className={styles.flagBtn}
                aria-pressed={regexp}
                title="Use regular expression"
                onClick={() => setRegexp((v) => !v)}
              >
                .*
              </button>
            </fieldset>
          </div>
        </div>

        {showReplace && (
          <div className={styles.searchRow}>
            <span className={styles.expandSpacer} aria-hidden="true" />
            <div className={styles.inputWell}>
              <input
                ref={replaceInputRef}
                type="text"
                className={styles.input}
                value={replaceText}
                placeholder="Replace"
                aria-label="Replace across project"
                spellCheck={false}
                autoComplete="off"
                onChange={(event) => {
                  setReplaceText(event.target.value);
                  setArmedConfirm(false);
                }}
                onKeyDown={(event) => {
                  if (event.key === "Enter") {
                    event.preventDefault();
                    handleReplaceAllClick();
                  }
                }}
              />
            </div>
            <button
              type="button"
              className={`${styles.replaceAllBtn} ${armedConfirm ? styles.replaceAllArmed : ""}`}
              disabled={replacing || loading || !query || totalFiles === 0}
              onClick={handleReplaceAllClick}
              title={
                armedConfirm
                  ? "Click again to replace across all listed files"
                  : "Replace across all listed files"
              }
            >
              {replacing
                ? "…"
                : armedConfirm
                  ? `Confirm ${totalFiles}`
                  : "Replace All"}
            </button>
          </div>
        )}

        <button
          type="button"
          className={styles.filtersToggle}
          aria-expanded={filtersOpen}
          onClick={() => setFiltersOpen((v) => !v)}
        >
          <Chevron open={filtersOpen} />
          Filters
          {hasFilters && <span className={styles.filtersActiveDot} />}
        </button>

        {filtersOpen && (
          <div className={styles.filterFields}>
            <label className={styles.filterLabel}>
              <span>Include</span>
              <div className={styles.inputWell}>
                <input
                  type="text"
                  className={styles.input}
                  value={includeGlob}
                  placeholder="e.g. *.ts, src/**"
                  spellCheck={false}
                  autoComplete="off"
                  onChange={(event) => setIncludeGlob(event.target.value)}
                />
                {includeGlob && (
                  <button
                    type="button"
                    className={styles.flagBtn}
                    aria-label="Clear include filter"
                    onClick={() => setIncludeGlob("")}
                  >
                    <X size={ICON_SIZE.xs} aria-hidden="true" />
                  </button>
                )}
              </div>
            </label>
            <label className={styles.filterLabel}>
              <span>Exclude</span>
              <div className={styles.inputWell}>
                <input
                  type="text"
                  className={styles.input}
                  value={excludeGlob}
                  placeholder="e.g. dist/**, *.lock"
                  spellCheck={false}
                  autoComplete="off"
                  onChange={(event) => setExcludeGlob(event.target.value)}
                />
                {excludeGlob && (
                  <button
                    type="button"
                    className={styles.flagBtn}
                    aria-label="Clear exclude filter"
                    onClick={() => setExcludeGlob("")}
                  >
                    <X size={ICON_SIZE.xs} aria-hidden="true" />
                  </button>
                )}
              </div>
            </label>
          </div>
        )}

        <div className={styles.summary} aria-live="polite">
          {showLoading && (
            <>
              <Loader2
                size={ICON_SIZE.xs}
                className={styles.spinner}
                aria-hidden="true"
              />
              <span>Searching…</span>
            </>
          )}
          {!showLoading && error && (
            <span className={styles.summaryError}>{error}</span>
          )}
          {!showLoading && !error && receipt && (
            <span className={styles.summaryReceipt}>{receipt}</span>
          )}
          {!showLoading && !error && !receipt && hasSearched && (
            <>
              <span>
                {totalMatches} {totalMatches === 1 ? "match" : "matches"} ·{" "}
                {totalFiles} {totalFiles === 1 ? "file" : "files"}
              </span>
              {truncated && (
                <span className={styles.summaryTruncated}>capped</span>
              )}
            </>
          )}
        </div>
      </div>

      <div className={styles.results}>
        {!loading && !error && !query && (
          <div className={styles.empty}>
            Search text across project files. Results respect{" "}
            <code>.gitignore</code> and <code>.topoagentignore</code>.
          </div>
        )}
        {!loading &&
          !error &&
          hasSearched &&
          results.length === 0 &&
          !receipt && <div className={styles.empty}>No matches found.</div>}
        {results.map((fileResult) => {
          const isCollapsed = collapsedFiles.has(fileResult.file);
          const { base, dir } = splitFilePath(fileResult.file);
          const fileMatchCount = countFileMatches(fileResult.lines);
          return (
            <div key={fileResult.file} className={styles.fileGroup}>
              <div className={styles.fileHeaderRow}>
                <button
                  type="button"
                  className={styles.fileHeader}
                  aria-expanded={!isCollapsed}
                  title={fileResult.file}
                  onClick={() => toggleFileCollapsed(fileResult.file)}
                >
                  <Chevron open={!isCollapsed} />
                  <span className={styles.fileNameWrap}>
                    <span className={styles.fileBase}>{base}</span>
                    {dir && <span className={styles.fileDir}>{dir}</span>}
                  </span>
                  <span className={styles.fileCount}>{fileMatchCount}</span>
                </button>
                <div className={styles.rowHoverActions}>
                  {showReplace && (
                    <button
                      type="button"
                      className={styles.miniActionBtn}
                      title={`Replace in ${fileResult.file}`}
                      aria-label={`Replace in ${fileResult.file}`}
                      onClick={() => void executeReplace([fileResult])}
                    >
                      <Replace size={ICON_SIZE.xs} aria-hidden="true" />
                    </button>
                  )}
                  <button
                    type="button"
                    className={styles.miniActionBtn}
                    title={`Dismiss ${fileResult.file}`}
                    aria-label={`Dismiss ${fileResult.file}`}
                    onClick={() => dismissFile(fileResult.file)}
                  >
                    <X size={ICON_SIZE.xs} aria-hidden="true" />
                  </button>
                </div>
              </div>
              {!isCollapsed &&
                fileResult.lines.map((lineMatch) => (
                  <div
                    key={`${fileResult.file}:${lineMatch.line}`}
                    className={styles.lineRowWrap}
                  >
                    <button
                      type="button"
                      className={styles.lineRow}
                      title={`${fileResult.file}:${lineMatch.line}`}
                      onClick={() =>
                        onNavigate(fileResult.file, lineMatch.line)
                      }
                    >
                      <span className={styles.lineNo}>{lineMatch.line}</span>
                      <span className={styles.lineText}>
                        {renderHighlightedLine(
                          lineMatch.text,
                          lineMatch.matches,
                          replacePreviewOpts,
                        )}
                      </span>
                    </button>
                    <div className={styles.rowHoverActions}>
                      <button
                        type="button"
                        className={styles.miniActionBtn}
                        title={`Dismiss line ${lineMatch.line}`}
                        aria-label={`Dismiss line ${lineMatch.line}`}
                        onClick={() =>
                          dismissLine(fileResult.file, lineMatch.line)
                        }
                      >
                        <X size={ICON_SIZE.xs} aria-hidden="true" />
                      </button>
                    </div>
                  </div>
                ))}
            </div>
          );
        })}
      </div>
    </search>
  );
};
