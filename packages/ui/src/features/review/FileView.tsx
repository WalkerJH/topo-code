import { ChevronsDownUp, ChevronsUpDown } from "lucide-react";
import React, { useEffect, useMemo, useRef, useState } from "react";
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
  StageStepper,
  type SymbolExpansion,
} from "./GroupView";
import {
  buildFileLayout,
  buildFileStageItems,
  fileSectionAnchorId,
  resolveFileStageIndex,
  type Selection,
  selectionForFileStageItem,
} from "./groupLayout";
import styles from "./Narrative.module.css";
import { type ScrollTarget, useScrollToTarget } from "./scrollTarget";

interface FileViewProps {
  delta: SystemDelta;
  selection: Selection;
  scrollTarget: ScrollTarget | null;
  onSelect: (sel: Selection) => void;
  onJumpToSymbol: (symbolId: string) => void;
  onOpenNeighborhood: (symbolId: string) => void;
  onLoadContext?: LoadContextFn;
}

const ANCHOR_PREFIX = "file-view-";

export const FileView: React.FC<FileViewProps> = React.memo(function FileView({
  delta,
  selection,
  scrollTarget,
  onSelect,
  onJumpToSymbol,
  onOpenNeighborhood,
  onLoadContext,
}) {
  const [expansion, setExpansion] = useState<SymbolExpansion>("expanded");
  const containerRef = useRef<HTMLElement | null>(null);

  const fileDoc = useMemo(() => buildFileLayout(delta), [delta]);
  const stageItems = useMemo(
    () => buildFileStageItems(fileDoc, delta.files),
    [fileDoc, delta.files],
  );
  const activeIndex = useMemo(
    () => resolveFileStageIndex(stageItems, delta, selection),
    [stageItems, delta, selection],
  );
  const activeItem = activeIndex >= 0 ? stageItems[activeIndex] : null;
  const prevItem = activeIndex > 0 ? stageItems[activeIndex - 1] : null;
  const nextItem =
    activeIndex >= 0 && activeIndex < stageItems.length - 1
      ? stageItems[activeIndex + 1]
      : null;

  const focus = scrollTarget?.type === "symbol" ? scrollTarget : null;

  const activeKey = activeItem?.key ?? null;
  const prevKeyRef = useRef<string | null>(activeKey);
  useEffect(() => {
    if (prevKeyRef.current !== activeKey) {
      prevKeyRef.current = activeKey;
      if (scrollTarget?.type !== "symbol" && containerRef.current) {
        containerRef.current.scrollTop = 0;
      }
    }
  }, [activeKey, scrollTarget?.type]);

  useScrollToTarget(containerRef, scrollTarget, ANCHOR_PREFIX);

  const isEmpty = activeItem === null;

  return (
    <main
      className={`${shared.main} ${styles.narrativeMain}`}
      ref={containerRef}
    >
      <div className={styles.toolbar}>
        <div className={styles.toolbarRight}>
          <span className={styles.scopeTitle}>
            <span className={styles.stats}>
              {stageItems.length > 0 && (
                <span className={styles.stageCounter}>
                  {activeIndex + 1} / {stageItems.length}
                </span>
              )}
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
          {activeItem.kind === "semantic_file" && (
            <Section
              key={activeItem.key}
              tone="primary"
              title={
                <span className={styles.groupTitlePrimary}>
                  {activeItem.pkg}
                </span>
              }
              meta={
                <span>
                  {activeItem.fileGroup.symbols.length}{" "}
                  {activeItem.fileGroup.symbols.length === 1
                    ? "symbol"
                    : "symbols"}
                </span>
              }
              lineDelta={activeItem.fileGroup.lineDelta}
            >
              <FileSymbolBlock
                key={activeItem.fileGroup.file}
                id={`${ANCHOR_PREFIX}${fileSectionAnchorId(activeItem.fileGroup.file)}`}
                anchorPrefix={ANCHOR_PREFIX}
                file={activeItem.fileGroup.file}
                shortFile={activeItem.fileGroup.shortFile}
                allCreated={activeItem.fileGroup.allCreated}
                symbols={activeItem.fileGroup.symbols}
                signals={activeItem.fileGroup.signals}
                lineDelta={activeItem.fileGroup.lineDelta}
                expansion={expansion}
                focus={focus}
                contextCallerCountBySymbol={fileDoc.contextCallerCountBySymbol}
                onJumpToSymbol={onJumpToSymbol}
                onOpenNeighborhood={onOpenNeighborhood}
                onLoadContext={onLoadContext}
              />
            </Section>
          )}

          {activeItem.kind === "raw_file" && (
            <Section
              key={activeItem.key}
              tone="muted"
              title="File"
              lineDelta={{
                added: activeItem.raw.added_lines,
                removed: activeItem.raw.removed_lines,
              }}
            >
              <FileDiffCard
                key={`${expansion}:${activeItem.raw.file}:${activeItem.raw.reason}`}
                raw={activeItem.raw}
                defaultCollapsed={expansion === "collapsed"}
                anchorPrefix={ANCHOR_PREFIX}
              />
            </Section>
          )}

          {stageItems.length > 1 && (
            <StageStepper
              index={activeIndex}
              total={stageItems.length}
              prevLabel={prevItem?.label ?? null}
              nextLabel={nextItem?.label ?? null}
              onPrev={
                prevItem
                  ? () => onSelect(selectionForFileStageItem(prevItem))
                  : null
              }
              onNext={
                nextItem
                  ? () => onSelect(selectionForFileStageItem(nextItem))
                  : null
              }
            />
          )}
        </div>
      )}
    </main>
  );
});
