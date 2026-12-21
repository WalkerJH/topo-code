import { type RefObject, useEffect } from "react";
import {
  fileAnchorId,
  flowAnchorId,
  nodeAnchorId,
  unmappedAnchorId,
} from "./flowLayout";
import styles from "./Narrative.module.css";

export type ScrollTarget =
  | { type: "node"; id: string; seq: number }
  | { type: "flow"; clusterId: string; seq: number }
  | { type: "file"; file: string; seq: number }
  | { type: "unmapped"; file: string; seq: number }
  | { type: "top"; seq: number };

/** A node jump, forwarded to revealable chapters, file blocks and cards. */
export type NodeFocus = { id: string; seq: number };

const HIGHLIGHT_MS = 1600;

function anchorIdForTarget(
  target: Exclude<ScrollTarget, { type: "top" }>,
): string {
  switch (target.type) {
    case "node":
      return nodeAnchorId(target.id);
    case "flow":
      return flowAnchorId(target.clusterId);
    case "file":
      return fileAnchorId(target.file);
    case "unmapped":
      return unmappedAnchorId(target.file);
  }
}

/**
 * Smooth-scrolls to the anchor for `target` and briefly highlights node targets.
 * Reveal state updates happen during render, so the anchor is in the DOM by the
 * time this effect runs.
 */
export function useScrollToTarget(
  containerRef: RefObject<HTMLElement | null>,
  target: ScrollTarget | null,
  anchorPrefix = "",
) {
  useEffect(() => {
    const container = containerRef.current;
    if (!target || !container) return;

    if (target.type === "top") {
      container.scrollTo({ top: 0, behavior: "smooth" });
      return;
    }

    const anchorId = `${anchorPrefix}${anchorIdForTarget(target)}`;
    const escaped =
      typeof CSS !== "undefined" && typeof CSS.escape === "function"
        ? CSS.escape(anchorId)
        : anchorId.replace(/["\\]/g, "\\$&");
    const el =
      container.querySelector<HTMLElement>(`[id="${escaped}"]`) ??
      document.getElementById(anchorId);
    if (!el) return;

    el.scrollIntoView({ behavior: "smooth", block: "start" });
    if (target.type !== "node") return;

    el.classList.add(styles.stepHighlighted);
    const timer = window.setTimeout(() => {
      el.classList.remove(styles.stepHighlighted);
    }, HIGHLIGHT_MS);
    return () => {
      window.clearTimeout(timer);
      el.classList.remove(styles.stepHighlighted);
    };
  }, [containerRef, target, anchorPrefix]);
}
