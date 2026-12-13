import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import styles from "./Narrative.module.css";
import shared from "./shared.module.css";
import {
  ChapterSection,
  FileStepBlock,
  LineDeltaBadge,
  UnmappedCard,
  type ScrollTarget,
  type ViewDensity,
} from "./ClusterView";
import {
  buildModuleNarrative,
  fileAnchorId,
  nodeAnchorId,
  sumLineDeltas,
  unmappedAnchorId,
} from "./flowLayout";
import type { LoadContextFn } from "./DiffPane";
import type { SystemDelta } from "./types";

interface ModuleViewProps {
  delta: SystemDelta;
  scrollTarget: ScrollTarget | null;
  onJumpToNode: (nodeId: string) => void;
  onOpenNeighborhood: (nodeId: string) => void;
  onLoadContext?: LoadContextFn;
  /** Incremented only on explicit loads (not background refreshes) to trigger a scroll reset. */
  scrollResetSignal?: number;
}

const ANCHOR_PREFIX = "module-";

export const ModuleView: React.FC<ModuleViewProps> = React.memo(function ModuleView({
  delta,
  scrollTarget,
  onJumpToNode,
  onOpenNeighborhood,
  onLoadContext,
  scrollResetSignal = 0,
}) {
  const [density, setDensity] = useState<ViewDensity>("code");
  const [expandedNodes, setExpandedNodes] = useState<Record<string, boolean>>({});
  const [highlightedId, setHighlightedId] = useState<string | null>(null);
  const containerRef = useRef<HTMLElement | null>(null);

  const modDoc = useMemo(() => buildModuleNarrative(delta), [delta]);

  // Reset scroll position only on explicit loads (not background refreshes)
  useLayoutEffect(() => {
    if (containerRef.current) {
      containerRef.current.scrollTop = 0;
    }
  }, [scrollResetSignal]);

  // Reset local UI state when the delta identity changes
  useEffect(() => {
    setExpandedNodes({});
  }, [scrollResetSignal]);

  useEffect(() => {
    if (!scrollTarget) return;

    if (scrollTarget.type === "top") {
      containerRef.current?.scrollTo({ top: 0, behavior: "smooth" });
      return;
    }

    let anchorId: string | null = null;
    if (scrollTarget.type === "node") {
      anchorId = nodeAnchorId(scrollTarget.id);
      setExpandedNodes((prev) => ({ ...prev, [scrollTarget.id]: true }));
      setHighlightedId(scrollTarget.id);
    } else if (scrollTarget.type === "file") {
      anchorId = fileAnchorId(scrollTarget.file);
      setHighlightedId(null);
    } else if (scrollTarget.type === "unmapped") {
      anchorId = unmappedAnchorId(scrollTarget.file);
      setHighlightedId(null);
    }

    if (!anchorId) return;
    const targetAnchor = `${ANCHOR_PREFIX}${anchorId}`;

    const timer = window.setTimeout(() => {
      const escaped =
        typeof CSS !== "undefined" && typeof CSS.escape === "function"
          ? CSS.escape(targetAnchor)
          : targetAnchor.replace(/["\\]/g, "\\$&");
      const el =
        containerRef.current?.querySelector<HTMLElement>(`[id="${escaped}"]`) ??
        document.getElementById(targetAnchor);
      if (el) {
        el.scrollIntoView({ behavior: "smooth", block: "start" });
      }
    }, 20);

    const clearHighlight = window.setTimeout(() => {
      setHighlightedId(null);
    }, 1600);

    return () => {
      window.clearTimeout(timer);
      window.clearTimeout(clearHighlight);
    };
  }, [scrollTarget]);

  const toggleNode = (id: string, currentlyExpanded: boolean) =>
    setExpandedNodes((prev) => ({ ...prev, [id]: !currentlyExpanded }));

  const isEmpty =
    modDoc.packages.length === 0 && delta.unmapped_hunks.length === 0;

  if (isEmpty) {
    return (
      <main className={`${shared.main} ${shared.empty}`}>
        <p>
          No changes detected between {delta.base_ref} and {delta.head_ref}.
        </p>
      </main>
    );
  }

  return (
    <main className={`${shared.main} ${styles.narrativeMain}`} ref={containerRef}>
      <div className={styles.toolbar}>
        <div className={styles.toolbarLeft}>
          <span className={styles.scopeTitle}>
            <strong>By Module</strong>
            <span className={styles.stats}>
              {modDoc.packages.length}{" "}
              {modDoc.packages.length === 1 ? "package" : "packages"} ·{" "}
              {modDoc.totalFiles} files · {modDoc.totalChangedNodes} symbols
              {(modDoc.totalLineDelta.added > 0 ||
                modDoc.totalLineDelta.removed > 0) && (
                <>
                  {" · "}
                  <span className={styles.deltaAdd}>
                    +{modDoc.totalLineDelta.added}
                  </span>{" "}
                  <span className={styles.deltaDel}>
                    -{modDoc.totalLineDelta.removed}
                  </span>
                </>
              )}
            </span>
          </span>
        </div>

        <div className={styles.toolbarRight}>
          <div
            className={styles.segmentedControl}
            role="group"
            aria-label="Reading density"
          >
            <button
              className={`${styles.segBtn} ${density === "skim" ? styles.segBtnActive : ""}`}
              onClick={() => {
                setDensity("skim");
                setExpandedNodes({});
              }}
              title="Collapsed symbol list"
            >
              Skim
            </button>
            <button
              className={`${styles.segBtn} ${density === "code" ? styles.segBtnActive : ""}`}
              onClick={() => {
                setDensity("code");
                setExpandedNodes({});
              }}
              title="Expanded diffs"
            >
              Code
            </button>
          </div>
        </div>
      </div>

      <div className={styles.stream}>
        {modDoc.packages.map((pkg) => (
          <ChapterSection
            key={pkg.name}
            tone="primary"
            title={<span className={styles.flowTitlePrimary}>{pkg.name}</span>}
            meta={`${pkg.files.length} ${pkg.files.length === 1 ? "file" : "files"} · ${pkg.files.reduce((sum, f) => sum + f.steps.length, 0)} symbols`}
            lineDelta={sumLineDeltas(pkg.files.map((f) => f.lineDelta))}
          >
            {pkg.files.map((fileGroup) => (
              <FileStepBlock
                key={fileGroup.file}
                id={`${ANCHOR_PREFIX}${fileAnchorId(fileGroup.file)}`}
                anchorPrefix={ANCHOR_PREFIX}
                file={fileGroup.file}
                shortFile={fileGroup.shortFile}
                allCreated={fileGroup.allCreated}
                steps={fileGroup.steps}
                signals={fileGroup.signals}
                lineDelta={fileGroup.lineDelta}
                density={density}
                expandedNodes={expandedNodes}
                highlightedId={highlightedId}
                contextCallerCountByNode={modDoc.contextCallerCountByNode}
                onToggleNode={toggleNode}
                onJumpToNode={onJumpToNode}
                onOpenNeighborhood={onOpenNeighborhood}
                onLoadContext={onLoadContext}
              />
            ))}
          </ChapterSection>
        ))}

        {delta.unmapped_hunks.length > 0 && (
          <ChapterSection
            tone="muted"
            title="Unmapped Files"
            meta={`${delta.unmapped_hunks.length} ${delta.unmapped_hunks.length === 1 ? "file" : "files"}`}
          >
            {delta.unmapped_hunks.map((raw) => (
              <UnmappedCard
                key={`${raw.file}:${raw.reason}`}
                raw={raw}
                defaultCollapsed={density === "skim"}
                anchorPrefix={ANCHOR_PREFIX}
              />
            ))}
          </ChapterSection>
        )}
      </div>
    </main>
  );
});
