import { ChevronsDownUp, ChevronsUpDown } from "lucide-react";
import React, { useMemo, useRef, useState } from "react";
import {
  ChapterSection,
  FileStepBlock,
  UnmappedCard,
  type ViewDensity,
} from "./ClusterView";
import type { LoadContextFn } from "./DiffPane";
import {
  buildModuleNarrative,
  fileAnchorId,
  sumLineDeltas,
} from "./flowLayout";
import styles from "./Narrative.module.css";
import { Button } from "./primitives/Button";
import { EmptyState } from "./primitives/EmptyState";
import { type ScrollTarget, useScrollToTarget } from "./scrollTarget";
import shared from "./shared.module.css";
import { ICON_SIZE } from "./tokens";
import type { SystemDelta } from "./types";

interface ModuleViewProps {
  delta: SystemDelta;
  scrollTarget: ScrollTarget | null;
  onJumpToNode: (nodeId: string) => void;
  onOpenNeighborhood: (nodeId: string) => void;
  onLoadContext?: LoadContextFn;
}

const ANCHOR_PREFIX = "module-";

export const ModuleView: React.FC<ModuleViewProps> = React.memo(
  function ModuleView({
    delta,
    scrollTarget,
    onJumpToNode,
    onOpenNeighborhood,
    onLoadContext,
  }) {
    const [density, setDensity] = useState<ViewDensity>("code");
    const containerRef = useRef<HTMLElement | null>(null);

    const modDoc = useMemo(() => buildModuleNarrative(delta), [delta]);
    const focus = scrollTarget?.type === "node" ? scrollTarget : null;

    useScrollToTarget(containerRef, scrollTarget, ANCHOR_PREFIX);

    const isEmpty =
      modDoc.packages.length === 0 && delta.unmapped_hunks.length === 0;

    return (
      <main
        className={`${shared.main} ${styles.narrativeMain}`}
        ref={containerRef}
      >
        <div className={styles.toolbar}>
          <div className={styles.toolbarRight}>
            <span className={styles.scopeTitle}>
              <span className={styles.stats}>
                <span>
                  {modDoc.packages.length}{" "}
                  {modDoc.packages.length === 1 ? "package" : "packages"}
                </span>
                <span>{modDoc.totalFiles} files</span>
                <span>{modDoc.totalChangedNodes} symbols</span>
                {(modDoc.totalLineDelta.added > 0 ||
                  modDoc.totalLineDelta.removed > 0) && (
                  <span className={styles.statsDelta}>
                    <span className={styles.deltaAdd}>
                      +{modDoc.totalLineDelta.added}
                    </span>
                    <span className={styles.deltaDel}>
                      -{modDoc.totalLineDelta.removed}
                    </span>
                  </span>
                )}
              </span>
            </span>
            <div className={styles.densityButtons}>
              <Button
                onClick={() => setDensity("code")}
                title="Expand all symbols"
                aria-label="Expand all symbols"
              >
                <ChevronsUpDown size={ICON_SIZE.sm} aria-hidden="true" />
              </Button>
              <Button
                onClick={() => setDensity("skim")}
                title="Collapse all symbols"
                aria-label="Collapse all symbols"
              >
                <ChevronsDownUp size={ICON_SIZE.sm} aria-hidden="true" />
              </Button>
            </div>
          </div>
        </div>

        {isEmpty ? (
          <EmptyState className={styles.emptyState}>
            <p>No changes detected.</p>
          </EmptyState>
        ) : (
          <div className={styles.stream}>
            {modDoc.packages.map((pkg) => (
              <ChapterSection
                key={pkg.name}
                tone="primary"
                title={
                  <span className={styles.flowTitlePrimary}>{pkg.name}</span>
                }
                meta={
                  <>
                    <span>
                      {pkg.files.length}{" "}
                      {pkg.files.length === 1 ? "file" : "files"}
                    </span>
                    <span>
                      {pkg.files.reduce((sum, f) => sum + f.steps.length, 0)}{" "}
                      symbols
                    </span>
                  </>
                }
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
                    focus={focus}
                    contextCallerCountByNode={modDoc.contextCallerCountByNode}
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
                    key={`${density}:${raw.file}:${raw.reason}`}
                    raw={raw}
                    defaultCollapsed={density === "skim"}
                    anchorPrefix={ANCHOR_PREFIX}
                  />
                ))}
              </ChapterSection>
            )}
          </div>
        )}
      </main>
    );
  },
);
