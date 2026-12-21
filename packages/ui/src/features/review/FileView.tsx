import { ChevronsDownUp, ChevronsUpDown } from "lucide-react";
import React, { useMemo, useRef, useState } from "react";
import { Button } from "../../primitives/Button";
import { EmptyState } from "../../primitives/EmptyState";
import shared from "../../shared.module.css";
import { ICON_SIZE } from "../../tokens";
import type { SystemDelta } from "../../types";
import type { LoadContextFn } from "./DiffBlocks";
import {
  FileDiffCard,
  FileSymbolBlock,
  LineDeltaBadge,
  Section,
  type SymbolExpansion,
} from "./GroupView";
import {
  buildFileLayout,
  fileSectionAnchorId,
  sumLineDeltas,
} from "./groupLayout";
import styles from "./Narrative.module.css";
import { type ScrollTarget, useScrollToTarget } from "./scrollTarget";

interface FileViewProps {
  delta: SystemDelta;
  scrollTarget: ScrollTarget | null;
  onJumpToSymbol: (symbolId: string) => void;
  onOpenNeighborhood: (symbolId: string) => void;
  onLoadContext?: LoadContextFn;
}

const ANCHOR_PREFIX = "file-view-";

export const FileView: React.FC<FileViewProps> = React.memo(function FileView({
  delta,
  scrollTarget,
  onJumpToSymbol,
  onOpenNeighborhood,
  onLoadContext,
}) {
  const [expansion, setExpansion] = useState<SymbolExpansion>("expanded");
  const containerRef = useRef<HTMLElement | null>(null);

  const fileDoc = useMemo(() => buildFileLayout(delta), [delta]);
  const focus = scrollTarget?.type === "symbol" ? scrollTarget : null;

  useScrollToTarget(containerRef, scrollTarget, ANCHOR_PREFIX);

  const isEmpty = fileDoc.packages.length === 0 && delta.files.length === 0;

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
                {fileDoc.packages.length}{" "}
                {fileDoc.packages.length === 1 ? "package" : "packages"}
              </span>
              <span>
                {fileDoc.totalFiles}{" "}
                {fileDoc.totalFiles === 1 ? "file" : "files"}
              </span>
              <span>
                {fileDoc.totalChangedSymbols}{" "}
                {fileDoc.totalChangedSymbols === 1 ? "symbol" : "symbols"}
              </span>
              <LineDeltaBadge lineDelta={fileDoc.totalLineDelta} />
            </span>
          </span>
          <div className={styles.expandButtons}>
            <Button
              onClick={() => setExpansion("expanded")}
              title="Expand all symbols"
              aria-label="Expand all symbols"
            >
              <ChevronsUpDown size={ICON_SIZE.sm} aria-hidden="true" />
            </Button>
            <Button
              onClick={() => setExpansion("collapsed")}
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
          {fileDoc.packages.map((pkg) => {
            const symbolCount = pkg.files.reduce(
              (sum, f) => sum + f.symbols.length,
              0,
            );
            return (
              <Section
                key={pkg.name}
                tone="primary"
                title={
                  <span className={styles.groupTitlePrimary}>{pkg.name}</span>
                }
                meta={
                  <>
                    <span>
                      {pkg.files.length}{" "}
                      {pkg.files.length === 1 ? "file" : "files"}
                    </span>
                    <span>
                      {symbolCount} {symbolCount === 1 ? "symbol" : "symbols"}
                    </span>
                  </>
                }
                lineDelta={sumLineDeltas(pkg.files.map((f) => f.lineDelta))}
              >
                {pkg.files.map((fileGroup) => (
                  <FileSymbolBlock
                    key={fileGroup.file}
                    id={`${ANCHOR_PREFIX}${fileSectionAnchorId(fileGroup.file)}`}
                    anchorPrefix={ANCHOR_PREFIX}
                    file={fileGroup.file}
                    shortFile={fileGroup.shortFile}
                    allCreated={fileGroup.allCreated}
                    symbols={fileGroup.symbols}
                    signals={fileGroup.signals}
                    lineDelta={fileGroup.lineDelta}
                    expansion={expansion}
                    focus={focus}
                    contextCallerCountBySymbol={
                      fileDoc.contextCallerCountBySymbol
                    }
                    onJumpToSymbol={onJumpToSymbol}
                    onOpenNeighborhood={onOpenNeighborhood}
                    onLoadContext={onLoadContext}
                  />
                ))}
              </Section>
            );
          })}

          {delta.files.length > 0 && (
            <Section
              tone="muted"
              title="Files"
              meta={`${delta.files.length} ${delta.files.length === 1 ? "file" : "files"}`}
            >
              {delta.files.map((raw) => (
                <FileDiffCard
                  key={`${expansion}:${raw.file}:${raw.reason}`}
                  raw={raw}
                  defaultCollapsed={expansion === "collapsed"}
                  anchorPrefix={ANCHOR_PREFIX}
                />
              ))}
            </Section>
          )}
        </div>
      )}
    </main>
  );
});
