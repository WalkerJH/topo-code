import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  ArrowRight,
  ArrowUp,
  ArrowUpRight,
  CornerDownRight,
} from "lucide-react";
import { NodeDiffContent, UnifiedDiffBlock, type LoadContextFn } from "./DiffPane";
import styles from "./Narrative.module.css";
import shared from "./shared.module.css";
import { Button } from "./primitives/Button";
import { Pill, type PillTone } from "./primitives/Pill";
import { EmptyState } from "./primitives/EmptyState";
import { Chevron } from "./primitives/Chevron";
import {
  buildFlowDocument,
  compactFileLabel,
  computeLineDelta,
  crossRefTooltip,
  fileAnchorId,
  flowAnchorId,
  groupConsecutiveStepsByFile,
  nodeAnchorId,
  shortOp,
  splitFlowTitle,
  sumLineDeltas,
  treeRelationTooltip,
  unmappedAnchorId,
  type FlowSection,
  type FlowStep,
  type ChangeSignal,
  type LineDelta,
  type StandaloneFileGroup,
} from "./flowLayout";
import {
  archetypeLabel,
  nodeExtractedFrom,
  nodeFile,
  type ClusterArchetype,
  type ClusterSummaryState,
  type NodeDelta,
  type RawFileDiff,
  type SystemDelta,
} from "./types";

export type ViewDensity = "code" | "skim";

export type ScrollTarget =
  | { type: "node"; id: string; seq: number }
  | { type: "flow"; clusterId: string; seq: number }
  | { type: "file"; file: string; seq: number }
  | { type: "unmapped"; file: string; seq: number }
  | { type: "top"; seq: number };

interface ClusterViewProps {
  delta: SystemDelta;
  scrollTarget: ScrollTarget | null;
  clusterSummaries?: Record<string, ClusterSummaryState>;
  onJumpToNode: (nodeId: string) => void;
  onOpenNeighborhood: (nodeId: string) => void;
  onLoadContext?: LoadContextFn;
  /** Incremented only on explicit loads (not background refreshes) to trigger a scroll reset. */
  scrollResetSignal?: number;
}

export const ClusterView: React.FC<ClusterViewProps> = React.memo(function ClusterView({
  delta,
  scrollTarget,
  clusterSummaries,
  onJumpToNode,
  onOpenNeighborhood,
  onLoadContext,
  scrollResetSignal = 0,
}) {
  const [density, setDensity] = useState<ViewDensity>("code");
  const [collapsedFlows, setCollapsedFlows] = useState<Record<string, boolean>>({});
  const [expandedNodes, setExpandedNodes] = useState<Record<string, boolean>>({});
  const [showMechanical, setShowMechanical] = useState(false);
  const [highlightedId, setHighlightedId] = useState<string | null>(null);
  const containerRef = useRef<HTMLElement | null>(null);

  const doc = useMemo(() => buildFlowDocument(delta), [delta]);
  const docRef = useRef(doc);
  docRef.current = doc;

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

  // Reset scroll position only on explicit loads (not background refreshes)
  useLayoutEffect(() => {
    if (containerRef.current) {
      containerRef.current.scrollTop = 0;
    }
  }, [scrollResetSignal]);

  // Reset local UI state when the delta identity changes
  useEffect(() => {
    setCollapsedFlows({});
    setExpandedNodes({});
    setShowMechanical(false);
  }, [scrollResetSignal]);

  // Smooth scroll + brief highlight when sidebar or jump chip requests a target
  useEffect(() => {
    if (!scrollTarget) return;

    if (scrollTarget.type === "top") {
      containerRef.current?.scrollTo({ top: 0, behavior: "smooth" });
      return;
    }

    let anchorId: string;
    if (scrollTarget.type === "node") {
      anchorId = nodeAnchorId(scrollTarget.id);
      // If the user jumped to a node in Skim mode or a collapsed node/flow/section, auto-expand it
      setExpandedNodes((prev) => ({ ...prev, [scrollTarget.id]: true }));
      const currentDoc = docRef.current;
      const parentFlow = currentDoc.flows.find((f) =>
        f.cluster.node_ids.includes(scrollTarget.id),
      );
      if (parentFlow) {
        setCollapsedFlows((prev) =>
          prev[parentFlow.cluster.id]
            ? { ...prev, [parentFlow.cluster.id]: false }
            : prev,
        );
      }
      if (currentDoc.mechanicalNodes.some((n) => n.id === scrollTarget.id)) {
        setShowMechanical(true);
      }
      setHighlightedId(scrollTarget.id);
    } else if (scrollTarget.type === "flow") {
      anchorId = flowAnchorId(scrollTarget.clusterId);
      setCollapsedFlows((prev) => ({ ...prev, [scrollTarget.clusterId]: false }));
      setHighlightedId(null);
    } else if (scrollTarget.type === "file") {
      anchorId = fileAnchorId(scrollTarget.file);
      setHighlightedId(null);
    } else {
      anchorId = unmappedAnchorId(scrollTarget.file);
      setHighlightedId(null);
    }

    const timer = window.setTimeout(() => {
      const escaped =
        typeof CSS !== "undefined" && typeof CSS.escape === "function"
          ? CSS.escape(anchorId)
          : anchorId.replace(/["\\]/g, "\\$&");
      const el =
        containerRef.current?.querySelector<HTMLElement>(`[id="${escaped}"]`) ??
        document.getElementById(anchorId);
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

  const toggleFlow = (id: string) =>
    setCollapsedFlows((prev) => ({ ...prev, [id]: !prev[id] }));

  const toggleNode = (id: string, currentlyExpanded: boolean) =>
    setExpandedNodes((prev) => ({ ...prev, [id]: !currentlyExpanded }));

  const isEmpty =
    doc.flows.length === 0 &&
    doc.sharedNodes.length === 0 &&
    doc.standaloneGroups.length === 0 &&
    doc.mechanicalNodes.length === 0 &&
    doc.unmappedHunks.length === 0;

  if (isEmpty) {
    return (
      <EmptyState as="main" className={shared.main}>
        <p>No changes detected.</p>
      </EmptyState>
    );
  }

  return (
    <main className={`${shared.main} ${styles.narrativeMain}`} ref={containerRef}>
      <div className={styles.toolbar}>
        <div className={styles.toolbarLeft}>
          <span className={styles.scopeTitle}>
            <strong>By Group</strong>
            <span className={styles.stats}>
              {doc.flows.length > 0 &&
                `${doc.flows.length} ${doc.flows.length === 1 ? "group" : "groups"} · `}
              {doc.totalFiles} files · {doc.totalChangedNodes} symbols
              {(doc.totalLineDelta.added > 0 ||
                doc.totalLineDelta.removed > 0) && (
                <>
                  {" · "}
                  <span className={styles.deltaAdd}>
                    +{doc.totalLineDelta.added}
                  </span>{" "}
                  <span className={styles.deltaDel}>
                    -{doc.totalLineDelta.removed}
                  </span>
                </>
              )}
            </span>
          </span>
        </div>

        <div className={styles.toolbarRight}>
          <div className={styles.segmentedControl} role="group" aria-label="Reading density">
            <button
              className={styles.segBtn}
              onClick={() => {
                setDensity("code");
                setExpandedNodes({});
              }}
              title="Expand all symbols"
            >
              Expand All
            </button>
            <button
              className={styles.segBtn}
              onClick={() => {
                setDensity("skim");
                setExpandedNodes({});
              }}
              title="Collapse all symbols"
            >
              Collapse All
            </button>
          </div>
        </div>
      </div>

      <div className={styles.stream}>
        {/* Shared Across Groups */}
        {doc.sharedNodes.length > 0 && (
          <ChapterSection
            tone="shared"
            title="Shared Across Groups"
            meta={`${doc.sharedNodes.length} ${doc.sharedNodes.length === 1 ? "symbol" : "symbols"}`}
            lineDelta={sharedLineDelta}
          >
            {groupConsecutiveStepsByFile(doc.sharedNodes).map((fg, idx) => (
              <FileStepBlock
                key={`${fg.file}:${idx}`}
                file={fg.file}
                shortFile={fg.shortFile}
                allCreated={fg.allCreated}
                steps={fg.steps}
                density={density}
                expandedNodes={expandedNodes}
                highlightedId={highlightedId}
                contextCallerCountByNode={doc.contextCallerCountByNode}
                onToggleNode={toggleNode}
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
            collapsed={Boolean(collapsedFlows[flow.cluster.id])}
            density={density}
            expandedNodes={expandedNodes}
            highlightedId={highlightedId}
            contextCallerCountByNode={doc.contextCallerCountByNode}
            onToggleFlow={() => toggleFlow(flow.cluster.id)}
            onToggleNode={toggleNode}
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
                expandedNodes={expandedNodes}
                highlightedId={highlightedId}
                contextCallerCountByNode={doc.contextCallerCountByNode}
                onToggleNode={toggleNode}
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
            collapsed={!showMechanical}
            onToggle={() => setShowMechanical((v) => !v)}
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
                  key={node.id}
                  step={step}
                  density="skim"
                  expandedOverride={expandedNodes[node.id]}
                  highlighted={highlightedId === node.id}
                  unchangedCallerCount={
                    doc.contextCallerCountByNode.get(node.id) ?? 0
                  }
                  onToggle={(cur) => toggleNode(node.id, cur)}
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
});

export type ChapterTone = "primary" | "shared" | "muted";

const chapterToneClass: Record<ChapterTone, string> = {
  primary: styles.chapterTonePrimary,
  shared: styles.chapterToneShared,
  muted: styles.chapterToneMuted,
};

const anchorToneClass: Record<ChapterTone, string> = {
  primary: styles.anchorPrimary,
  shared: styles.anchorShared,
  muted: styles.anchorMuted,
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

export const ChapterSection: React.FC<{
  id?: string;
  tone?: ChapterTone;
  title: React.ReactNode;
  subtitle?: React.ReactNode;
  meta?: React.ReactNode;
  metaTitle?: string;
  lineDelta?: LineDelta;
  signals?: ChangeSignal[];
  collapsed?: boolean;
  defaultCollapsed?: boolean;
  onToggle?: () => void;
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
  collapsed: controlledCollapsed,
  defaultCollapsed = false,
  onToggle,
  children,
}) => {
  const [localCollapsed, setLocalCollapsed] = useState(defaultCollapsed);
  const isCollapsed =
    controlledCollapsed !== undefined ? controlledCollapsed : localCollapsed;
  const handleToggle = onToggle ?? (() => setLocalCollapsed((v) => !v));

  return (
    <section
      id={id}
      className={`${styles.flowSection} ${chapterToneClass[tone]}`}
    >
      <div
        className={styles.flowHeader}
        onClick={handleToggle}
        role="button"
        tabIndex={0}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            handleToggle();
          }
        }}
      >
        <div className={styles.flowTitleRow}>
          <span
            className={`${styles.flowAnchorDot} ${anchorToneClass[tone]}`}
            aria-hidden="true"
          />
          <h3 className={styles.flowTitle}>{title}</h3>
          {meta && (
            <span className={styles.flowMeta} title={metaTitle}>
              {meta}
            </span>
          )}
          {lineDelta && <LineDeltaBadge lineDelta={lineDelta} className={styles.flowLineDelta} />}
          <Chevron open={!isCollapsed} className={styles.flowChevron} />
        </div>

        {subtitle}

        {signals && signals.length > 0 && (
          <div className={styles.signalRow}>
            {signals.map((sig, i) => (
              <SignalPill key={i} signal={sig} />
            ))}
          </div>
        )}
      </div>

      {!isCollapsed && <div className={styles.flowBody}>{children}</div>}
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
  collapsed: boolean;
  density: ViewDensity;
  expandedNodes: Record<string, boolean>;
  highlightedId: string | null;
  contextCallerCountByNode: Map<string, number>;
  onToggleFlow: () => void;
  onToggleNode: (id: string, currentlyExpanded: boolean) => void;
  onJumpToNode: (nodeId: string) => void;
  onOpenNeighborhood: (nodeId: string) => void;
  onLoadContext?: LoadContextFn;
}> = ({
  flow,
  lineDelta,
  summaryState,
  collapsed,
  density,
  expandedNodes,
  highlightedId,
  contextCallerCountByNode,
  onToggleFlow,
  onToggleNode,
  onJumpToNode,
  onOpenNeighborhood,
  onLoadContext,
}) => {
  const scopeText = flow.cluster.scope || archetypeLabel(flow.cluster.archetype);
  const { primary, secondary } = splitFlowTitle(scopeText);
  const summaryText = summaryState?.text ?? flow.cluster.summary;
  const summaryLoading = Boolean(summaryState?.loading && !summaryText);
  const badgeClass =
    archetypeBadgeClass[flow.cluster.archetype] ?? styles.archetypeLogic;

  return (
    <ChapterSection
      id={flowAnchorId(flow.cluster.id)}
      tone="primary"
      title={
        <span className={styles.flowTitleComposite}>
          <span className={`${styles.archetypeBadge} ${badgeClass}`}>
            {archetypeLabel(flow.cluster.archetype)}
          </span>
          <span className={styles.flowScopeText}>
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
            aria-label="Generating group summary"
          />
        ) : null
      }
      meta={
        <>
          {flow.cluster.node_ids.length} symbols
          {flow.fileSummary ? ` · ${flow.fileSummary}` : ""}
        </>
      }
      metaTitle={flow.files.join("\n")}
      lineDelta={lineDelta}
      signals={flow.signals}
      collapsed={collapsed}
      onToggle={onToggleFlow}
    >
      {flow.sharedFoundations.length > 0 && (
        <div className={styles.sharedFoundationsBox}>
          <div className={styles.sharedFoundationsLabel}>Shared in this group</div>
          {groupConsecutiveStepsByFile(flow.sharedFoundations).map((fg, idx) => (
            <FileStepBlock
              key={`shared:${fg.file}:${idx}`}
              file={fg.file}
              shortFile={fg.shortFile}
              allCreated={fg.allCreated}
              steps={fg.steps}
              density={density}
              expandedNodes={expandedNodes}
              highlightedId={highlightedId}
              contextCallerCountByNode={contextCallerCountByNode}
              onToggleNode={onToggleNode}
              onJumpToNode={onJumpToNode}
              onOpenNeighborhood={onOpenNeighborhood}
                  onLoadContext={onLoadContext}
            />
          ))}
        </div>
      )}

      {groupConsecutiveStepsByFile(flow.steps).map((fg, idx) => (
        <FileStepBlock
          key={`${fg.file}:${idx}`}
          file={fg.file}
          shortFile={fg.shortFile}
          allCreated={fg.allCreated}
          steps={fg.steps}
          density={density}
          expandedNodes={expandedNodes}
          highlightedId={highlightedId}
          contextCallerCountByNode={contextCallerCountByNode}
          onToggleNode={onToggleNode}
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
  expandedNodes: Record<string, boolean>;
  highlightedId: string | null;
  contextCallerCountByNode: Map<string, number>;
  onToggleNode: (id: string, currentlyExpanded: boolean) => void;
  onJumpToNode: (nodeId: string) => void;
  onOpenNeighborhood: (nodeId: string) => void;
  onLoadContext?: LoadContextFn;
}> = ({
  group,
  density,
  expandedNodes,
  highlightedId,
  contextCallerCountByNode,
  onToggleNode,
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
      expandedNodes={expandedNodes}
      highlightedId={highlightedId}
      contextCallerCountByNode={contextCallerCountByNode}
      onToggleNode={onToggleNode}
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
  expandedNodes: Record<string, boolean>;
  highlightedId: string | null;
  contextCallerCountByNode: Map<string, number>;
  onToggleNode: (id: string, currentlyExpanded: boolean) => void;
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
  expandedNodes,
  highlightedId,
  contextCallerCountByNode,
  onToggleNode,
  onJumpToNode,
  onOpenNeighborhood,
  onLoadContext,
}) => {
  const [collapsed, setCollapsed] = useState(false);

  useEffect(() => {
    if (highlightedId && steps.some((s) => s.node.id === highlightedId)) {
      setCollapsed(false);
    }
  }, [highlightedId, steps]);

  const showNewFileBadge = allCreated && steps.length >= 2;
  const lastSlash = shortFile.lastIndexOf("/");
  const dirPrefix = lastSlash >= 0 ? shortFile.slice(0, lastSlash + 1) : "";
  const fileName = lastSlash >= 0 ? shortFile.slice(lastSlash + 1) : shortFile;

  return (
    <div
      id={id}
      className={styles.fileStepBlock}
    >
      <div
        className={styles.fileStepBlockHeader}
        onClick={() => setCollapsed((v) => !v)}
        role="button"
        tabIndex={0}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            setCollapsed((v) => !v);
          }
        }}
      >
        <div className={styles.fileStepBlockTitleRow}>
          <Chevron open={!collapsed} />
          <span className={styles.fileStepBlockName} title={file}>
            {dirPrefix && <span className={styles.fileStepDir}>{dirPrefix}</span>}
            <span className={styles.fileStepBasename}>{fileName}</span>
          </span>
          {showNewFileBadge && (
            <Pill tone="green">new</Pill>
          )}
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
        {signals && signals.length > 0 && (
          <div className={styles.signalRow}>
            {signals.map((sig, i) => (
              <SignalPill key={i} signal={sig} />
            ))}
          </div>
        )}
      </div>

      {!collapsed && (
        <div className={styles.fileStepBlockBody}>
          {steps.map((step) => (
            <FlowStepCard
              key={step.node.id}
              step={step}
              anchorPrefix={anchorPrefix}
              density={density}
              embedded
              hideRedundantNew={showNewFileBadge}
              expandedOverride={expandedNodes[step.node.id]}
              highlighted={highlightedId === step.node.id}
              unchangedCallerCount={
                contextCallerCountByNode.get(step.node.id) ?? 0
              }
              onToggle={(cur) => onToggleNode(step.node.id, cur)}
              onJumpToNode={onJumpToNode}
              onOpenNeighborhood={onOpenNeighborhood}
                  onLoadContext={onLoadContext}
            />
          ))}
        </div>
      )}
    </div>
  );
};

const edgeRelClass: Record<string, string> = {
  added: styles.edgeRelAdded,
  removed: styles.edgeRelRemoved,
  neutral: styles.edgeRelNeutral,
};

const opTone: Record<string, PillTone> = {
  created: "green",
  deleted: "red",
  signature_changed: "amber",
  visibility_changed: "amber",
};

const FlowStepCard: React.FC<{
  step: FlowStep;
  anchorPrefix?: string;
  density: ViewDensity;
  embedded?: boolean;
  hideRedundantNew?: boolean;
  expandedOverride?: boolean;
  highlighted: boolean;
  unchangedCallerCount: number;
  onToggle: (currentlyExpanded: boolean) => void;
  onJumpToNode: (nodeId: string) => void;
  onOpenNeighborhood: (nodeId: string) => void;
  onLoadContext?: LoadContextFn;
}> = ({
  step,
  anchorPrefix,
  density,
  embedded = false,
  hideRedundantNew = false,
  expandedOverride,
  highlighted,
  unchangedCallerCount,
  onToggle,
  onJumpToNode,
  onOpenNeighborhood,
  onLoadContext,
}) => {
  const { node, depth, relation, edgeChange, isSharedHub, hubCallerCount, crossRefs, signals, lineDelta } = step;
  const [localRaw, setLocalRaw] = useState(false);

  const isCollapsedByDefault =
    density === "skim" || node.recommended_view === "collapsed";
  const isExpanded =
    expandedOverride !== undefined ? expandedOverride : !isCollapsedByDefault;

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

  const estimatedHeight = isExpanded
    ? 64 + (lineDelta.added + lineDelta.removed + 6) * 18
    : 38;

  const wrapperStyle: React.CSSProperties = {
    "--step-intrinsic-h": `${estimatedHeight}px`,
    ...(depth > 0 ? { "--step-depth": depth } : {}),
  } as React.CSSProperties;

  return (
    <div
      id={`${anchorPrefix ?? ""}${nodeAnchorId(node.id)}`}
      className={`${styles.stepWrapper} ${embedded ? styles.stepWrapperEmbedded : ""} ${depth > 0 ? styles.depthNested : ""} ${highlighted ? styles.stepHighlighted : ""}`}
      style={wrapperStyle}
    >
      <article
        className={`${styles.stepCard} ${embedded ? styles.stepCardEmbedded : ""} ${isSharedHub ? styles.stepCardHub : ""} ${!isExpanded ? styles.stepCardCompact : ""}`}
      >
        <div
          className={styles.stepCardHeader}
          onClick={() => onToggle(isExpanded)}
          role="button"
          tabIndex={0}
          onKeyDown={(e) => {
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              onToggle(isExpanded);
            }
          }}
        >
          <div className={styles.stepHeaderLeft}>
            <Chevron open={isExpanded} />
            {relation && (
              <span
                className={`${styles.stepRelInline} ${edgeRelClass[edgeChange ?? "neutral"] ?? ""}`}
                title={treeRelationTooltip(relation, edgeChange)}
              >
                <CornerDownRight
                  size={12}
                  className={styles.stepEdgeArrow}
                  aria-hidden="true"
                />
                {relation}
              </span>
            )}
            <span className={styles.stepSymbolName}>{node.qualified_name}</span>
            {isSharedHub && hubCallerCount && (
              <Pill tone="purple">shared · {hubCallerCount} callers</Pill>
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
            {extractedFrom &&
              (extractedFrom.in_delta ? (
                <button
                  type="button"
                  className={`${styles.extractedFromBadge} ${styles.extractedFromClickable}`}
                  onClick={(e) => {
                    e.stopPropagation();
                    onJumpToNode(extractedFrom.id);
                  }}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.stopPropagation();
                    }
                  }}
                  title={`Jump to ${extractedFrom.name}`}
                >
                  <span>
                    Extracted from <strong>{extractedFrom.name}</strong>
                  </span>
                  <ArrowUpRight
                    size={13}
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

          <div
            className={styles.stepHeaderRight}
            onClick={(e) => e.stopPropagation()}
          >
            {signals
              .filter((sig) => sig.kind !== "impact")
              .map((sig, i) => (
                <SignalPill key={i} signal={sig} />
              ))}
            {unchangedCallerCount > 0 && (
              <button
                className={`${styles.signalPill} ${styles.signalImpact} ${styles.signalBtn}`}
                onClick={() => onOpenNeighborhood(node.id)}
                title={`Inspect ${unchangedCallerCount} unchanged ${unchangedCallerCount === 1 ? "caller" : "callers"} in the repository`}
              >
                {unchangedCallerCount}{" "}
                {unchangedCallerCount === 1 ? "caller" : "callers"}
                <ArrowUpRight size={13} aria-hidden="true" />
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
                  <ArrowRight size={12} aria-hidden="true" />
                  {ref.relation} <strong>{ref.name}</strong>
                </span>
                {ref.scope === "shared" ? (
                  <ArrowUp
                    size={13}
                    className={styles.crossrefArrow}
                    aria-hidden="true"
                  />
                ) : (
                  <ArrowUpRight
                    size={13}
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

  useEffect(() => {
    setExpanded(!defaultCollapsed);
  }, [defaultCollapsed]);

  const lastSlash = raw.file.lastIndexOf("/");
  const dirPrefix = lastSlash >= 0 ? raw.file.slice(0, lastSlash + 1) : "";
  const fileName = lastSlash >= 0 ? raw.file.slice(lastSlash + 1) : raw.file;

  const estimatedHeight = expanded
    ? Math.max(80, 48 + (raw.added_lines + raw.removed_lines + 6) * 18)
    : 32;

  return (
    <div
      id={`${anchorPrefix ?? ""}${unmappedAnchorId(raw.file)}`}
      className={`${styles.fileStepBlock} ${styles.unmappedCard}`}
      style={{ "--step-intrinsic-h": `${estimatedHeight}px` } as React.CSSProperties}
    >
      <div
        className={styles.fileStepBlockHeader}
        onClick={() => setExpanded((v) => !v)}
        role="button"
        tabIndex={0}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            setExpanded((v) => !v);
          }
        }}
      >
        <div className={styles.fileStepBlockTitleRow}>
          <Chevron open={expanded} />
          <span className={styles.fileStepBlockName} title={raw.file}>
            {dirPrefix && <span className={styles.fileStepDir}>{dirPrefix}</span>}
            <span className={styles.fileStepBasename}>{fileName}</span>
          </span>
          <Pill>{raw.reason}</Pill>
          <span className={`${styles.fileStepBlockCount} ${styles.stepLineDelta}`}>
            <span className={styles.deltaAdd}>+{raw.added_lines}</span>
            <span className={styles.deltaDel}>-{raw.removed_lines}</span>
          </span>
        </div>
      </div>
      {expanded && (
        <div className={`${styles.fileStepBlockBody} ${styles.unmappedDiffBody}`}>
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

export const SignalPill: React.FC<{ signal: ChangeSignal }> = ({
  signal,
}) => (
  <span
    className={`${styles.signalPill} ${signalKindClass[signal.kind]}`}
    title={signal.title ?? signal.label}
  >
    {signal.label}
  </span>
);
