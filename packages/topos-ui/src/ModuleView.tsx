import React, { useEffect, useMemo, useRef, useState } from "react";
import styles from "./Narrative.module.css";
import shared from "./shared.module.css";
import {
  ChapterSection,
  FileStepBlock,
  UnmappedCard,
  type ScrollTarget,
  type ViewDensity,
} from "./ClusterView";
import {
  buildModuleNarrative,
  fileAnchorId,
  nodeAnchorId,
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
}

export const ModuleView: React.FC<ModuleViewProps> = ({
  delta,
  scrollTarget,
  onJumpToNode,
  onOpenNeighborhood,
  onLoadContext,
}) => {
  const [density, setDensity] = useState<ViewDensity>("code");
  const [forceRaw, setForceRaw] = useState(false);
  const [expandedNodes, setExpandedNodes] = useState<Record<string, boolean>>({});
  const [highlightedId, setHighlightedId] = useState<string | null>(null);
  const containerRef = useRef<HTMLElement | null>(null);

  const modDoc = useMemo(() => buildModuleNarrative(delta), [delta]);

  useEffect(() => {
    setExpandedNodes({});
  }, [delta]);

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
    const targetAnchor = anchorId;

    const timer = window.setTimeout(() => {
      const el = document.getElementById(targetAnchor);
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
              {modDoc.totalChangedNodes} symbols · {modDoc.totalFiles} files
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

          <button
            className={`${shared.btn} ${shared.btnSm} ${forceRaw ? shared.btnActive : shared.btnSecondary}`}
            onClick={() => setForceRaw((v) => !v)}
            title="Toggle structural vs. raw unified diff"
          >
            {forceRaw ? "Auto View" : "Raw Diff"}
          </button>
        </div>
      </div>

      <div className={styles.stream}>
        {modDoc.packages.map((pkg) => (
          <ChapterSection
            key={pkg.name}
            tone="primary"
            title={<span className={styles.flowTitlePrimary}>{pkg.name}</span>}
            meta={`${pkg.files.length} ${pkg.files.length === 1 ? "file" : "files"} · ${pkg.files.reduce((sum, f) => sum + f.steps.length, 0)} symbols`}
          >
            {pkg.files.map((fileGroup) => (
              <FileStepBlock
                key={fileGroup.file}
                id={fileAnchorId(fileGroup.file)}
                file={fileGroup.file}
                shortFile={fileGroup.shortFile}
                allCreated={fileGroup.allCreated}
                steps={fileGroup.steps}
                signals={fileGroup.signals}
                lineDelta={fileGroup.lineDelta}
                density={density}
                forceRaw={forceRaw}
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
              />
            ))}
          </ChapterSection>
        )}
      </div>
    </main>
  );
};
