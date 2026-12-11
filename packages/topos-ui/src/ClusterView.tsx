import React, { useEffect, useMemo, useRef, useState } from "react";
import { StructuralHunkCard, UnifiedDiffBlock } from "./DiffPane";
import {
  buildFlowDocument,
  compactFileLabel,
  fileAnchorId,
  flowAnchorId,
  groupConsecutiveStepsByFile,
  nodeAnchorId,
  shortOp,
  splitFlowTitle,
  unmappedAnchorId,
  type FlowSection,
  type FlowStep,
  type ChangeSignal,
  type StandaloneFileGroup,
} from "./flowLayout";
import { nodeFile, type NodeDelta, type RawFileDiff, type SystemDelta } from "./types";

export type ViewDensity = "code" | "skim";

export type ScrollTarget =
  | { type: "node"; id: string; seq: number }
  | { type: "flow"; clusterId: string; seq: number }
  | { type: "file"; file: string; seq: number }
  | { type: "unmapped"; file: string; seq: number }
  | { type: "top"; seq: number };

interface ClusterViewProps {
  delta: SystemDelta;
  focusedClusterId: string | null;
  scrollTarget: ScrollTarget | null;
  onClearFocus: () => void;
  onJumpToNode: (nodeId: string) => void;
  onOpenNeighborhood: (nodeId: string) => void;
}

export const ClusterView: React.FC<ClusterViewProps> = ({
  delta,
  focusedClusterId,
  scrollTarget,
  onClearFocus,
  onJumpToNode,
  onOpenNeighborhood,
}) => {
  const [density, setDensity] = useState<ViewDensity>("code");
  const [forceRaw, setForceRaw] = useState(false);
  const [collapsedFlows, setCollapsedFlows] = useState<Record<string, boolean>>({});
  const [expandedNodes, setExpandedNodes] = useState<Record<string, boolean>>({});
  const [showMechanical, setShowMechanical] = useState(false);
  const [highlightedId, setHighlightedId] = useState<string | null>(null);
  const containerRef = useRef<HTMLElement | null>(null);

  const doc = useMemo(() => buildFlowDocument(delta), [delta]);

  // Reset local overrides when delta changes
  useEffect(() => {
    setCollapsedFlows({});
    setExpandedNodes({});
    setShowMechanical(false);
  }, [delta]);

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
      // If the user jumped to a node in Skim mode or a collapsed node, auto-expand it
      setExpandedNodes((prev) => ({ ...prev, [scrollTarget.id]: true }));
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
      const el = document.getElementById(anchorId);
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

  const visibleFlows = useMemo(() => {
    if (!focusedClusterId) return doc.flows;
    return doc.flows.filter((f) => f.cluster.id === focusedClusterId);
  }, [doc.flows, focusedClusterId]);

  const focusedFlow = focusedClusterId
    ? doc.flows.find((f) => f.cluster.id === focusedClusterId) ?? null
    : null;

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
      <main className="topos-main topos-empty">
        <p>No changes detected between {delta.base_ref} and {delta.head_ref}.</p>
      </main>
    );
  }

  return (
    <main className="topos-main narrative-main" ref={containerRef}>
      <div className="narrative-toolbar">
        <div className="narrative-toolbar-left">
          {focusedFlow ? (
            <>
              <span className="narrative-scope-title">
                Cluster: <strong>{focusedFlow.cluster.title}</strong>
              </span>
              <button className="btn btn-secondary btn-sm" onClick={onClearFocus}>
                Show All Clusters
              </button>
            </>
          ) : (
            <span className="narrative-scope-title">
              <strong>By Cluster</strong>
              <span className="narrative-stats">
                {doc.flows.length > 0 &&
                  `${doc.flows.length} ${doc.flows.length === 1 ? "cluster" : "clusters"} · `}
                {doc.totalChangedNodes} symbols · {doc.totalFiles} files
              </span>
            </span>
          )}
        </div>

        <div className="narrative-toolbar-right">
          <div className="segmented-control" role="group" aria-label="Reading density">
            <button
              className={`seg-btn ${density === "skim" ? "active" : ""}`}
              onClick={() => {
                setDensity("skim");
                setExpandedNodes({});
              }}
              title="Collapsed symbol list"
            >
              Skim
            </button>
            <button
              className={`seg-btn ${density === "code" ? "active" : ""}`}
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
            className={`btn btn-sm ${forceRaw ? "btn-active" : "btn-secondary"}`}
            onClick={() => setForceRaw((v) => !v)}
            title="Toggle structural vs. raw unified diff"
          >
            {forceRaw ? "Auto View" : "Raw Diff"}
          </button>
        </div>
      </div>

      <div className="narrative-stream">
        {/* Clusters */}
        {visibleFlows.map((flow) => (
          <FlowSectionBlock
            key={flow.cluster.id}
            flow={flow}
            collapsed={Boolean(collapsedFlows[flow.cluster.id])}
            density={density}
            forceRaw={forceRaw}
            expandedNodes={expandedNodes}
            highlightedId={highlightedId}
            contextCallerCountByNode={doc.contextCallerCountByNode}
            onToggleFlow={() => toggleFlow(flow.cluster.id)}
            onToggleNode={toggleNode}
            onJumpToNode={onJumpToNode}
            onOpenNeighborhood={onOpenNeighborhood}
          />
        ))}

        {/* Shared Across Clusters */}
        {!focusedClusterId && doc.sharedNodes.length > 0 && (
          <ChapterSection
            tone="shared"
            title="Shared Across Clusters"
            meta={`${doc.sharedNodes.length} ${doc.sharedNodes.length === 1 ? "symbol" : "symbols"}`}
          >
            {groupConsecutiveStepsByFile(doc.sharedNodes).map((fg, idx) => (
              <FileStepBlock
                key={`${fg.file}:${idx}`}
                file={fg.file}
                shortFile={fg.shortFile}
                allCreated={fg.allCreated}
                steps={fg.steps}
                density={density}
                forceRaw={forceRaw}
                expandedNodes={expandedNodes}
                highlightedId={highlightedId}
                contextCallerCountByNode={doc.contextCallerCountByNode}
                onToggleNode={toggleNode}
                onJumpToNode={onJumpToNode}
                onOpenNeighborhood={onOpenNeighborhood}
              />
            ))}
          </ChapterSection>
        )}

        {/* Standalone Changes */}
        {!focusedClusterId && doc.standaloneGroups.length > 0 && (
          <ChapterSection
            tone="muted"
            title="Standalone Changes"
            meta={`${doc.standaloneGroups.length} ${doc.standaloneGroups.length === 1 ? "file" : "files"}`}
          >
            {doc.standaloneGroups.map((group) => (
              <StandaloneFileBlock
                key={group.file}
                group={group}
                density={density}
                forceRaw={forceRaw}
                expandedNodes={expandedNodes}
                highlightedId={highlightedId}
                contextCallerCountByNode={doc.contextCallerCountByNode}
                onToggleNode={toggleNode}
                onJumpToNode={onJumpToNode}
                onOpenNeighborhood={onOpenNeighborhood}
              />
            ))}
          </ChapterSection>
        )}

        {/* Mechanical & Cosmetic */}
        {!focusedClusterId && doc.mechanicalNodes.length > 0 && (
          <ChapterSection
            tone="muted"
            title="Mechanical & Cosmetic"
            meta={`${doc.mechanicalNodes.length} ${doc.mechanicalNodes.length === 1 ? "symbol" : "symbols"}`}
            collapsed={!showMechanical}
            onToggle={() => setShowMechanical((v) => !v)}
          >
            {doc.mechanicalNodes.map((node) => {
              const step: FlowStep = {
                node,
                depth: 0,
                crossRefs: [],
                signals: [],
                lineDelta: { added: 0, removed: 0 },
              };
              return (
                <FlowStepCard
                  key={node.id}
                  step={step}
                  density="skim"
                  forceRaw={forceRaw}
                  expandedOverride={expandedNodes[node.id]}
                  highlighted={highlightedId === node.id}
                  unchangedCallerCount={
                    doc.contextCallerCountByNode.get(node.id) ?? 0
                  }
                  onToggle={(cur) => toggleNode(node.id, cur)}
                  onJumpToNode={onJumpToNode}
                  onOpenNeighborhood={onOpenNeighborhood}
                />
              );
            })}
          </ChapterSection>
        )}

        {/* Unmapped Files */}
        {!focusedClusterId && doc.unmappedHunks.length > 0 && (
          <ChapterSection
            tone="muted"
            title="Unmapped Files"
            meta={`${doc.unmappedHunks.length} ${doc.unmappedHunks.length === 1 ? "file" : "files"}`}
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
};

export type ChapterTone = "primary" | "shared" | "muted";

export const ChapterSection: React.FC<{
  id?: string;
  tone?: ChapterTone;
  title: React.ReactNode;
  meta?: React.ReactNode;
  metaTitle?: string;
  signals?: ChangeSignal[];
  collapsed?: boolean;
  defaultCollapsed?: boolean;
  onToggle?: () => void;
  children: React.ReactNode;
}> = ({
  id,
  tone = "muted",
  title,
  meta,
  metaTitle,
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
      className={`narrative-flow-section chapter-tone-${tone}`}
    >
      <div
        className="narrative-flow-header"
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
        <div className="narrative-flow-title-row">
          <span
            className={`flow-anchor-dot anchor-${tone}`}
            aria-hidden="true"
          />
          <h3 className="narrative-flow-title">{title}</h3>
          {meta && (
            <span className="narrative-flow-meta" title={metaTitle}>
              {meta}
            </span>
          )}
          <span className="tier-chevron flow-chevron">
            {isCollapsed ? "▸" : "▾"}
          </span>
        </div>

        {signals && signals.length > 0 && (
          <div className="signal-row">
            {signals.map((sig, i) => (
              <SignalPill key={i} signal={sig} />
            ))}
          </div>
        )}
      </div>

      {!isCollapsed && <div className="narrative-flow-body">{children}</div>}
    </section>
  );
};

const FlowSectionBlock: React.FC<{
  flow: FlowSection;
  collapsed: boolean;
  density: ViewDensity;
  forceRaw: boolean;
  expandedNodes: Record<string, boolean>;
  highlightedId: string | null;
  contextCallerCountByNode: Map<string, number>;
  onToggleFlow: () => void;
  onToggleNode: (id: string, currentlyExpanded: boolean) => void;
  onJumpToNode: (nodeId: string) => void;
  onOpenNeighborhood: (nodeId: string) => void;
}> = ({
  flow,
  collapsed,
  density,
  forceRaw,
  expandedNodes,
  highlightedId,
  contextCallerCountByNode,
  onToggleFlow,
  onToggleNode,
  onJumpToNode,
  onOpenNeighborhood,
}) => {
  const { primary, secondary } = splitFlowTitle(flow.cluster.title);

  return (
    <ChapterSection
      id={flowAnchorId(flow.cluster.id)}
      tone="primary"
      title={
        <>
          <span className="flow-title-primary">{primary}</span>
          {secondary && (
            <span className="flow-title-secondary"> {secondary}</span>
          )}
        </>
      }
      meta={
        <>
          {flow.cluster.node_ids.length} symbols
          {flow.fileSummary ? ` · ${flow.fileSummary}` : ""}
        </>
      }
      metaTitle={flow.files.join("\n")}
      signals={flow.signals}
      collapsed={collapsed}
      onToggle={onToggleFlow}
    >
      {flow.sharedFoundations.length > 0 && (
        <div className="shared-foundations-box">
          <div className="shared-foundations-label">Shared in this cluster</div>
          {groupConsecutiveStepsByFile(flow.sharedFoundations).map((fg, idx) => (
            <FileStepBlock
              key={`shared:${fg.file}:${idx}`}
              file={fg.file}
              shortFile={fg.shortFile}
              allCreated={fg.allCreated}
              steps={fg.steps}
              density={density}
              forceRaw={forceRaw}
              expandedNodes={expandedNodes}
              highlightedId={highlightedId}
              contextCallerCountByNode={contextCallerCountByNode}
              onToggleNode={onToggleNode}
              onJumpToNode={onJumpToNode}
              onOpenNeighborhood={onOpenNeighborhood}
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
          forceRaw={forceRaw}
          expandedNodes={expandedNodes}
          highlightedId={highlightedId}
          contextCallerCountByNode={contextCallerCountByNode}
          onToggleNode={onToggleNode}
          onJumpToNode={onJumpToNode}
          onOpenNeighborhood={onOpenNeighborhood}
        />
      ))}
    </ChapterSection>
  );
};

const StandaloneFileBlock: React.FC<{
  group: StandaloneFileGroup;
  density: ViewDensity;
  forceRaw: boolean;
  expandedNodes: Record<string, boolean>;
  highlightedId: string | null;
  contextCallerCountByNode: Map<string, number>;
  onToggleNode: (id: string, currentlyExpanded: boolean) => void;
  onJumpToNode: (nodeId: string) => void;
  onOpenNeighborhood: (nodeId: string) => void;
}> = ({
  group,
  density,
  forceRaw,
  expandedNodes,
  highlightedId,
  contextCallerCountByNode,
  onToggleNode,
  onJumpToNode,
  onOpenNeighborhood,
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
      forceRaw={forceRaw}
      expandedNodes={expandedNodes}
      highlightedId={highlightedId}
      contextCallerCountByNode={contextCallerCountByNode}
      onToggleNode={onToggleNode}
      onJumpToNode={onJumpToNode}
      onOpenNeighborhood={onOpenNeighborhood}
    />
  );
};

export const FileStepBlock: React.FC<{
  id?: string;
  file: string;
  shortFile: string;
  allCreated: boolean;
  steps: FlowStep[];
  signals?: ChangeSignal[];
  lineDelta?: { added: number; removed: number };
  density: ViewDensity;
  forceRaw: boolean;
  expandedNodes: Record<string, boolean>;
  highlightedId: string | null;
  contextCallerCountByNode: Map<string, number>;
  onToggleNode: (id: string, currentlyExpanded: boolean) => void;
  onJumpToNode: (nodeId: string) => void;
  onOpenNeighborhood: (nodeId: string) => void;
}> = ({
  id,
  file,
  shortFile,
  allCreated,
  steps,
  signals,
  lineDelta,
  density,
  forceRaw,
  expandedNodes,
  highlightedId,
  contextCallerCountByNode,
  onToggleNode,
  onJumpToNode,
  onOpenNeighborhood,
}) => {
  const [collapsed, setCollapsed] = useState(false);
  const showNewFileBadge = allCreated && steps.length >= 2;
  const lastSlash = shortFile.lastIndexOf("/");
  const dirPrefix = lastSlash >= 0 ? shortFile.slice(0, lastSlash + 1) : "";
  const fileName = lastSlash >= 0 ? shortFile.slice(lastSlash + 1) : shortFile;

  return (
    <div id={id} className="file-step-block">
      <div
        className="file-step-block-header"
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
        <div className="file-step-block-title-row">
          <span className="tier-chevron">{collapsed ? "▸" : "▾"}</span>
          <span className="file-step-block-name" title={file}>
            {dirPrefix && <span className="file-step-dir">{dirPrefix}</span>}
            <span className="file-step-basename">{fileName}</span>
          </span>
          {showNewFileBadge && (
            <span className="pill pill-op-sm op-created">new</span>
          )}
          <span className="file-step-block-count">
            {steps.length} {steps.length === 1 ? "symbol" : "symbols"}
          </span>
          {lineDelta && (lineDelta.added > 0 || lineDelta.removed > 0) && (
            <span className="step-line-delta">
              {lineDelta.added > 0 && (
                <span className="delta-add">+{lineDelta.added}</span>
              )}
              {lineDelta.removed > 0 && (
                <span className="delta-del">-{lineDelta.removed}</span>
              )}
            </span>
          )}
        </div>
        {signals && signals.length > 0 && (
          <div className="signal-row">
            {signals.map((sig, i) => (
              <SignalPill key={i} signal={sig} />
            ))}
          </div>
        )}
      </div>

      {!collapsed && (
        <div className="file-step-block-body">
          {steps.map((step) => (
            <FlowStepCard
              key={step.node.id}
              step={step}
              density={density}
              forceRaw={forceRaw}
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
            />
          ))}
        </div>
      )}
    </div>
  );
};

const FlowStepCard: React.FC<{
  step: FlowStep;
  density: ViewDensity;
  forceRaw: boolean;
  embedded?: boolean;
  hideRedundantNew?: boolean;
  expandedOverride?: boolean;
  highlighted: boolean;
  unchangedCallerCount: number;
  onToggle: (currentlyExpanded: boolean) => void;
  onJumpToNode: (nodeId: string) => void;
  onOpenNeighborhood: (nodeId: string) => void;
}> = ({
  step,
  density,
  forceRaw,
  embedded = false,
  hideRedundantNew = false,
  expandedOverride,
  highlighted,
  unchangedCallerCount,
  onToggle,
  onJumpToNode,
  onOpenNeighborhood,
}) => {
  const { node, depth, relation, edgeChange, isSharedHub, hubCallerCount, crossRefs, signals, lineDelta } = step;
  const [localRaw, setLocalRaw] = useState(false);

  const isCollapsedByDefault =
    density === "skim" || node.recommended_view === "collapsed";
  const isExpanded =
    expandedOverride !== undefined ? expandedOverride : !isCollapsedByDefault;

  const useRaw = forceRaw || localRaw;
  const hasStructural =
    !useRaw &&
    node.recommended_view === "structural" &&
    (node.structural_hunks?.length ?? 0) > 0;

  const file = nodeFile(node);
  const visibleOps =
    hideRedundantNew && node.ops.length === 1 && node.ops[0] === "created"
      ? []
      : node.ops;

  return (
    <div
      id={nodeAnchorId(node.id)}
      className={`step-wrapper ${embedded ? "step-wrapper-embedded" : ""} depth-${depth} ${highlighted ? "step-highlighted" : ""}`}
      style={
        depth > 0
          ? ({ "--step-depth": depth } as React.CSSProperties)
          : undefined
      }
    >
      <article
        className={`step-card ${embedded ? "step-card-embedded" : ""} ${isSharedHub ? "step-card-hub" : ""} ${!isExpanded ? "step-card-compact" : ""}`}
      >
        <div
          className="step-card-header"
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
          <div className="step-header-left">
            <span className="tier-chevron">{isExpanded ? "▾" : "▸"}</span>
            {relation && (
              <span
                className={`step-rel-inline edge-rel-${edgeChange ?? "neutral"}`}
              >
                <span className="step-edge-arrow">↳</span> {relation}
              </span>
            )}
            <span className="step-symbol-name">{node.qualified_name}</span>
            {isSharedHub && hubCallerCount && (
              <span className="pill pill-hub">shared · {hubCallerCount} callers</span>
            )}
            {!embedded && (
              <span className="step-file-chip" title={file}>
                {compactFileLabel(file)}
              </span>
            )}
            {visibleOps.map((op) => (
              <span key={op} className={`pill pill-op-sm op-${op}`}>
                {shortOp(op)}
              </span>
            ))}
            {(lineDelta.added > 0 || lineDelta.removed > 0) && (
              <span className="step-line-delta">
                {lineDelta.added > 0 && (
                  <span className="delta-add">+{lineDelta.added}</span>
                )}
                {lineDelta.removed > 0 && (
                  <span className="delta-del">-{lineDelta.removed}</span>
                )}
              </span>
            )}
          </div>

          <div
            className="step-header-right"
            onClick={(e) => e.stopPropagation()}
          >
            {signals
              .filter((sig) => sig.kind !== "impact")
              .map((sig, i) => (
                <SignalPill key={i} signal={sig} />
              ))}
            {unchangedCallerCount > 0 && (
              <button
                className="signal-pill signal-impact signal-btn"
                onClick={() => onOpenNeighborhood(node.id)}
                title={`Inspect ${unchangedCallerCount} unchanged ${unchangedCallerCount === 1 ? "caller" : "callers"} in the repository`}
              >
                {unchangedCallerCount}{" "}
                {unchangedCallerCount === 1 ? "caller" : "callers"} ↗
              </button>
            )}
            {isExpanded && node.recommended_view === "structural" && (
              <button
                className={`btn btn-xs ${useRaw ? "btn-active" : "btn-ghost"}`}
                onClick={() => setLocalRaw((v) => !v)}
              >
                {useRaw ? "Auto" : "Raw"}
              </button>
            )}
          </div>
        </div>

        {crossRefs.length > 0 && (
          <div className="step-crossrefs">
            {crossRefs.map((ref) => (
              <button
                key={ref.targetId}
                className={`crossref-chip crossref-${ref.scope}`}
                onClick={() => onJumpToNode(ref.targetId)}
                title={`Jump to ${ref.name}`}
              >
                <span>
                  → {ref.relation} <strong>{ref.name}</strong>
                </span>
                <span className="crossref-arrow">
                  {ref.scope === "shared" ? "↑" : "↗"}
                </span>
              </button>
            ))}
          </div>
        )}

        {isExpanded && (
          <div className="step-card-body">
            {hasStructural ? (
              <div className="topos-structural-list">
                {node.structural_hunks!.map((hunk, i) => (
                  <StructuralHunkCard key={i} hunk={hunk} />
                ))}
              </div>
            ) : (
              <UnifiedDiffBlock diff={node.text_diff ?? "(no text diff available)"} />
            )}
          </div>
        )}
      </article>
    </div>
  );
};

export const UnmappedCard: React.FC<{
  raw: RawFileDiff;
  defaultCollapsed: boolean;
}> = ({ raw, defaultCollapsed }) => {
  const [expanded, setExpanded] = useState(!defaultCollapsed);

  useEffect(() => {
    setExpanded(!defaultCollapsed);
  }, [defaultCollapsed]);

  const lastSlash = raw.file.lastIndexOf("/");
  const dirPrefix = lastSlash >= 0 ? raw.file.slice(0, lastSlash + 1) : "";
  const fileName = lastSlash >= 0 ? raw.file.slice(lastSlash + 1) : raw.file;

  return (
    <div id={unmappedAnchorId(raw.file)} className="file-step-block unmapped-card">
      <div
        className="file-step-block-header"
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
        <div className="file-step-block-title-row">
          <span className="tier-chevron">{expanded ? "▾" : "▸"}</span>
          <span className="file-step-block-name" title={raw.file}>
            {dirPrefix && <span className="file-step-dir">{dirPrefix}</span>}
            <span className="file-step-basename">{fileName}</span>
          </span>
          <span className="pill">{raw.reason}</span>
          <span className="file-step-block-count step-line-delta">
            <span className="delta-add">+{raw.added_lines}</span>
            <span className="delta-del">-{raw.removed_lines}</span>
          </span>
        </div>
      </div>
      {expanded && (
        <div className="file-step-block-body unmapped-diff-body">
          <UnifiedDiffBlock diff={raw.unified_diff} />
        </div>
      )}
    </div>
  );
};

export const SignalPill: React.FC<{ signal: ChangeSignal }> = ({
  signal,
}) => (
  <span
    className={`signal-pill signal-${signal.kind}`}
    title={signal.title ?? signal.label}
  >
    {signal.label}
  </span>
);
