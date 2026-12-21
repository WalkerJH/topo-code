import { type RefObject, useEffect } from "react";
import {
  fileDiffAnchorId,
  fileSectionAnchorId,
  groupAnchorId,
  symbolAnchorId,
} from "./groupLayout";
import styles from "./Narrative.module.css";

export type ScrollTarget =
  | { type: "symbol"; id: string; seq: number }
  | { type: "group"; groupId: string; seq: number }
  | { type: "file_section"; file: string; seq: number }
  | { type: "file"; file: string; seq: number }
  | { type: "top"; seq: number };

/** A symbol jump, forwarded to revealable sections, file blocks and cards. */
export type SymbolFocus = { id: string; seq: number };

const HIGHLIGHT_MS = 1600;

function anchorIdForTarget(
  target: Exclude<ScrollTarget, { type: "top" }>,
): string {
  switch (target.type) {
    case "symbol":
      return symbolAnchorId(target.id);
    case "group":
      return groupAnchorId(target.groupId);
    case "file_section":
      return fileSectionAnchorId(target.file);
    case "file":
      return fileDiffAnchorId(target.file);
  }
}

/**
 * Smooth-scrolls to the anchor for `target` and briefly highlights symbol targets.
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
    if (target.type !== "symbol") return;

    el.classList.add(styles.symbolHighlighted);
    const timer = window.setTimeout(() => {
      el.classList.remove(styles.symbolHighlighted);
    }, HIGHLIGHT_MS);
    return () => {
      window.clearTimeout(timer);
      el.classList.remove(styles.symbolHighlighted);
    };
  }, [containerRef, target, anchorPrefix]);
}
