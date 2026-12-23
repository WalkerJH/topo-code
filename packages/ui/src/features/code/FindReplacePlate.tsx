import { ChevronDown, ChevronUp, X } from "lucide-react";
import type React from "react";
import { useEffect, useRef } from "react";
import { Chevron } from "../../primitives/Chevron";
import { ICON_SIZE } from "../../tokens";
import styles from "./FindReplacePlate.module.css";

export interface FindReplacePlateProps {
  showReplace: boolean;
  findText: string;
  replaceText: string;
  caseSensitive: boolean;
  wholeWord: boolean;
  regexp: boolean;
  valid: boolean;
  readOnly: boolean;
  matchCount: number;
  matchCapped: boolean;
  activeMatchIndex: number;
  focusFindSeq: number;
  focusReplaceSeq: number;
  onToggleReplace: () => void;
  onFindChange: (value: string) => void;
  onReplaceChange: (value: string) => void;
  onToggleCaseSensitive: () => void;
  onToggleWholeWord: () => void;
  onToggleRegexp: () => void;
  onFindNext: () => void;
  onFindPrevious: () => void;
  onReplaceNext: () => void;
  onReplaceAll: () => void;
  onClose: () => void;
}

export const FindReplacePlate: React.FC<FindReplacePlateProps> = ({
  showReplace,
  findText,
  replaceText,
  caseSensitive,
  wholeWord,
  regexp,
  valid,
  readOnly,
  matchCount,
  matchCapped,
  activeMatchIndex,
  focusFindSeq,
  focusReplaceSeq,
  onToggleReplace,
  onFindChange,
  onReplaceChange,
  onToggleCaseSensitive,
  onToggleWholeWord,
  onToggleRegexp,
  onFindNext,
  onFindPrevious,
  onReplaceNext,
  onReplaceAll,
  onClose,
}) => {
  const findInputRef = useRef<HTMLInputElement | null>(null);
  const replaceInputRef = useRef<HTMLInputElement | null>(null);
  const lastFocusFindSeqRef = useRef<number | null>(null);
  const lastFocusReplaceSeqRef = useRef<number>(0);

  useEffect(() => {
    if (lastFocusFindSeqRef.current === focusFindSeq) return;
    lastFocusFindSeqRef.current = focusFindSeq;
    const input = findInputRef.current;
    if (!input) return;
    input.focus();
    input.select();
  }, [focusFindSeq]);

  useEffect(() => {
    if (!showReplace || focusReplaceSeq === lastFocusReplaceSeqRef.current) {
      return;
    }
    lastFocusReplaceSeqRef.current = focusReplaceSeq;
    const input = replaceInputRef.current;
    if (!input) return;
    input.focus();
    input.select();
  }, [showReplace, focusReplaceSeq]);

  const hasQuery = findText.length > 0;
  const isInvalid = hasQuery && !valid;
  const noMatches = hasQuery && valid && matchCount === 0;
  const canStep = hasQuery && valid && matchCount > 0;
  const canReplace = !readOnly && canStep;

  let countLabel = "";
  if (isInvalid) {
    countLabel = "Invalid";
  } else if (hasQuery) {
    const totalLabel = matchCapped ? `${matchCount}+` : String(matchCount);
    const activeLabel = activeMatchIndex > 0 ? String(activeMatchIndex) : "0";
    countLabel = `${activeLabel} / ${totalLabel}`;
  }

  const handlePlateKeyDown = (event: React.KeyboardEvent) => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      onClose();
      return;
    }
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "f") {
      event.preventDefault();
      event.stopPropagation();
      findInputRef.current?.focus();
      findInputRef.current?.select();
      return;
    }
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "h") {
      event.preventDefault();
      event.stopPropagation();
      if (!showReplace) {
        onToggleReplace();
      }
      replaceInputRef.current?.focus();
      replaceInputRef.current?.select();
    }
  };

  return (
    <search
      className={styles.plate}
      aria-label="Find and replace in file"
      onKeyDown={handlePlateKeyDown}
    >
      <div className={styles.row}>
        <button
          type="button"
          className={styles.expandBtn}
          aria-label={showReplace ? "Hide replace" : "Show replace"}
          aria-expanded={showReplace}
          title={showReplace ? "Hide replace" : "Show replace (Ctrl/Cmd+H)"}
          onClick={onToggleReplace}
        >
          <Chevron open={showReplace} />
        </button>

        <div
          className={`${styles.inputWell} ${isInvalid ? styles.inputWellInvalid : ""}`}
        >
          <input
            ref={findInputRef}
            type="text"
            className={styles.input}
            value={findText}
            placeholder="Find"
            aria-label="Find"
            aria-invalid={isInvalid || undefined}
            spellCheck={false}
            autoComplete="off"
            onChange={(event) => onFindChange(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                event.preventDefault();
                if (event.shiftKey) {
                  onFindPrevious();
                } else {
                  onFindNext();
                }
              }
            }}
          />
          <fieldset className={styles.flags} aria-label="Search options">
            <button
              type="button"
              className={styles.flagBtn}
              aria-pressed={caseSensitive}
              title="Match case"
              onClick={onToggleCaseSensitive}
            >
              Aa
            </button>
            <button
              type="button"
              className={styles.flagBtn}
              aria-pressed={wholeWord}
              title="Match whole word"
              onClick={onToggleWholeWord}
            >
              ab
            </button>
            <button
              type="button"
              className={styles.flagBtn}
              aria-pressed={regexp}
              title="Use regular expression"
              onClick={onToggleRegexp}
            >
              .*
            </button>
          </fieldset>
        </div>

        <span
          className={`${styles.matchCount} ${isInvalid || noMatches ? styles.matchCountEmpty : ""}`}
          aria-live="polite"
        >
          {countLabel}
        </span>

        <div className={styles.navGroup}>
          <button
            type="button"
            className={styles.iconBtn}
            aria-label="Previous match"
            title="Previous match (Shift+Enter)"
            disabled={!canStep}
            onClick={onFindPrevious}
          >
            <ChevronUp size={ICON_SIZE.sm} aria-hidden="true" />
          </button>
          <button
            type="button"
            className={styles.iconBtn}
            aria-label="Next match"
            title="Next match (Enter)"
            disabled={!canStep}
            onClick={onFindNext}
          >
            <ChevronDown size={ICON_SIZE.sm} aria-hidden="true" />
          </button>
          <button
            type="button"
            className={styles.iconBtn}
            aria-label="Close find"
            title="Close (Escape)"
            onClick={onClose}
          >
            <X size={ICON_SIZE.sm} aria-hidden="true" />
          </button>
        </div>
      </div>

      {showReplace && (
        <div className={styles.row}>
          <span className={styles.expandSpacer} aria-hidden="true" />
          <div className={styles.inputWell}>
            <input
              ref={replaceInputRef}
              type="text"
              className={styles.input}
              value={replaceText}
              placeholder={readOnly ? "Read only" : "Replace"}
              aria-label="Replace"
              disabled={readOnly}
              spellCheck={false}
              autoComplete="off"
              onChange={(event) => onReplaceChange(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter") {
                  event.preventDefault();
                  if (event.metaKey || event.ctrlKey) {
                    onReplaceAll();
                  } else {
                    onReplaceNext();
                  }
                }
              }}
            />
          </div>
          <div className={styles.replaceActions}>
            <button
              type="button"
              className={styles.actionBtn}
              disabled={!canReplace}
              title="Replace current match (Enter)"
              onClick={onReplaceNext}
            >
              Replace
            </button>
            <button
              type="button"
              className={styles.actionBtn}
              disabled={!canReplace}
              title="Replace all matches (Ctrl/Cmd+Enter)"
              onClick={onReplaceAll}
            >
              All
            </button>
          </div>
        </div>
      )}
    </search>
  );
};
