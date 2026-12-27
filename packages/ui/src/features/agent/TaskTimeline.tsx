import { Check } from "lucide-react";
import type React from "react";
import { useState } from "react";
import { Markdown, type ResolvedSymbol } from "../../Markdown";
import { Button } from "../../primitives/Button";
import { Chevron } from "../../primitives/Chevron";
import { EmptyState } from "../../primitives/EmptyState";
import { ErrorBanner } from "../../primitives/ErrorBanner";
import { ICON_SIZE } from "../../tokens";
import styles from "./AgentPane.module.css";
import {
  extractToolFilePath,
  formatArgPreview,
  prettyJson,
} from "./taskFormat";
import {
  buildSegments,
  type SessionViewState,
  type TimelineItem,
} from "./taskModel";

export interface TaskTimelineProps {
  session: SessionViewState;
  onOpenPath?: (file: string, line?: number, endLine?: number) => void;
  resolveSymbol?: (symbol: string) => ResolvedSymbol | null;
  compact?: boolean;
  onResolve?: () => void;
  resolving?: boolean;
}

export const TaskTimeline: React.FC<TaskTimelineProps> = ({
  session,
  onOpenPath,
  resolveSymbol,
  compact = false,
  onResolve,
  resolving = false,
}) => {
  const [expandedTools, setExpandedTools] = useState<Record<string, boolean>>(
    {},
  );
  const [expandedRuns, setExpandedRuns] = useState<Record<string, boolean>>({});

  const toggleExpandedTool = (id: string) => {
    setExpandedTools((prev) => ({ ...prev, [id]: !prev[id] }));
  };
  const toggleExpandedRun = (id: string) => {
    setExpandedRuns((prev) => ({ ...prev, [id]: !prev[id] }));
  };

  const renderThoughtOrTool = (item: TimelineItem): React.ReactNode => {
    if (item.kind === "reasoning") {
      const isExpanded = Boolean(expandedTools[item.id]);
      return (
        <div key={item.id} className={styles.reasoningCard}>
          <button
            type="button"
            className={styles.toolHeader}
            onClick={() => toggleExpandedTool(item.id)}
          >
            <span className={styles.toolTitle}>
              <Chevron open={isExpanded} />
              <span className={styles.reasoningLabel}>
                {item.active ? "Thinking…" : "Thought process"}
              </span>
            </span>
            <span className={styles.toolMeta}>
              {item.active ? "streaming" : `${item.text.length} chars`}
            </span>
          </button>
          {isExpanded && (
            <pre className={styles.reasoningBody}>{item.text}</pre>
          )}
        </div>
      );
    }
    if (item.kind !== "tool") return null;
    const isExpanded = Boolean(expandedTools[item.id]);
    const cardCls = [styles.toolCard, item.isError ? styles.toolCardError : ""]
      .filter(Boolean)
      .join(" ");
    const toolPath = extractToolFilePath(item.arguments);
    const argPreview = formatArgPreview(item.arguments);
    return (
      <div key={item.id} className={cardCls}>
        <div className={styles.toolHeader}>
          <button
            type="button"
            className={styles.toolTitle}
            onClick={() => toggleExpandedTool(item.id)}
            title={isExpanded ? "Collapse tool call" : "Expand tool call"}
          >
            <Chevron open={isExpanded} />
            <span className={styles.toolName}>{item.name}</span>
          </button>
          {toolPath && onOpenPath ? (
            <button
              type="button"
              className={styles.toolPathLink}
              onClick={() => onOpenPath(toolPath)}
              title={`Open ${toolPath} in Code`}
            >
              {argPreview}
            </button>
          ) : (
            <span className={styles.toolArgPreview}>{argPreview}</span>
          )}
          <span className={styles.toolMeta}>
            {item.isError && <span className={styles.errBadge}>error</span>}
            <span>
              {item.running
                ? "running…"
                : item.durationMs !== undefined
                  ? `${item.durationMs}ms`
                  : "done"}
            </span>
          </span>
        </div>

        {isExpanded && (
          <div className={styles.toolBody}>
            <div className={styles.toolSectionLabel}>Arguments</div>
            <pre className={styles.toolPre}>{prettyJson(item.arguments)}</pre>
            {item.output !== undefined && (
              <>
                <div className={styles.toolSectionLabel}>Output</div>
                <pre className={styles.toolPre}>{item.output}</pre>
              </>
            )}
          </div>
        )}
      </div>
    );
  };

  const segments = buildSegments(session.timeline);
  const timelineCls = compact
    ? `${styles.timeline} ${styles.timelineCompact}`
    : styles.timeline;

  return (
    <div className={timelineCls}>
      {session.timeline.length === 0 && !session.lastError && (
        <EmptyState fill={false} className={styles.emptyState}>
          No messages yet.
        </EmptyState>
      )}

      {segments.map((segment) => {
        if (segment.kind === "run") {
          const runExpanded = Boolean(expandedRuns[segment.id]);
          const toolItems = segment.items.filter(
            (item): item is Extract<TimelineItem, { kind: "tool" }> =>
              item.kind === "tool",
          );
          const thoughts = segment.items.length - toolItems.length;
          const edits = toolItems.filter(
            (item) =>
              (item.name === "edit" || item.name === "write") &&
              !item.running &&
              !item.isError &&
              item.output !== undefined,
          ).length;
          const tools = toolItems.length - edits;
          const durationMs = toolItems.reduce(
            (sum, item) => sum + (item.durationMs ?? 0),
            0,
          );
          const parts = [
            thoughts > 0
              ? `${thoughts} ${thoughts === 1 ? "thought" : "thoughts"}`
              : "",
            tools > 0
              ? `${tools} ${tools === 1 ? "tool call" : "tool calls"}`
              : "",
            edits > 0 ? `${edits} ${edits === 1 ? "Edit" : "Edits"}` : "",
            durationMs > 0 ? `${(durationMs / 1000).toFixed(1)}s` : "",
          ].filter(Boolean);
          const label = parts.join(" · ");
          return (
            <div key={segment.id} className={styles.runGroup}>
              <button
                type="button"
                className={
                  runExpanded
                    ? `${styles.runHeader} ${styles.runHeaderExpanded}`
                    : styles.runHeader
                }
                onClick={() => toggleExpandedRun(segment.id)}
                aria-expanded={runExpanded}
              >
                <Chevron open={runExpanded} />
                <span>{label}</span>
              </button>
              {runExpanded && (
                <div className={styles.runBody}>
                  {segment.items.map((item) => renderThoughtOrTool(item))}
                </div>
              )}
            </div>
          );
        }

        const { item, index: idx } = segment;
        if (item.kind === "user") {
          return (
            <div key={item.id} className={styles.userMsg}>
              {item.text}
            </div>
          );
        }
        if (item.kind === "assistant") {
          const isStreamingMsg =
            session.status === "running" && idx === session.timeline.length - 1;
          return (
            <div key={item.id} className={styles.assistantMsg}>
              <Markdown
                streaming={isStreamingMsg}
                onOpenPath={onOpenPath}
                resolveSymbol={resolveSymbol}
              >
                {item.text}
              </Markdown>
            </div>
          );
        }
        if (item.kind === "system") {
          return (
            <div key={item.id} className={styles.systemMsg}>
              {item.text}
            </div>
          );
        }
        return renderThoughtOrTool(item);
      })}

      {session.lastError && <ErrorBanner>{session.lastError}</ErrorBanner>}

      {onResolve &&
        session.status !== "running" &&
        session.timeline.length > 0 && (
          <div className={styles.timelineResolveBar}>
            <Button
              size="xs"
              className={styles.timelineResolveBtn}
              disabled={resolving}
              onClick={onResolve}
              title="Resolve task"
            >
              <Check size={ICON_SIZE.xs} aria-hidden="true" />
              Resolve Task
            </Button>
          </div>
        )}
    </div>
  );
};
