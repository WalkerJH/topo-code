import {
  ArrowRight,
  ArrowUp,
  ArrowUpRight,
  ChevronsDownUp,
  ChevronsUpDown,
  CornerDownRight,
} from "lucide-react";
import React, { useMemo, useRef, useState } from "react";
import {
  type LoadContextFn,
  NodeDiffContent,
  UnifiedDiffBlock,
} from "./DiffPane";
import {
  buildFlowDocument,
  type ChangeSignal,
  compactFileLabel,
  computeLineDelta,
  crossRefTooltip,
  type FlowSection,
  type FlowStep,
  type FlowStepTreeNode,
  flowAnchorId,
  groupConsecutiveStepsByFile,
  type LineDelta,
  nestStepsByDepth,
  nodeAnchorId,
  type StandaloneFileGroup,
  shortOp,
  splitFlowTitle,
  sumLineDeltas,
  treeRelationTooltip,
  unmappedAnchorId,
} from "./flowLayout";
import styles from "./Narrative.module.css";
import { Button } from "./primitives/Button";
import { Chevron } from "./primitives/Chevron";
import { EmptyState } from "./primitives/EmptyState";
import { Pill, type PillTone } from "./primitives/Pill";
import {
  type NodeFocus,
  type ScrollTarget,
  useScrollToTarget,
} from "./scrollTarget";
import shared from "./shared.module.css";
import { ICON_SIZE } from "./tokens";
import {
  archetypeLabel,
  type ClusterArchetype,
  type ClusterSummaryState,
  nodeExtractedFrom,
  nodeFile,
  type RawFileDiff,
  type SystemDelta,
} from "./types";

export type ViewDensity = "code" | "skim";

interface ClusterViewProps {
  delta: SystemDelta;
  scrollTarget: ScrollTarget | null;
  clusterSummaries?: Record<string, ClusterSummaryState>;
  onJumpToNode: (nodeId: string) => void;
  onOpenNeighborhood: (nodeId: string) => void;
  onLoadContext?: LoadContextFn;
}

export const ClusterView: React.FC<ClusterViewProps> = React.memo(
  function ClusterView({
    delta,
    scrollTarget,
    clusterSummaries,
    onJumpToNode,
    onOpenNeighborhood,
    onLoadContext,
  }) {
    const [density, setDensity] = useState<ViewDensity>("code");
    const containerRef = useRef<HTMLElement | null>(null);

    const doc = useMemo(() => buildFlowDocument(delta), [delta]);
    const focus: NodeFocus | null =
      scrollTarget?.type === "node" ? scrollTarget : null;
    const focusFlowId = focus ? doc.flowIdByNodeId.get(focus.id) : undefined;
    const revealFlowId =
      scrollTarget?.type === "flow" ? scrollTarget.clusterId : focusFlowId;
    const revealSeq = scrollTarget?.seq ?? null;
    const mechanicalRevealSeq =
      focus && doc.mechanicalNodes.some((n) => n.id === focus.id)
        ? focus.seq
        : null;

    useScrollToTarget(containerRef, scrollTarget);

    const sharedLineDelta = sumLineDeltas(
      doc.sharedNodes.map((s) => s.lineDelta),
    );
    const standaloneLineDelta = sumLineDeltas(
      doc.standaloneGroups.flatMap((g) => g.steps.map((s) => s.lineDelta)),
    );
    const mechanicalLineDelta = sumLineDeltas(
      doc.mechanicalNodes.map((n) => computeLineDelta(n)),
    );
    const unmappedLineDelta = sumLineDeltas(
      doc.unmappedHunks.map((u) => ({
        added: u.added_lines,
        removed: u.removed_lines,
      })),
    );

    const isEmpty =
      doc.flows.length === 0 &&
      doc.sharedNodes.length === 0 &&
      doc.standaloneGroups.length === 0 &&
      doc.mechanicalNodes.length === 0 &&
      doc.unmappedHunks.length === 0;

    return (
      <main
        className={`${shared.main} ${styles.narrativeMain}`}
        ref={containerRef}
      >
        <div className={styles.toolbar}>
          <div className={styles.toolbarRight}>
            <span className={styles.scopeTitle}>
              <span className={styles.stats}>
                {doc.flows.length > 0 && (
                  <span>
                    {doc.flows.length}{" "}
                    {doc.flows.length === 1 ? "group" : "groups"}
                  </span>
                )}
                <span>{doc.totalFiles} files</span>
                <span>{doc.totalChangedNodes} symbols</span>
                {(doc.totalLineDelta.added > 0 ||
                  doc.totalLineDelta.removed > 0) && (
                  <span className={styles.statsDelta}>
                    <span className={styles.deltaAdd}>
                      +{doc.totalLineDelta.added}
                    </span>
                    <span className={styles.deltaDel}>
                      -{doc.totalLineDelta.removed}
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
            {/* Shared Across Groups */}
            {doc.sharedNodes.length > 0 && (
              <ChapterSection
                tone="shared"
                title="Shared Across Groups"
                meta={`${doc.sharedNodes.length} ${doc.sharedNodes.length === 1 ? "symbol" : "symbols"}`}
                lineDelta={sharedLineDelta}
              >
                {groupConsecutiveStepsByFile(doc.sharedNodes).map((fg) => (
                  <FileStepBlock
                    key={`${fg.file}:${fg.steps[0]?.node.id ?? ""}`}
                    file={fg.file}
                    shortFile={fg.shortFile}
                    allCreated={fg.allCreated}
                    steps={fg.steps}
                    density={density}
                    focus={focus}
                    contextCallerCountByNode={doc.contextCallerCountByNode}
                    onJumpToNode={onJumpToNode}
                    onOpenNeighborhood={onOpenNeighborhood}
                    onLoadContext={onLoadContext}
                  />
                ))}
              </ChapterSection>
            )}

            {/* Groups */}
            {doc.flows.map((flow) => (
              <FlowSectionBlock
                key={flow.cluster.id}
                flow={flow}
                lineDelta={flow.lineDelta}
                summaryState={clusterSummaries?.[flow.cluster.id]}
                revealSeq={revealFlowId === flow.cluster.id ? revealSeq : null}
                density={density}
                focus={focusFlowId === flow.cluster.id ? focus : null}
                contextCallerCountByNode={doc.contextCallerCountByNode}
                onJumpToNode={onJumpToNode}
                onOpenNeighborhood={onOpenNeighborhood}
                onLoadContext={onLoadContext}
              />
            ))}

            {/* Ungrouped Changes */}
            {doc.standaloneGroups.length > 0 && (
              <ChapterSection
                tone="muted"
                title="Ungrouped Changes"
                meta={`${doc.standaloneGroups.length} ${doc.standaloneGroups.length === 1 ? "file" : "files"}`}
                lineDelta={standaloneLineDelta}
              >
                {doc.standaloneGroups.map((group) => (
                  <StandaloneFileBlock
                    key={group.file}
                    group={group}
                    density={density}
                    focus={focus}
                    contextCallerCountByNode={doc.contextCallerCountByNode}
                    onJumpToNode={onJumpToNode}
                    onOpenNeighborhood={onOpenNeighborhood}
                    onLoadContext={onLoadContext}
                  />
                ))}
              </ChapterSection>
            )}

            {/* Mechanical & Cosmetic */}
            {doc.mechanicalNodes.length > 0 && (
              <ChapterSection
                tone="muted"
                title="Cosmetic"
                meta={`${doc.mechanicalNodes.length} ${doc.mechanicalNodes.length === 1 ? "symbol" : "symbols"}`}
                lineDelta={mechanicalLineDelta}
                defaultCollapsed
                revealSeq={mechanicalRevealSeq}
              >
                {doc.mechanicalNodes.map((node) => {
                  const step: FlowStep = {
                    node,
                    depth: 0,
                    extractedFrom: nodeExtractedFrom(node),
                    crossRefs: [],
                    signals: [],
                    lineDelta: computeLineDelta(node),
                  };
                  return (
                    <FlowStepCard
                      key={`${density}:${node.id}`}
                      step={step}
                      density="skim"
                      focus={focus?.id === node.id ? focus : null}
                      unchangedCallerCount={
                        doc.contextCallerCountByNode.get(node.id) ?? 0
                      }
                      onJumpToNode={onJumpToNode}
                      onOpenNeighborhood={onOpenNeighborhood}
                      onLoadContext={onLoadContext}
                    />
                  );
                })}
              </ChapterSection>
            )}

            {/* Unmapped Files */}
            {doc.unmappedHunks.length > 0 && (
              <ChapterSection
                tone="muted"
                title="Unmapped Files"
                meta={`${doc.unmappedHunks.length} ${doc.unmappedHunks.length === 1 ? "file" : "files"}`}
                lineDelta={unmappedLineDelta}
              >
                {doc.unmappedHunks.map((raw) => (
                  <UnmappedCard
                    key={`${density}:${raw.file}:${raw.reason}`}
                    raw={raw}
                    defaultCollapsed={density === "skim"}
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

export type ChapterTone = "primary" | "shared" | "muted";

const chapterToneClass: Record<ChapterTone, string> = {
  primary: "",
  shared: styles.chapterToneShared,
  muted: styles.chapterToneMuted,
};

export const LineDeltaBadge: React.FC<{
  lineDelta: LineDelta;
  className?: string;
}> = ({ lineDelta, className }) => {
  if (lineDelta.added === 0 && lineDelta.removed === 0) return null;
  return (
    <span className={`${styles.stepLineDelta} ${className ?? ""}`}>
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

export const ChapterSection: React.FC<{
  id?: string;
  tone?: ChapterTone;
  title: React.ReactNode;
  subtitle?: React.ReactNode;
  meta?: React.ReactNode;
  metaTitle?: string;
  lineDelta?: LineDelta;
  signals?: ChangeSignal[];
  defaultCollapsed?: boolean;
  revealSeq?: number | null;
  children: React.ReactNode;
}> = ({
  id,
  tone = "muted",
  title,
  subtitle,
  meta,
  metaTitle,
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

  return (
    <section
      id={id}
      className={`${styles.flowSection} ${chapterToneClass[tone]}`}
    >
      <button
        type="button"
        className={styles.flowHeader}
        onClick={() => setIsCollapsed((v) => !v)}
      >
        <div className={styles.flowTitleRow}>
          <h3 className={styles.flowTitle}>{title}</h3>
          {meta && (
            <span className={styles.flowMeta} title={metaTitle}>
              {meta}
            </span>
          )}
          {lineDelta && (
            <LineDeltaBadge
              lineDelta={lineDelta}
              className={styles.flowLineDelta}
            />
          )}
          <Chevron open={!isCollapsed} className={styles.flowChevron} />
        </div>
      </button>

      {!isCollapsed && (
        <div className={styles.flowBody}>
          {(subtitle || (signals && signals.length > 0)) && (
            <div className={styles.flowBodyMeta}>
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

const archetypeBadgeClass: Record<ClusterArchetype, string> = {
  api_change: styles.archetypeApi,
  new_feature: styles.archetypeFeature,
  removal: styles.archetypeRemoval,
  refactor: styles.archetypeRefactor,
  wiring: styles.archetypeWiring,
  tests: styles.archetypeTests,
  logic_update: styles.archetypeLogic,
  mechanical: styles.archetypeMechanical,
};

const FlowSectionBlock: React.FC<{
  flow: FlowSection;
  lineDelta: LineDelta;
  summaryState?: ClusterSummaryState;
  revealSeq: number | null;
  density: ViewDensity;
  focus: NodeFocus | null;
  contextCallerCountByNode: Map<string, number>;
  onJumpToNode: (nodeId: string) => void;
  onOpenNeighborhood: (nodeId: string) => void;
  onLoadContext?: LoadContextFn;
}> = ({
  flow,
  lineDelta,
  summaryState,
  revealSeq,
  density,
  focus,
  contextCallerCountByNode,
  onJumpToNode,
  onOpenNeighborhood,
  onLoadContext,
}) => {
  const scopeText =
    flow.cluster.scope || archetypeLabel(flow.cluster.archetype);
  const { primary, secondary } = splitFlowTitle(scopeText);
  const summaryText = summaryState?.text ?? flow.cluster.summary;
  const summaryLoading = Boolean(summaryState?.loading && !summaryText);
  const badgeClass =
    archetypeBadgeClass[flow.cluster.archetype] ?? styles.archetypeLogic;
  const [sharedCollapsed, setSharedCollapsed] = useState(false);

  return (
    <ChapterSection
      id={flowAnchorId(flow.cluster.id)}
      tone="primary"
      title={
        <span className={styles.flowTitleComposite}>
          <span className={`${styles.archetypeBadge} ${badgeClass}`}>
            {archetypeLabel(flow.cluster.archetype)}
          </span>
          <span className={styles.flowScopeText} title={scopeText}>
            <span className={styles.flowTitlePrimary}>{primary}</span>
            {secondary && (
              <span className={styles.flowTitleSecondary}> {secondary}</span>
            )}
          </span>
        </span>
      }
      subtitle={
        summaryText ? (
          <p className={styles.flowIntentSubtitle}>{summaryText}</p>
        ) : summaryLoading ? (
          <div
            className={styles.flowIntentShimmer}
            role="status"
            aria-label="Generating group summary"
          />
        ) : null
      }
      meta={
        <>
          <span>{flow.cluster.node_ids.length} symbols</span>
          {flow.fileSummary && <span>{flow.fileSummary}</span>}
        </>
      }
      metaTitle={flow.files.join("\n")}
      lineDelta={lineDelta}
      signals={flow.signals}
      revealSeq={revealSeq}
    >
      {flow.sharedFoundations.length > 0 && (
        <div className={styles.sharedFoundationsBlock}>
          <button
            type="button"
            className={styles.sharedFoundationsHeader}
            onClick={() => setSharedCollapsed((v) => !v)}
          >
            <div className={styles.fileStepBlockTitleRow}>
              <Chevron open={!sharedCollapsed} />
              <span className={styles.sharedFoundationsTitle}>Shared</span>
              <span className={styles.fileStepBlockCount}>
                {flow.sharedFoundations.length}{" "}
                {flow.sharedFoundations.length === 1 ? "symbol" : "symbols"}
              </span>
            </div>
          </button>
          {!sharedCollapsed && (
            <div className={styles.sharedFoundationsBody}>
              {groupConsecutiveStepsByFile(flow.sharedFoundations).map((fg) => (
                <FileStepBlock
                  key={`shared:${fg.file}:${fg.steps[0]?.node.id ?? ""}`}
                  file={fg.file}
                  shortFile={fg.shortFile}
                  allCreated={fg.allCreated}
                  steps={fg.steps}
                  density={density}
                  focus={focus}
                  contextCallerCountByNode={contextCallerCountByNode}
                  onJumpToNode={onJumpToNode}
                  onOpenNeighborhood={onOpenNeighborhood}
                  onLoadContext={onLoadContext}
                />
              ))}
            </div>
          )}
        </div>
      )}

      {groupConsecutiveStepsByFile(flow.steps).map((fg) => (
        <FileStepBlock
          key={`${fg.file}:${fg.steps[0]?.node.id ?? ""}`}
          file={fg.file}
          shortFile={fg.shortFile}
          allCreated={fg.allCreated}
          steps={fg.steps}
          density={density}
          focus={focus}
          contextCallerCountByNode={contextCallerCountByNode}
          onJumpToNode={onJumpToNode}
          onOpenNeighborhood={onOpenNeighborhood}
          onLoadContext={onLoadContext}
        />
      ))}
    </ChapterSection>
  );
};

const StandaloneFileBlock: React.FC<{
  group: StandaloneFileGroup;
  density: ViewDensity;
  focus: NodeFocus | null;
  contextCallerCountByNode: Map<string, number>;
  onJumpToNode: (nodeId: string) => void;
  onOpenNeighborhood: (nodeId: string) => void;
  onLoadContext?: LoadContextFn;
}> = ({
  group,
  density,
  focus,
  contextCallerCountByNode,
  onJumpToNode,
  onOpenNeighborhood,
  onLoadContext,
}) => {
  const allCreated =
    group.steps.length > 0 &&
    group.steps.every(
      (s) => s.node.ops.length === 1 && s.node.ops[0] === "created",
    );

  return (
    <FileStepBlock
      file={group.file}
      shortFile={group.shortFile}
      allCreated={allCreated}
      steps={group.steps}
      signals={group.signals}
      density={density}
      focus={focus}
      contextCallerCountByNode={contextCallerCountByNode}
      onJumpToNode={onJumpToNode}
      onOpenNeighborhood={onOpenNeighborhood}
      onLoadContext={onLoadContext}
    />
  );
};

export const FileStepBlock: React.FC<{
  id?: string;
  anchorPrefix?: string;
  file: string;
  shortFile: string;
  allCreated: boolean;
  steps: FlowStep[];
  signals?: ChangeSignal[];
  lineDelta?: { added: number; removed: number };
  density: ViewDensity;
  focus: NodeFocus | null;
  contextCallerCountByNode: Map<string, number>;
  onJumpToNode: (nodeId: string) => void;
  onOpenNeighborhood: (nodeId: string) => void;
  onLoadContext?: LoadContextFn;
}> = ({
  id,
  anchorPrefix,
  file,
  shortFile,
  allCreated,
  steps,
  signals,
  lineDelta,
  density,
  focus,
  contextCallerCountByNode,
  onJumpToNode,
  onOpenNeighborhood,
  onLoadContext,
}) => {
  const blockFocus =
    focus && steps.some((s) => s.node.id === focus.id) ? focus : null;
  const [collapsed, setCollapsed] = useRevealable(
    false,
    blockFocus?.seq ?? null,
  );

  const showNewFileBadge = allCreated && steps.length >= 2;
  const lastSlash = shortFile.lastIndexOf("/");
  const dirPrefix = lastSlash >= 0 ? shortFile.slice(0, lastSlash + 1) : "";
  const fileName = lastSlash >= 0 ? shortFile.slice(lastSlash + 1) : shortFile;
  const stepTree = useMemo(() => nestStepsByDepth(steps), [steps]);

  const renderStepNode = (treeNode: FlowStepTreeNode): React.ReactNode => {
    const { step, stickyDepth, children } = treeNode;
    return (
      <FlowStepCard
        key={`${density}:${step.node.id}`}
        step={step}
        stickyDepth={stickyDepth}
        anchorPrefix={anchorPrefix}
        density={density}
        embedded
        hideRedundantNew={showNewFileBadge}
        focus={blockFocus?.id === step.node.id ? blockFocus : null}
        unchangedCallerCount={contextCallerCountByNode.get(step.node.id) ?? 0}
        onJumpToNode={onJumpToNode}
        onOpenNeighborhood={onOpenNeighborhood}
        onLoadContext={onLoadContext}
      >
        {children.length > 0 ? children.map(renderStepNode) : undefined}
      </FlowStepCard>
    );
  };

  return (
    <div id={id} className={styles.fileStepBlock}>
      <button
        type="button"
        className={styles.fileStepBlockHeader}
        onClick={() => setCollapsed((v) => !v)}
      >
        <div className={styles.fileStepBlockTitleRow}>
          <Chevron open={!collapsed} />
          <span className={styles.fileStepBlockName} title={file}>
            {dirPrefix && (
              <span className={styles.fileStepDir}>{dirPrefix}</span>
            )}
            <span className={styles.fileStepBasename}>{fileName}</span>
          </span>
          {showNewFileBadge && <Pill tone="green">new</Pill>}
          <span className={styles.fileStepBlockCount}>
            {steps.length} {steps.length === 1 ? "symbol" : "symbols"}
          </span>
          {lineDelta && (lineDelta.added > 0 || lineDelta.removed > 0) && (
            <span className={styles.stepLineDelta}>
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
        <div className={styles.fileStepBlockBody}>
          {signals && signals.length > 0 && (
            <div className={`${styles.signalRow} ${styles.fileSignalRow}`}>
              {signals.map((sig) => (
                <SignalPill key={`${sig.kind}:${sig.label}`} signal={sig} />
              ))}
            </div>
          )}
          {stepTree.map(renderStepNode)}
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

const FlowStepCard: React.FC<{
  step: FlowStep;
  stickyDepth?: number;
  anchorPrefix?: string;
  density: ViewDensity;
  embedded?: boolean;
  hideRedundantNew?: boolean;
  focus: NodeFocus | null;
  unchangedCallerCount: number;
  onJumpToNode: (nodeId: string) => void;
  onOpenNeighborhood: (nodeId: string) => void;
  onLoadContext?: LoadContextFn;
  children?: React.ReactNode;
}> = ({
  step,
  stickyDepth = 0,
  anchorPrefix,
  density,
  embedded = false,
  hideRedundantNew = false,
  focus,
  unchangedCallerCount,
  onJumpToNode,
  onOpenNeighborhood,
  onLoadContext,
  children,
}) => {
  const {
    node,
    depth,
    relation,
    edgeChange,
    isSharedHub,
    hubCallerCount,
    crossRefs,
    signals,
    lineDelta,
  } = step;
  const [localRaw, setLocalRaw] = useState(false);

  const isCollapsedByDefault =
    density === "skim" || node.recommended_view === "collapsed";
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

  const file = nodeFile(node);
  const extractedFrom = step.extractedFrom ?? nodeExtractedFrom(node);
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
    depth > 0 ? ({ "--step-depth": depth } as React.CSSProperties) : undefined;

  return (
    <div
      id={`${anchorPrefix ?? ""}${nodeAnchorId(node.id)}`}
      data-sticky-depth={stickyDepth}
      className={`${styles.stepWrapper} ${embedded ? styles.stepWrapperEmbedded : ""} ${depth > 0 ? styles.depthNested : ""}`}
      style={wrapperStyle}
    >
      <article
        className={`${styles.stepCard} ${embedded ? styles.stepCardEmbedded : ""} ${isSharedHub ? styles.stepCardHub : ""}`}
      >
        <div className={styles.stepCardHeader}>
          <div className={styles.stepHeaderLeft}>
            <button
              type="button"
              className={styles.stepHeaderToggle}
              onClick={() => setIsCollapsed((v) => !v)}
            >
              <Chevron open={isExpanded} />
              {relation && (
                <span
                  className={`${styles.stepRelInline} ${edgeRelClass[edgeChange ?? "neutral"] ?? ""}`}
                  title={treeRelationTooltip(relation, edgeChange)}
                >
                  <CornerDownRight
                    size={ICON_SIZE.xs}
                    className={styles.stepEdgeArrow}
                    aria-hidden="true"
                  />
                  {relation}
                </span>
              )}
              <span
                className={styles.stepSymbolName}
                title={node.qualified_name}
              >
                {node.qualified_name}
              </span>
              {isSharedHub && hubCallerCount && (
                <Pill tone="purple" className={styles.hubPill}>
                  <span>shared</span>
                  <span>{hubCallerCount} callers</span>
                </Pill>
              )}
              {!embedded && (
                <span className={styles.stepFileChip} title={file}>
                  {compactFileLabel(file)}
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
                    onJumpToNode(extractedFrom.id);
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
            {(lineDelta.added > 0 || lineDelta.removed > 0) && (
              <span className={styles.stepLineDelta}>
                {lineDelta.added > 0 && (
                  <span className={styles.deltaAdd}>+{lineDelta.added}</span>
                )}
                {lineDelta.removed > 0 && (
                  <span className={styles.deltaDel}>-{lineDelta.removed}</span>
                )}
              </span>
            )}
          </div>

          <div className={styles.stepHeaderRight}>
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
                className={styles.stepGhostBtn}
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
          </div>
        </div>

        {crossRefs.length > 0 && (
          <div className={styles.stepCrossrefs}>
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
                onClick={() => onJumpToNode(ref.targetId)}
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
          <div className={styles.stepCardBody}>
            <NodeDiffContent
              node={node}
              useRaw={useRaw}
              onLoadContext={onLoadContext}
            />
          </div>
        )}

        {children && <div className={styles.stepChildren}>{children}</div>}
      </article>
    </div>
  );
};

export const UnmappedCard: React.FC<{
  raw: RawFileDiff;
  defaultCollapsed: boolean;
  anchorPrefix?: string;
}> = ({ raw, defaultCollapsed, anchorPrefix }) => {
  const [expanded, setExpanded] = useState(!defaultCollapsed);

  const lastSlash = raw.file.lastIndexOf("/");
  const dirPrefix = lastSlash >= 0 ? raw.file.slice(0, lastSlash + 1) : "";
  const fileName = lastSlash >= 0 ? raw.file.slice(lastSlash + 1) : raw.file;

  return (
    <div
      id={`${anchorPrefix ?? ""}${unmappedAnchorId(raw.file)}`}
      className={`${styles.fileStepBlock} ${styles.unmappedCard}`}
    >
      <button
        type="button"
        className={styles.fileStepBlockHeader}
        onClick={() => setExpanded((v) => !v)}
      >
        <div className={styles.fileStepBlockTitleRow}>
          <Chevron open={expanded} />
          <span className={styles.fileStepBlockName} title={raw.file}>
            {dirPrefix && (
              <span className={styles.fileStepDir}>{dirPrefix}</span>
            )}
            <span className={styles.fileStepBasename}>{fileName}</span>
          </span>
          <Pill>{raw.reason}</Pill>
          <span
            className={`${styles.fileStepBlockCount} ${styles.stepLineDelta}`}
          >
            <span className={styles.deltaAdd}>+{raw.added_lines}</span>
            <span className={styles.deltaDel}>-{raw.removed_lines}</span>
          </span>
        </div>
      </button>
      {expanded && (
        <div
          className={`${styles.fileStepBlockBody} ${styles.unmappedDiffBody}`}
        >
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
