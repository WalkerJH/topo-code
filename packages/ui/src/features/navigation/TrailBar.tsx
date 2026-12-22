import { ArrowLeft, ArrowRight, ChevronRight } from "lucide-react";
import type React from "react";
import { useEffect, useRef } from "react";
import { ICON_SIZE } from "../../tokens";
import styles from "./TrailBar.module.css";
import type { Coordinate, TrailState } from "./trail";

function formatCrumbTitle(label: string, coord: Coordinate): string {
  if ("file" in coord && coord.file) {
    const line =
      "line" in coord && typeof coord.line === "number"
        ? `:${coord.line}`
        : "lineStart" in coord
          ? `:${coord.lineStart}`
          : "";
    return `${label} (${coord.file}${line})`;
  }
  return label;
}

export interface TrailBarProps {
  trail: TrailState;
  onBack: () => void;
  onForward: () => void;
  onJump: (index: number) => void;
}

export const TrailBar: React.FC<TrailBarProps> = ({
  trail,
  onBack,
  onForward,
  onJump,
}) => {
  const activeRef = useRef<HTMLButtonElement | null>(null);
  const canBack = trail.index > 0;
  const canForward = trail.index >= 0 && trail.index < trail.entries.length - 1;

  useEffect(() => {
    void trail.index;
    void trail.entries.length;
    const el = activeRef.current;
    if (!el) return;
    el.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [trail.index, trail.entries.length]);

  if (trail.entries.length === 0) {
    return null;
  }

  return (
    <nav className={styles.trail} aria-label="Navigation trail">
      <div className={styles.navControls}>
        <button
          type="button"
          className={styles.navBtn}
          disabled={!canBack}
          onClick={onBack}
          title="Back (Alt+←)"
          aria-label="Go back in navigation trail"
        >
          <ArrowLeft size={ICON_SIZE.xs} aria-hidden="true" />
        </button>
        <button
          type="button"
          className={styles.navBtn}
          disabled={!canForward}
          onClick={onForward}
          title="Forward (Alt+→)"
          aria-label="Go forward in navigation trail"
        >
          <ArrowRight size={ICON_SIZE.xs} aria-hidden="true" />
        </button>
      </div>
      <div className={styles.crumbs}>
        {trail.entries.map((entry, idx) => {
          const isActive = idx === trail.index;
          const isFuture = idx > trail.index;
          const isTask = entry.coordinate.kind === "task";
          const title = formatCrumbTitle(entry.label, entry.coordinate);
          return (
            <span key={entry.id} className={styles.crumbItem}>
              {idx > 0 && (
                <ChevronRight
                  size={10}
                  className={styles.separator}
                  aria-hidden="true"
                />
              )}
              <button
                ref={isActive ? activeRef : undefined}
                type="button"
                className={`${styles.crumb} ${isActive ? styles.crumbActive : ""} ${isFuture ? styles.crumbFuture : ""} ${isTask && !isActive ? styles.crumbTask : ""}`}
                aria-current={isActive ? "step" : undefined}
                title={title}
                onClick={() => onJump(idx)}
              >
                <span className={styles.crumbLabel}>{entry.label}</span>
              </button>
            </span>
          );
        })}
      </div>
    </nav>
  );
};
