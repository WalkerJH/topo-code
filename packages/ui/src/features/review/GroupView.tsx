import {
  ArrowRight,
  ArrowUp,
  ArrowUpRight,
  BotMessageSquare,
  ChevronLeft,
  ChevronRight,
  ChevronsDownUp,
  ChevronsUpDown,
  CornerDownRight,
} from "lucide-react";
import React, { useEffect, useMemo, useRef, useState } from "react";
import { Button } from "../../primitives/Button";
import { Chevron } from "../../primitives/Chevron";
import { EmptyState } from "../../primitives/EmptyState";
import { Pill, type PillTone } from "../../primitives/Pill";
import shared from "../../shared.module.css";
import { ICON_SIZE } from "../../tokens";
import {
  archetypeLabel,
  type FileDiff,
  type GroupArchetype,
  type GroupSummaryState,
  type SystemDelta,
  symbolExtractedFrom,
  symbolFile,
} from "../../types";
import { useOptionalTasks } from "../agent/TasksContext";
import { buildGroupAnchor, buildSymbolAnchor } from "../agent/targeting";
import { fileBasename } from "../navigation/trail";
import {
  type LoadContextFn,
  SymbolDiffContent,
  UnifiedDiffBlock,
} from "./DiffBlocks";
import {
  buildGroupDocument,
  buildGroupStageItems,
  type ChangeSignal,
  compactFileLabel,
  computeLineDelta,
  crossRefTooltip,
  fileDiffAnchorId,
  type GroupSectionData,
  type GroupSymbol,
  groupAnchorId,
  type LineDelta,
  nestSymbolsByDepth,
  resolveGroupStageIndex,
  type Selection,
  type SymbolTreeNode,
  selectionForGroupStageItem,
  shortOp,
  splitFileLabel,
  splitGroupTitle,
  sumLineDeltas,
  symbolAnchorId,
  treeRelationTooltip,
} from "./groupLayout";
import styles from "./Narrative.module.css";
import {
  type ScrollTarget,
  type SymbolFocus,
  useScrollToTarget,
} from "./scrollTarget";

export type SymbolExpansion = "expanded" | "collapsed";

interface GroupViewProps {
  delta: SystemDelta;
  selection: Selection;
  scrollTarget: ScrollTarget | null;
  groupSummaries?: Record<string, GroupSummaryState>;
  onSelect: (sel: Selection) => void;
  onJumpToSymbol: (symbolId: string) => void;
  onOpenNeighborhood: (symbolId: string) => void;
  onLoadContext?: LoadContextFn;
}

export const GroupView: React.FC<GroupViewProps> = React.memo(
  function GroupView({
    delta,
    selection,
    scrollTarget,
    groupSummaries,
    onSelect,
    onJumpToSymbol,
    onOpenNeighborhood,
    onLoadContext,
  }) {
    const [expansion, setExpansion] = useState<SymbolExpansion>("expanded");
    const containerRef = useRef<HTMLElement | null>(null);

    const doc = useMemo(() => buildGroupDocument(delta), [delta]);
    const stageItems = useMemo(() => buildGroupStageItems(doc), [doc]);
    const activeIndex = useMemo(
      () => resolveGroupStageIndex(stageItems, doc, selection),
      [stageItems, doc, selection],
    );
    const activeItem = activeIndex >= 0 ? stageItems[activeIndex] : null;
    const prevItem = activeIndex > 0 ? stageItems[activeIndex - 1] : null;
    const nextItem =
      activeIndex >= 0 && activeIndex < stageItems.length - 1
        ? stageItems[activeIndex + 1]
        : null;

    const focus: SymbolFocus | null =
      scrollTarget?.type === "symbol" ? scrollTarget : null;
    const focusGroupId = focus
      ? doc.groupIdBySymbolId.get(focus.id)
      : undefined;
    const revealGroupId =
      scrollTarget?.type === "group" ? scrollTarget.groupId : focusGroupId;
    const revealSeq = scrollTarget?.seq ?? null;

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

    useScrollToTarget(containerRef, scrollTarget);

    const sharedLineDelta = sumLineDeltas(
      doc.sharedSymbols.map((s) => s.lineDelta),
    );
    const sharedFileCount = new Set(
      doc.sharedSymbols.map((s) => symbolFile(s.symbol)).filter(Boolean),
    ).size;
    const ungroupedLineDelta = sumLineDeltas(
      doc.ungroupedSymbols.map((s) => s.lineDelta),
    );
    const ungroupedFileCount = new Set(
      doc.ungroupedSymbols.map((s) => symbolFile(s.symbol)).filter(Boolean),
    ).size;
    const cosmeticSymbols = useMemo<GroupSymbol[]>(
      () =>
        doc.cosmeticSymbols.map((symbol) => ({
          symbol,
          depth: 0,
          extractedFrom: symbolExtractedFrom(symbol),
          crossRefs: [],
          signals: [],
          lineDelta: computeLineDelta(symbol),
        })),
      [doc.cosmeticSymbols],
    );
    const cosmeticLineDelta = sumLineDeltas(
      cosmeticSymbols.map((s) => s.lineDelta),
    );
    const cosmeticFileCount = new Set(
      doc.cosmeticSymbols.map(symbolFile).filter(Boolean),
    ).size;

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
                  {doc.groups.length}{" "}
                  {doc.groups.length === 1 ? "group" : "groups"}
                </span>
                <span>
                  {doc.totalFiles} {doc.totalFiles === 1 ? "file" : "files"}
                </span>
                <span>
                  {doc.totalChangedSymbols}{" "}
                  {doc.totalChangedSymbols === 1 ? "symbol" : "symbols"}
                </span>
                <LineDeltaBadge lineDelta={doc.totalLineDelta} />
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
            {activeItem.kind === "shared" && (
              <Section
                key="section:shared"
                tone="shared"
                title="Shared Across Groups"
                meta={
                  <>
                    <span>
                      {sharedFileCount}{" "}
                      {sharedFileCount === 1 ? "file" : "files"}
                    </span>
                    <span>
                      {doc.sharedSymbols.length}{" "}
                      {doc.sharedSymbols.length === 1 ? "symbol" : "symbols"}
                    </span>
                  </>
                }
                lineDelta={sharedLineDelta}
              >
                <SymbolTreeList
                  symbols={doc.sharedSymbols}
                  expansion={expansion}
                  showFile
                  focus={focus}
                  contextCallerCountBySymbol={doc.contextCallerCountBySymbol}
                  onJumpToSymbol={onJumpToSymbol}
                  onOpenNeighborhood={onOpenNeighborhood}
                  onLoadContext={onLoadContext}
                />
              </Section>
            )}

            {activeItem.kind === "group" && (
              <GroupSection
                key={activeItem.group.group.id}
                delta={delta}
                group={activeItem.group}
                lineDelta={activeItem.group.lineDelta}
                summaryState={groupSummaries?.[activeItem.group.group.id]}
                revealSeq={
                  revealGroupId === activeItem.group.group.id ? revealSeq : null
                }
                expansion={expansion}
                focus={
                  focusGroupId === activeItem.group.group.id ? focus : null
                }
                contextCallerCountBySymbol={doc.contextCallerCountBySymbol}
                onJumpToSymbol={onJumpToSymbol}
                onOpenNeighborhood={onOpenNeighborhood}
                onLoadContext={onLoadContext}
              />
            )}

            {activeItem.kind === "ungrouped" && (
              <Section
                key="section:ungrouped"
                tone="muted"
                title="Ungrouped"
                meta={
                  <>
                    <span>
                      {ungroupedFileCount}{" "}
                      {ungroupedFileCount === 1 ? "file" : "files"}
                    </span>
                    <span>
                      {doc.ungroupedSymbols.length}{" "}
                      {doc.ungroupedSymbols.length === 1 ? "symbol" : "symbols"}
                    </span>
                  </>
                }
                lineDelta={ungroupedLineDelta}
              >
                <SymbolTreeList
                  symbols={doc.ungroupedSymbols}
                  expansion={expansion}
                  showFile
                  focus={focus}
                  contextCallerCountBySymbol={doc.contextCallerCountBySymbol}
                  onJumpToSymbol={onJumpToSymbol}
                  onOpenNeighborhood={onOpenNeighborhood}
                  onLoadContext={onLoadContext}
                />
              </Section>
            )}

            {activeItem.kind === "cosmetic" && (
              <Section
                key="section:cosmetic"
                tone="muted"
                title="Cosmetic"
                meta={
                  <>
                    <span>
                      {cosmeticFileCount}{" "}
                      {cosmeticFileCount === 1 ? "file" : "files"}
                    </span>
                    <span>
                      {cosmeticSymbols.length}{" "}
                      {cosmeticSymbols.length === 1 ? "symbol" : "symbols"}
                    </span>
                  </>
                }
                lineDelta={cosmeticLineDelta}
              >
                <SymbolTreeList
                  symbols={cosmeticSymbols}
                  expansion={expansion}
                  showFile
                  focus={focus}
                  contextCallerCountBySymbol={doc.contextCallerCountBySymbol}
                  onJumpToSymbol={onJumpToSymbol}
                  onOpenNeighborhood={onOpenNeighborhood}
                  onLoadContext={onLoadContext}
                />
              </Section>
            )}

            {activeItem.kind === "file" && (
              <Section
                key={activeItem.key}
                tone="muted"
                title="File"
                lineDelta={{
                  added: activeItem.file.added_lines,
                  removed: activeItem.file.removed_lines,
                }}
              >
                <FileDiffCard
                  key={`${expansion}:${activeItem.file.file}:${activeItem.file.reason}`}
                  raw={activeItem.file}
                  defaultCollapsed={expansion === "collapsed"}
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
                    ? () => onSelect(selectionForGroupStageItem(prevItem))
                    : null
                }
                onNext={
                  nextItem
                    ? () => onSelect(selectionForGroupStageItem(nextItem))
                    : null
                }
              />
            )}
          </div>
        )}
      </main>
    );
  },
);

export const StageStepper: React.FC<{
  index: number;
  total: number;
  prevLabel: string | null;
  nextLabel: string | null;
  onPrev: (() => void) | null;
  onNext: (() => void) | null;
}> = ({ index, total, prevLabel, nextLabel, onPrev, onNext }) => (
  <nav className={styles.stageStepper} aria-label="Change navigation">
    <button
      type="button"
      className={styles.stepperBtn}
      disabled={!onPrev}
      onClick={onPrev ?? undefined}
      title={prevLabel ? `Previous: ${prevLabel} ([)` : "No previous item"}
    >
      <ChevronLeft size={ICON_SIZE.sm} aria-hidden="true" />
      <span className={styles.stepperText}>
        <span className={styles.stepperDir}>Previous</span>
        {prevLabel && <span className={styles.stepperLabel}>{prevLabel}</span>}
      </span>
    </button>
    <span className={styles.stepperIndex}>
      {index + 1} / {total}
    </span>
    <button
      type="button"
      className={`${styles.stepperBtn} ${styles.stepperBtnNext}`}
      disabled={!onNext}
      onClick={onNext ?? undefined}
      title={nextLabel ? `Next: ${nextLabel} (])` : "No next item"}
    >
      <span className={styles.stepperText}>
        <span className={styles.stepperDir}>Next</span>
        {nextLabel && <span className={styles.stepperLabel}>{nextLabel}</span>}
      </span>
      <ChevronRight size={ICON_SIZE.sm} aria-hidden="true" />
    </button>
  </nav>
);

export type SectionTone = "primary" | "shared" | "muted";

const sectionToneClass: Record<SectionTone, string> = {
  primary: "",
  shared: styles.sectionToneShared,
  muted: styles.sectionToneMuted,
};

export const LineDeltaBadge: React.FC<{
  lineDelta: LineDelta;
  className?: string;
}> = ({ lineDelta, className }) => {
  if (lineDelta.added === 0 && lineDelta.removed === 0) return null;
  return (
    <span className={`${styles.symbolLineDelta} ${className ?? ""}`}>
      <span className={styles.deltaAdd}>+{lineDelta.added}</span>
      <span className={styles.deltaDel}>-{lineDelta.removed}</span>
    </span>
  );
};

/**
 * Collapsed state owned by the collapsible region itself, opening whenever a
 * fresh reveal request (identified by `revealSeq`) targets it. A region that
 * mounts while a request is active starts open.
 */
function useRevealable(defaultCollapsed: boolean, revealSeq: number | null) {
  const [collapsed, setCollapsed] = useState(
    () => defaultCollapsed && revealSeq === null,
  );
  const [handledSeq, setHandledSeq] = useState(revealSeq ?? 0);
  if (revealSeq !== null && revealSeq !== handledSeq) {
    setHandledSeq(revealSeq);
    if (collapsed) setCollapsed(false);
  }
  return [collapsed, setCollapsed] as const;
}

const HeaderTaskButton: React.FC<{
  title: string;
  onClick: (event: React.MouseEvent<HTMLButtonElement>) => void;
}> = ({ title, onClick }) => (
  <button
    type="button"
    className={styles.headerTaskBtn}
    onClick={onClick}
    title={title}
    aria-label={title}
  >
    <BotMessageSquare size={ICON_SIZE.xs} aria-hidden="true" />
    <span>Task</span>
  </button>
);

export const Section: React.FC<{
  id?: string;
  dataTaskGroup?: string;
  tone?: SectionTone;
  title: React.ReactNode;
  subtitle?: React.ReactNode;
  meta?: React.ReactNode;
  metaTitle?: string;
  headerAction?: React.ReactNode;
  lineDelta?: LineDelta;
  signals?: ChangeSignal[];
  defaultCollapsed?: boolean;
  revealSeq?: number | null;
  children: React.ReactNode;
}> = ({
  id,
  dataTaskGroup,
  tone = "muted",
  title,
  subtitle,
  meta,
  metaTitle,
  headerAction,
  lineDelta,
  signals,
  defaultCollapsed = false,
  revealSeq = null,
  children,
}) => {
  const [isCollapsed, setIsCollapsed] = useRevealable(
    defaultCollapsed,
    revealSeq,
  );
  const hasLineDelta =
    lineDelta !== undefined && (lineDelta.added > 0 || lineDelta.removed > 0);
  const hasMeta = Boolean(meta) || hasLineDelta;

  return (
    <section
      id={id}
      data-task-group={dataTaskGroup}
      className={`${styles.groupSection} ${sectionToneClass[tone]}`}
    >
      <div className={styles.groupHeader}>
        <button
          type="button"
          className={styles.groupHeaderToggle}
          onClick={() => setIsCollapsed((v) => !v)}
        >
          <div className={styles.groupTitleRow}>
            <h3 className={styles.groupTitle}>{title}</h3>
            <div className={styles.groupHeaderRight}>
              {hasMeta && (
                <span className={styles.groupMeta} title={metaTitle}>
                  {meta}
                  {lineDelta && <LineDeltaBadge lineDelta={lineDelta} />}
                </span>
              )}
              <Chevron open={!isCollapsed} className={styles.groupChevron} />
            </div>
          </div>
        </button>
        {headerAction && (
          <div className={styles.groupHeaderAction}>{headerAction}</div>
        )}
      </div>

      {!isCollapsed && (
        <div className={styles.groupBody}>
          {(subtitle || (signals && signals.length > 0)) && (
            <div className={styles.groupBodyMeta}>
              {subtitle}
              {signals && signals.length > 0 && (
                <div className={styles.signalRow}>
                  {signals.map((sig) => (
                    <SignalPill key={`${sig.kind}:${sig.label}`} signal={sig} />
                  ))}
                </div>
              )}
            </div>
          )}
          {children}
        </div>
      )}
    </section>
  );
};

const archetypeBadgeClass: Record<GroupArchetype, string> = {
  api_change: styles.archetypeApi,
  new_code: styles.archetypeNewCode,
  removal: styles.archetypeRemoval,
  restructure: styles.archetypeRestructure,
  wiring: styles.archetypeWiring,
  tests: styles.archetypeTests,
  logic_update: styles.archetypeLogic,
  cosmetic: styles.archetypeCosmetic,
};

const GroupSection: React.FC<{
  delta: SystemDelta;
  group: GroupSectionData;
  lineDelta: LineDelta;
  summaryState?: GroupSummaryState;
  revealSeq: number | null;
  expansion: SymbolExpansion;
  focus: SymbolFocus | null;
  contextCallerCountBySymbol: Map<string, number>;
  onJumpToSymbol: (symbolId: string) => void;
  onOpenNeighborhood: (symbolId: string) => void;
  onLoadContext?: LoadContextFn;
}> = ({
  delta,
  group,
  lineDelta,
  summaryState,
  revealSeq,
  expansion,
  focus,
  contextCallerCountBySymbol,
  onJumpToSymbol,
  onOpenNeighborhood,
  onLoadContext,
}) => {
  const tasks = useOptionalTasks();
  const scopeText = group.group.scope || archetypeLabel(group.group.archetype);
  const { primary, secondary } = splitGroupTitle(scopeText);
  const summaryText = summaryState?.text ?? group.group.summary;
  const summaryLoading = Boolean(summaryState?.loading && !summaryText);
  const badgeClass =
    archetypeBadgeClass[group.group.archetype] ?? styles.archetypeLogic;
  const [sharedCollapsed, setSharedCollapsed] = useState(false);

  const handleGroupTask = (event: React.MouseEvent<HTMLButtonElement>) => {
    event.stopPropagation();
    const anchor = buildGroupAnchor(delta, group.group.id, "changes");
    if (!anchor || !tasks) return;
    tasks.requestTaskAperture(anchor, {
      baseKind: "group",
      groupId: group.group.id,
      element: event.currentTarget,
    });
  };

  return (
    <Section
      id={groupAnchorId(group.group.id)}
      dataTaskGroup={group.group.id}
      tone="primary"
      headerAction={
        tasks ? (
          <HeaderTaskButton
            title={`Create a Task for ${scopeText}`}
            onClick={handleGroupTask}
          />
        ) : null
      }
      title={
        <span className={styles.groupTitleComposite}>
          <span className={`${styles.archetypeBadge} ${badgeClass}`}>
            {archetypeLabel(group.group.archetype)}
          </span>
          <span className={styles.groupScopeText} title={scopeText}>
            <span className={styles.groupTitlePrimary}>{primary}</span>
            {secondary && (
              <span className={styles.groupTitleSecondary}> {secondary}</span>
            )}
          </span>
        </span>
      }
      subtitle={
        summaryText ? (
          <p className={styles.groupIntentSubtitle}>{summaryText}</p>
        ) : summaryLoading ? (
          <div
            className={styles.groupIntentShimmer}
            role="status"
            aria-label="Generating group summary"
          />
        ) : null
      }
      meta={
        <>
          <span>
            {group.files.length} {group.files.length === 1 ? "file" : "files"}
          </span>
          <span>
            {group.group.symbol_ids.length}{" "}
            {group.group.symbol_ids.length === 1 ? "symbol" : "symbols"}
          </span>
        </>
      }
      metaTitle={group.files.join("\n")}
      lineDelta={lineDelta}
      signals={group.signals}
      revealSeq={revealSeq}
    >
      {group.sharedSymbols.length > 0 && (
        <div className={styles.sharedSymbolsBlock}>
          <button
            type="button"
            className={styles.sharedSymbolsHeader}
            onClick={() => setSharedCollapsed((v) => !v)}
          >
            <div className={styles.fileSymbolBlockTitleRow}>
              <Chevron open={!sharedCollapsed} />
              <span className={styles.sharedSymbolsTitle}>Shared</span>
              <span className={styles.fileSymbolBlockCount}>
                {group.sharedSymbols.length}{" "}
                {group.sharedSymbols.length === 1 ? "symbol" : "symbols"}
              </span>
            </div>
          </button>
          {!sharedCollapsed && (
            <SymbolTreeList
              symbols={group.sharedSymbols}
              expansion={expansion}
              showFile
              focus={focus}
              contextCallerCountBySymbol={contextCallerCountBySymbol}
              onJumpToSymbol={onJumpToSymbol}
              onOpenNeighborhood={onOpenNeighborhood}
              onLoadContext={onLoadContext}
            />
          )}
        </div>
      )}

      <SymbolTreeList
        symbols={group.symbols}
        expansion={expansion}
        showFile
        focus={focus}
        contextCallerCountBySymbol={contextCallerCountBySymbol}
        onJumpToSymbol={onJumpToSymbol}
        onOpenNeighborhood={onOpenNeighborhood}
        onLoadContext={onLoadContext}
      />
    </Section>
  );
};

const SymbolTreeList: React.FC<{
  symbols: GroupSymbol[];
  anchorPrefix?: string;
  expansion: SymbolExpansion;
  showFile?: boolean;
  hideRedundantNew?: boolean;
  focus: SymbolFocus | null;
  contextCallerCountBySymbol: Map<string, number>;
  onJumpToSymbol: (symbolId: string) => void;
  onOpenNeighborhood: (symbolId: string) => void;
  onLoadContext?: LoadContextFn;
}> = ({
  symbols,
  anchorPrefix,
  expansion,
  showFile = false,
  hideRedundantNew = false,
  focus,
  contextCallerCountBySymbol,
  onJumpToSymbol,
  onOpenNeighborhood,
  onLoadContext,
}) => {
  const symbolTree = useMemo(() => nestSymbolsByDepth(symbols), [symbols]);

  const renderSymbolNode = (treeNode: SymbolTreeNode): React.ReactNode => {
    const { symbol: item, stickyDepth, children } = treeNode;
    return (
      <SymbolCard
        key={`${expansion}:${item.symbol.id}`}
        item={item}
        stickyDepth={stickyDepth}
        anchorPrefix={anchorPrefix}
        expansion={expansion}
        embedded
        showFile={showFile}
        hideRedundantNew={hideRedundantNew}
        focus={focus?.id === item.symbol.id ? focus : null}
        unchangedCallerCount={
          contextCallerCountBySymbol.get(item.symbol.id) ?? 0
        }
        onJumpToSymbol={onJumpToSymbol}
        onOpenNeighborhood={onOpenNeighborhood}
        onLoadContext={onLoadContext}
      >
        {children.length > 0 ? children.map(renderSymbolNode) : undefined}
      </SymbolCard>
    );
  };

  return (
    <div className={styles.symbolTreeList}>
      {symbolTree.map(renderSymbolNode)}
    </div>
  );
};

export const FileSymbolBlock: React.FC<{
  id?: string;
  anchorPrefix?: string;
  file: string;
  shortFile: string;
  allCreated: boolean;
  symbols: GroupSymbol[];
  signals?: ChangeSignal[];
  lineDelta?: { added: number; removed: number };
  expansion: SymbolExpansion;
  focus: SymbolFocus | null;
  contextCallerCountBySymbol: Map<string, number>;
  onJumpToSymbol: (symbolId: string) => void;
  onOpenNeighborhood: (symbolId: string) => void;
  onLoadContext?: LoadContextFn;
}> = ({
  id,
  anchorPrefix,
  file,
  shortFile,
  allCreated,
  symbols,
  signals,
  lineDelta,
  expansion,
  focus,
  contextCallerCountBySymbol,
  onJumpToSymbol,
  onOpenNeighborhood,
  onLoadContext,
}) => {
  const blockFocus =
    focus && symbols.some((s) => s.symbol.id === focus.id) ? focus : null;
  const [collapsed, setCollapsed] = useRevealable(
    false,
    blockFocus?.seq ?? null,
  );

  const showNewFileBadge = allCreated && symbols.length >= 2;
  const { dir: dirPrefix, basename: fileName } = splitFileLabel(shortFile);

  return (
    <div id={id} className={styles.fileSymbolBlock}>
      <button
        type="button"
        className={styles.fileSymbolBlockHeader}
        onClick={() => setCollapsed((v) => !v)}
      >
        <div className={styles.fileSymbolBlockTitleRow}>
          <Chevron open={!collapsed} />
          <span className={styles.fileSymbolBlockName} title={file}>
            {dirPrefix}
            {fileName}
          </span>
          {showNewFileBadge && <Pill tone="green">new</Pill>}
          <span className={styles.fileSymbolBlockCount}>
            {symbols.length} {symbols.length === 1 ? "symbol" : "symbols"}
          </span>
          {lineDelta && (lineDelta.added > 0 || lineDelta.removed > 0) && (
            <span className={styles.symbolLineDelta}>
              {lineDelta.added > 0 && (
                <span className={styles.deltaAdd}>+{lineDelta.added}</span>
              )}
              {lineDelta.removed > 0 && (
                <span className={styles.deltaDel}>-{lineDelta.removed}</span>
              )}
            </span>
          )}
        </div>
      </button>

      {!collapsed && (
        <div className={styles.fileSymbolBlockBody}>
          {signals && signals.length > 0 && (
            <div className={`${styles.signalRow} ${styles.fileSignalRow}`}>
              {signals.map((sig) => (
                <SignalPill key={`${sig.kind}:${sig.label}`} signal={sig} />
              ))}
            </div>
          )}
          <SymbolTreeList
            symbols={symbols}
            anchorPrefix={anchorPrefix}
            expansion={expansion}
            hideRedundantNew={showNewFileBadge}
            focus={blockFocus}
            contextCallerCountBySymbol={contextCallerCountBySymbol}
            onJumpToSymbol={onJumpToSymbol}
            onOpenNeighborhood={onOpenNeighborhood}
            onLoadContext={onLoadContext}
          />
        </div>
      )}
    </div>
  );
};

const edgeRelClass: Record<string, string> = {
  added: styles.edgeRelAdded,
  removed: styles.edgeRelRemoved,
  neutral: "",
};

const opTone: Record<string, PillTone> = {
  created: "green",
  deleted: "red",
  signature_changed: "amber",
  visibility_changed: "amber",
};

const SymbolCard: React.FC<{
  item: GroupSymbol;
  stickyDepth?: number;
  anchorPrefix?: string;
  expansion: SymbolExpansion;
  embedded?: boolean;
  showFile?: boolean;
  hideRedundantNew?: boolean;
  focus: SymbolFocus | null;
  unchangedCallerCount: number;
  onJumpToSymbol: (symbolId: string) => void;
  onOpenNeighborhood: (symbolId: string) => void;
  onLoadContext?: LoadContextFn;
  children?: React.ReactNode;
}> = ({
  item,
  stickyDepth = 0,
  anchorPrefix,
  expansion,
  embedded = false,
  showFile = !embedded,
  hideRedundantNew = false,
  focus,
  unchangedCallerCount,
  onJumpToSymbol,
  onOpenNeighborhood,
  onLoadContext,
  children,
}) => {
  const {
    symbol: node,
    depth,
    relation,
    edgeChange,
    isSharedHub,
    hubCallerCount,
    crossRefs,
    signals,
    lineDelta,
  } = item;
  const tasks = useOptionalTasks();
  const [localRaw, setLocalRaw] = useState(false);

  const isCollapsedByDefault =
    expansion === "collapsed" || node.recommended_view === "collapsed";
  const [isCollapsed, setIsCollapsed] = useRevealable(
    isCollapsedByDefault,
    focus?.seq ?? null,
  );
  const isExpanded = !isCollapsed;

  const useRaw = localRaw;
  const isReplacement = node.recommended_view === "replacement";
  const hasViewToggle =
    isReplacement ||
    (node.recommended_view === "structural" &&
      (node.structural_hunks?.length ?? 0) > 0);

  const file = symbolFile(node);
  const fileLabel = splitFileLabel(compactFileLabel(file));
  const extractedFrom = item.extractedFrom ?? symbolExtractedFrom(node);
  const visibleOps = node.ops.filter((op) => {
    if (hideRedundantNew && node.ops.length === 1 && op === "created") {
      return false;
    }
    if (extractedFrom && op === "extracted_from") {
      return false;
    }
    return true;
  });

  const wrapperStyle: React.CSSProperties | undefined =
    depth > 0
      ? ({ "--symbol-depth": depth } as React.CSSProperties)
      : undefined;

  return (
    <div
      id={`${anchorPrefix ?? ""}${symbolAnchorId(node.id)}`}
      data-task-symbol={node.id}
      data-task-file={file || undefined}
      data-sticky-depth={stickyDepth}
      className={`${styles.symbolWrapper} ${embedded ? styles.symbolWrapperEmbedded : ""} ${depth > 0 ? styles.depthNested : ""}`}
      style={wrapperStyle}
    >
      <article
        className={`${styles.symbolCard} ${embedded ? styles.symbolCardEmbedded : ""} ${isSharedHub ? styles.symbolCardHub : ""}`}
      >
        <div className={styles.symbolCardHeader}>
          <div className={styles.symbolHeaderLeft}>
            <button
              type="button"
              className={styles.symbolHeaderToggle}
              onClick={() => setIsCollapsed((v) => !v)}
            >
              <Chevron open={isExpanded} />
              {relation && (
                <span
                  className={`${styles.symbolRelInline} ${edgeRelClass[edgeChange ?? "neutral"] ?? ""}`}
                  title={treeRelationTooltip(relation, edgeChange)}
                >
                  <CornerDownRight
                    size={ICON_SIZE.xs}
                    className={styles.symbolEdgeArrow}
                    aria-hidden="true"
                  />
                  {relation}
                </span>
              )}
              <span className={styles.symbolName} title={node.qualified_name}>
                {node.qualified_name}
              </span>
              {isSharedHub && hubCallerCount && (
                <Pill tone="purple" className={styles.hubPill}>
                  <span>shared</span>
                  <span>{hubCallerCount} callers</span>
                </Pill>
              )}
              {showFile && file && (
                <span className={styles.symbolFileChip} title={file}>
                  {fileLabel.dir}
                  {fileLabel.basename}
                </span>
              )}
              {visibleOps.map((op) => (
                <Pill key={op} tone={opTone[op] ?? "accent"}>
                  {shortOp(op)}
                </Pill>
              ))}
            </button>
            {extractedFrom &&
              (extractedFrom.in_delta ? (
                <button
                  type="button"
                  className={`${styles.extractedFromBadge} ${styles.extractedFromClickable}`}
                  onClick={(e) => {
                    e.stopPropagation();
                    onJumpToSymbol(extractedFrom.id);
                  }}
                  title={`Jump to ${extractedFrom.name}`}
                >
                  <span>
                    Extracted from <strong>{extractedFrom.name}</strong>
                  </span>
                  <ArrowUpRight
                    size={ICON_SIZE.sm}
                    className={styles.extractedFromArrow}
                    aria-hidden="true"
                  />
                </button>
              ) : (
                <span
                  className={styles.extractedFromBadge}
                  title={`Extracted from ${extractedFrom.name} (not in delta)`}
                >
                  Extracted from <strong>{extractedFrom.name}</strong>
                </span>
              ))}
          </div>

          <div className={styles.symbolHeaderRight}>
            {signals
              .filter((sig) => sig.kind !== "impact")
              .map((sig) => (
                <SignalPill key={`${sig.kind}:${sig.label}`} signal={sig} />
              ))}
            {unchangedCallerCount > 0 && (
              <button
                type="button"
                className={`${styles.signalPill} ${styles.signalImpact} ${styles.signalBtn}`}
                onClick={() => onOpenNeighborhood(node.id)}
                title={`Inspect ${unchangedCallerCount} unchanged ${unchangedCallerCount === 1 ? "caller" : "callers"} in the repository`}
              >
                {unchangedCallerCount}{" "}
                {unchangedCallerCount === 1 ? "caller" : "callers"}
                <ArrowUpRight size={ICON_SIZE.sm} aria-hidden="true" />
              </button>
            )}
            {isExpanded && hasViewToggle && (
              <Button
                size="xs"
                variant={useRaw ? "active" : "ghost"}
                className={styles.symbolGhostBtn}
                onClick={() => setLocalRaw((v) => !v)}
              >
                {isReplacement
                  ? useRaw
                    ? "Split"
                    : "Unified"
                  : useRaw
                    ? "Auto"
                    : "Raw"}
              </Button>
            )}
            {(lineDelta.added > 0 || lineDelta.removed > 0) && (
              <span className={styles.symbolLineDelta}>
                {lineDelta.added > 0 && (
                  <span className={styles.deltaAdd}>+{lineDelta.added}</span>
                )}
                {lineDelta.removed > 0 && (
                  <span className={styles.deltaDel}>-{lineDelta.removed}</span>
                )}
              </span>
            )}
            {tasks && file && (
              <HeaderTaskButton
                title={`Create a Task for ${node.qualified_name}`}
                onClick={(event) => {
                  event.stopPropagation();
                  const anchor = buildSymbolAnchor(node, "changes");
                  if (!anchor) return;
                  tasks.requestTaskAperture(anchor, {
                    baseKind: "symbol",
                    element: event.currentTarget,
                  });
                }}
              />
            )}
          </div>
        </div>

        {crossRefs.length > 0 && (
          <div className={styles.symbolCrossrefs}>
            {crossRefs.map((ref) => (
              <button
                type="button"
                key={ref.targetId}
                className={`${styles.crossrefChip} ${
                  ref.scope === "shared" ? styles.crossrefShared : ""
                } ${
                  ref.change === "added"
                    ? styles.crossrefAdded
                    : ref.change === "removed"
                      ? styles.crossrefRemoved
                      : ""
                }`}
                onClick={() => onJumpToSymbol(ref.targetId)}
                title={`${crossRefTooltip(ref.relation, ref.name, ref.change)} Jump to ${ref.name}`}
              >
                <span className={styles.crossrefLabel}>
                  <ArrowRight size={ICON_SIZE.xs} aria-hidden="true" />
                  {ref.relation} <strong>{ref.name}</strong>
                </span>
                {ref.scope === "shared" ? (
                  <ArrowUp
                    size={ICON_SIZE.sm}
                    className={styles.crossrefArrow}
                    aria-hidden="true"
                  />
                ) : (
                  <ArrowUpRight
                    size={ICON_SIZE.sm}
                    className={styles.crossrefArrow}
                    aria-hidden="true"
                  />
                )}
              </button>
            ))}
          </div>
        )}

        {isExpanded && (
          <div className={styles.symbolCardBody}>
            <SymbolDiffContent
              symbol={node}
              useRaw={useRaw}
              onLoadContext={onLoadContext}
            />
          </div>
        )}

        {children && <div className={styles.symbolChildren}>{children}</div>}
      </article>
    </div>
  );
};

export const FileDiffCard: React.FC<{
  raw: FileDiff;
  defaultCollapsed: boolean;
  anchorPrefix?: string;
}> = ({ raw, defaultCollapsed, anchorPrefix }) => {
  const tasks = useOptionalTasks();
  const [expanded, setExpanded] = useState(!defaultCollapsed);

  const lastSlash = raw.file.lastIndexOf("/");
  const dirPrefix = lastSlash >= 0 ? raw.file.slice(0, lastSlash + 1) : "";
  const fileName = lastSlash >= 0 ? raw.file.slice(lastSlash + 1) : raw.file;

  return (
    <div
      id={`${anchorPrefix ?? ""}${fileDiffAnchorId(raw.file)}`}
      data-task-hunk-file={raw.file}
      data-task-file={raw.file}
      className={`${styles.fileSymbolBlock} ${styles.fileDiffCard}`}
    >
      <div className={styles.fileSymbolBlockHeader}>
        <button
          type="button"
          className={styles.fileSymbolBlockToggle}
          onClick={() => setExpanded((v) => !v)}
        >
          <div className={styles.fileSymbolBlockTitleRow}>
            <Chevron open={expanded} />
            <span className={styles.fileSymbolBlockName} title={raw.file}>
              {dirPrefix}
              {fileName}
            </span>
            <Pill>{raw.reason}</Pill>
            <span
              className={`${styles.fileSymbolBlockCount} ${styles.symbolLineDelta}`}
            >
              <span className={styles.deltaAdd}>+{raw.added_lines}</span>
              <span className={styles.deltaDel}>-{raw.removed_lines}</span>
            </span>
          </div>
        </button>
        {tasks && (
          <HeaderTaskButton
            title={`Create a Task for ${fileBasename(raw.file)}`}
            onClick={(event) => {
              event.stopPropagation();
              tasks.requestTaskAperture(
                {
                  surface: "changes",
                  file: raw.file,
                  scopeLabel: fileBasename(raw.file),
                },
                {
                  baseKind: "file",
                  element: event.currentTarget,
                },
              );
            }}
          />
        )}
      </div>
      {expanded && (
        <div className={`${styles.fileSymbolBlockBody} ${styles.fileDiffBody}`}>
          <UnifiedDiffBlock diff={raw.unified_diff} filePath={raw.file} />
        </div>
      )}
    </div>
  );
};

const signalKindClass: Record<ChangeSignal["kind"], string> = {
  coupling: styles.signalWarn,
  visibility: styles.signalWarn,
  bloat: styles.signalWarn,
  contract: styles.signalContract,
  impact: styles.signalImpact,
};

export const SignalPill: React.FC<{ signal: ChangeSignal }> = ({ signal }) => (
  <span
    className={`${styles.signalPill} ${signalKindClass[signal.kind]}`}
    title={signal.title ?? signal.label}
  >
    {signal.label}
  </span>
);
