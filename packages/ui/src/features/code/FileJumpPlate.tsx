import {
  CircleAlert,
  FileCode2,
  FileText,
  Loader2,
  Search,
} from "lucide-react";
import type React from "react";
import { useEffect, useId, useMemo, useRef, useState } from "react";
import type { RepoFileEntry } from "../../client";
import { Button } from "../../primitives/Button";
import { ICON_SIZE } from "../../tokens";
import styles from "./FileJumpPlate.module.css";
import {
  fileJumpShortcutHint,
  type OpenFileEntry,
  rankFileJump,
} from "./fileJump";

export interface FileJumpPlateProps {
  files: RepoFileEntry[];
  openFiles: OpenFileEntry[];
  contextFile: string | null;
  loading: boolean;
  error: string | null;
  truncated: boolean;
  onOpen: (path: string) => void;
  onClose: () => void;
  onRetry?: () => void;
}

function renderHighlighted(
  text: string,
  offset: number,
  indices: Set<number>,
): React.ReactNode {
  if (text.length === 0) return null;
  if (indices.size === 0) return text;
  const parts: React.ReactNode[] = [];
  let runStart = 0;
  let runMatched = indices.has(offset);
  for (let i = 1; i <= text.length; i += 1) {
    const matched = i < text.length && indices.has(offset + i);
    if (i === text.length || matched !== runMatched) {
      const segment = text.slice(runStart, i);
      parts.push(
        runMatched ? (
          <mark key={runStart} className={styles.match}>
            {segment}
          </mark>
        ) : (
          <span key={runStart}>{segment}</span>
        ),
      );
      runStart = i;
      runMatched = matched;
    }
  }
  return parts;
}

export const FileJumpPlate: React.FC<FileJumpPlateProps> = ({
  files,
  openFiles,
  contextFile,
  loading,
  error,
  truncated,
  onOpen,
  onClose,
  onRetry,
}) => {
  const [query, setQuery] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const listboxId = useId();
  const optionId = (index: number) => `${listboxId}-option-${index}`;

  const ranking = useMemo(
    () => rankFileJump(files, openFiles, query, contextFile),
    [files, openFiles, query, contextFile],
  );
  const results = ranking.results;
  const hasQuery = query.trim().length > 0;
  const activeOptionId =
    results.length > 0
      ? optionId(Math.min(activeIndex, results.length - 1))
      : undefined;

  useEffect(() => {
    inputRef.current?.focus();
  }, []);

  useEffect(() => {
    if (activeIndex >= results.length) {
      setActiveIndex(results.length > 0 ? results.length - 1 : 0);
    }
  }, [activeIndex, results.length]);

  useEffect(() => {
    void activeIndex;
    void results;
    const active = listRef.current?.querySelector<HTMLElement>(
      '[data-active="true"]',
    );
    active?.scrollIntoView({ block: "nearest" });
  }, [activeIndex, results]);

  const handleKeyDown = (event: React.KeyboardEvent<HTMLInputElement>) => {
    if (event.nativeEvent.isComposing) return;
    // Keep typing in the jump input from reaching global workspace shortcuts.
    event.stopPropagation();
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      onClose();
      return;
    }
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      if (results.length === 0) return;
      event.preventDefault();
      setActiveIndex((index) => {
        const current = Math.min(index, results.length - 1);
        if (event.key === "ArrowDown") return (current + 1) % results.length;
        return (current - 1 + results.length) % results.length;
      });
      return;
    }
    if (event.key === "Enter") {
      const target = results[Math.min(activeIndex, results.length - 1)];
      if (!target) return;
      event.preventDefault();
      event.stopPropagation();
      onOpen(target.path);
      return;
    }
    if (event.key === "Tab") {
      event.preventDefault();
    }
  };

  const rows: React.ReactNode[] = [];
  let lastGroup: "open" | "files" | null = null;
  results.forEach((result, index) => {
    if (!hasQuery) {
      const group = result.open ? "open" : "files";
      if (group !== lastGroup) {
        rows.push(
          <div
            key={`group-${group}`}
            aria-hidden="true"
            className={styles.groupLabel}
          >
            {group === "open" ? "Open tabs" : "Files"}
          </div>,
        );
        lastGroup = group;
      }
    }
    const basenameStart = result.path.lastIndexOf("/") + 1;
    const dirPart = result.path.slice(0, basenameStart);
    const basePart = result.path.slice(basenameStart);
    const indices = new Set(result.matchIndices);
    const isActive = index === Math.min(activeIndex, results.length - 1);
    rows.push(
      <button
        key={result.path}
        type="button"
        id={optionId(index)}
        role="option"
        aria-selected={isActive}
        data-active={isActive ? "true" : undefined}
        className={`${styles.option} ${isActive ? styles.optionActive : ""}`}
        onMouseDown={(event) => event.preventDefault()}
        onMouseEnter={() => setActiveIndex(index)}
        onClick={() => onOpen(result.path)}
      >
        <span className={styles.fileIcon}>
          {result.language ? (
            <FileCode2 size={ICON_SIZE.xs} aria-hidden="true" />
          ) : (
            <FileText size={ICON_SIZE.xs} aria-hidden="true" />
          )}
        </span>
        <span className={styles.path}>
          <span className={styles.pathDir}>
            {renderHighlighted(dirPart, 0, indices)}
          </span>
          <span className={styles.pathBase}>
            {renderHighlighted(basePart, basenameStart, indices)}
          </span>
        </span>
        {result.dirty && (
          <span
            className={styles.dirtyDot}
            role="img"
            title="Unsaved changes"
            aria-label="Unsaved changes"
          />
        )}
        {hasQuery && result.open && (
          <span className={styles.openTag}>open</span>
        )}
      </button>,
    );
  });

  const countLabel = `${ranking.totalMatches} ${
    ranking.totalMatches === 1 ? "file" : "files"
  }`;
  const shownSuffix =
    results.length < ranking.totalMatches ? ` · showing ${results.length}` : "";
  const truncatedSuffix = truncated ? " · list truncated" : "";

  return (
    <div className={styles.layer}>
      <button
        type="button"
        className={styles.backdrop}
        aria-label="Close jump to file"
        tabIndex={-1}
        onClick={onClose}
      />
      <div className={styles.plate} role="dialog" aria-label="Jump to file">
        <div className={styles.inputWell}>
          <Search
            size={ICON_SIZE.xs}
            className={styles.searchIcon}
            aria-hidden="true"
          />
          <input
            ref={inputRef}
            className={styles.input}
            value={query}
            onChange={(event) => {
              setQuery(event.target.value);
              setActiveIndex(0);
            }}
            onKeyDown={handleKeyDown}
            placeholder="Jump to file by name or path"
            role="combobox"
            aria-expanded={results.length > 0}
            aria-controls={listboxId}
            aria-activedescendant={activeOptionId}
            aria-autocomplete="list"
            autoComplete="off"
            spellCheck={false}
          />
          <kbd className={styles.shortcutHint}>{fileJumpShortcutHint()}</kbd>
        </div>
        {error && files.length === 0 ? (
          <div className={styles.messageRow}>
            <CircleAlert
              size={ICON_SIZE.xs}
              className={styles.errorIcon}
              aria-hidden="true"
            />
            <span className={styles.errorText}>{error}</span>
            {onRetry && (
              <Button size="xs" variant="ghost" onClick={onRetry}>
                Retry
              </Button>
            )}
          </div>
        ) : loading && files.length === 0 ? (
          <div className={styles.messageRow}>
            <Loader2
              size={ICON_SIZE.xs}
              className={styles.spinner}
              aria-hidden="true"
            />
            <span>Loading files…</span>
          </div>
        ) : results.length === 0 ? (
          <div className={styles.messageRow}>
            <span>{hasQuery ? "No matching files" : "No files"}</span>
          </div>
        ) : (
          <div
            ref={listRef}
            id={listboxId}
            role="listbox"
            aria-label="Files"
            className={styles.list}
          >
            {rows}
          </div>
        )}
        <div className={styles.footer}>
          <span className={styles.count}>
            {countLabel}
            {shownSuffix}
            {truncatedSuffix}
          </span>
          <span className={styles.keysHint}>
            ↑↓ navigate · Enter open · Esc close
          </span>
        </div>
      </div>
    </div>
  );
};
