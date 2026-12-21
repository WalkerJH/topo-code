import { ArrowRight, CornerDownRight } from "lucide-react";
import type React from "react";
import { useMemo, useState } from "react";
import {
  buildFlowDocument,
  type ChangeSignal,
  compactFileLabel,
  type FlowSection,
  type FlowStep,
  shortOp,
  shortPath,
  stripPrefix,
  treeRelationTooltip,
} from "./flowLayout";
import styles from "./ImpactOutline.module.css";
import { Chevron } from "./primitives/Chevron";
import { ICON_SIZE } from "./tokens";
import {
  archetypeLabel,
  type ClusterArchetype,
  type ClusterSummaryState,
  clusterTitle,
  type EdgeDelta,
  type NodeDelta,
  nodeFile,
  type RawFileDiff,
  type SystemDelta,
} from "./types";

export type Selection =
  | { type: "node"; id: string }
  | { type: "flow"; id: string }
  | { type: "file"; file: string }
  | { type: "unmapped"; file: string }
  | null;

export type SidebarMode = "flow" | "module";

interface ImpactOutlineProps {
  delta: SystemDelta;
  mode: SidebarMode;
  onModeChange: (mode: SidebarMode) => void;
  selection: Selection;
  clusterSummaries?: Record<string, ClusterSummaryState>;
  onSelect: (sel: Selection) => void;
}

export const ImpactOutline: React.FC<ImpactOutlineProps> = ({
  delta,
  mode,
  onModeChange,
  selection,
  clusterSummaries,
  onSelect,
}) => {
  const [openTiers, setOpenTiers] = useState<Record<string, boolean>>({
    flows: true,
    shared: true,
    standalone: true,
    topology: false,
    mechanical: false,
    unmapped: true,
  });

  const toggleTier = (key: string) =>
    setOpenTiers((prev) => ({ ...prev, [key]: !prev[key] }));

  const doc = useMemo(() => buildFlowDocument(delta), [delta]);
  const moduleTree = useMemo(() => buildModuleTree(delta.nodes), [delta.nodes]);

  return (
    <aside className={styles.sidebar}>
      <div className={styles.modeBar}>
        <button
          type="button"
          className={`${styles.modeTab} ${mode === "flow" ? styles.modeTabActive : ""}`}
          onClick={() => onModeChange("flow")}
        >
          By Group
        </button>
        <button
          type="button"
          className={`${styles.modeTab} ${mode === "module" ? styles.modeTabActive : ""}`}
          onClick={() => onModeChange("module")}
        >
          By File
        </button>
      </div>

      {mode === "flow" ? (
        <div className={styles.sidebarBody}>
          {doc.sharedNodes.length > 0 && (
            <TierGroup
              title="Shared Across Groups"
              count={doc.sharedNodes.length}
              open={openTiers.shared}
              onToggle={() => toggleTier("shared")}
            >
              <ul className={styles.nodeList}>
                {doc.sharedNodes.map((step) => (
                  <NodeRow
                    key={step.node.id}
                    node={step.node}
                    depth={0}
                    relation="shared"
                    edgeChange={step.edgeChange}
                    showFile
                    signals={step.signals}
                    active={
                      selection?.type === "node" &&
                      selection.id === step.node.id
                    }
                    onSelect={() =>
                      onSelect({ type: "node", id: step.node.id })
                    }
                  />
                ))}
              </ul>
            </TierGroup>
          )}

          {doc.flows.length > 0 && (
            <TierGroup
              title="Groups"
              count={doc.flows.length}
              open={openTiers.flows}
              onToggle={() => toggleTier("flows")}
            >
              {doc.flows.map((flow) => (
                <FlowOutlineGroup
                  key={flow.cluster.id}
                  flow={flow}
                  summaryState={clusterSummaries?.[flow.cluster.id]}
                  focused={
                    selection?.type === "flow" &&
                    selection.id === flow.cluster.id
                  }
                  selection={selection}
                  onSelectFlow={() =>
                    onSelect({ type: "flow", id: flow.cluster.id })
                  }
                  onSelectNode={(id) => onSelect({ type: "node", id })}
                />
              ))}
            </TierGroup>
          )}

          {doc.standaloneGroups.length > 0 && (
            <TierGroup
              title="Ungrouped"
              count={doc.standaloneGroups.reduce(
                (sum, g) => sum + g.steps.length,
                0,
              )}
              open={openTiers.standalone}
              onToggle={() => toggleTier("standalone")}
            >
              {doc.standaloneGroups.map((group) => (
                <div key={group.file} className={styles.moduleFileGroup}>
                  <div className={styles.moduleFileLabel} title={group.file}>
                    {group.shortFile}
                  </div>
                  <ul className={`${styles.nodeList} ${styles.treeBranch}`}>
                    {group.steps.map((step) => (
                      <NodeRow
                        key={step.node.id}
                        node={step.node}
                        depth={0}
                        edgeChange={step.edgeChange}
                        signals={step.signals}
                        active={
                          selection?.type === "node" &&
                          selection.id === step.node.id
                        }
                        onSelect={() =>
                          onSelect({ type: "node", id: step.node.id })
                        }
                      />
                    ))}
                  </ul>
                </div>
              ))}
            </TierGroup>
          )}

          {doc.importEdges.length > 0 && (
            <TierGroup
              title="Imports"
              count={doc.importEdges.length}
              open={openTiers.topology}
              onToggle={() => toggleTier("topology")}
            >
              <ul className={styles.edgeList}>
                {doc.importEdges.map((e) => (
                  <li
                    key={`${e.from}->${e.to}:${e.change}`}
                    className={`${styles.edgeItem} ${
                      e.change === "added"
                        ? styles.edgeAdded
                        : styles.edgeRemoved
                    }`}
                  >
                    <span className={styles.edgeSign}>
                      {e.change === "added" ? "+" : "-"}
                    </span>
                    <span
                      className={styles.edgeText}
                      title={`${e.from} -> ${e.to}`}
                    >
                      <span className={styles.edgePath}>
                        {shortPath(stripPrefix(e.from))}
                      </span>
                      <ArrowRight
                        size={ICON_SIZE.xs}
                        className={styles.edgeArrow}
                        aria-hidden="true"
                      />
                      <span className={styles.edgePath}>
                        {stripPrefix(e.to)}
                      </span>
                    </span>
                  </li>
                ))}
              </ul>
            </TierGroup>
          )}

          {doc.mechanicalNodes.length > 0 && (
            <TierGroup
              title="Cosmetic"
              count={doc.mechanicalNodes.length}
              open={openTiers.mechanical}
              onToggle={() => toggleTier("mechanical")}
            >
              <ul className={styles.nodeList}>
                {doc.mechanicalNodes.map((node) => (
                  <NodeRow
                    key={node.id}
                    node={node}
                    depth={0}
                    showFile
                    active={
                      selection?.type === "node" && selection.id === node.id
                    }
                    onSelect={() => onSelect({ type: "node", id: node.id })}
                  />
                ))}
              </ul>
            </TierGroup>
          )}

          {doc.unmappedHunks.length > 0 && (
            <TierGroup
              title="Unmapped"
              count={doc.unmappedHunks.length}
              open={openTiers.unmapped}
              onToggle={() => toggleTier("unmapped")}
            >
              <UnmappedList
                hunks={doc.unmappedHunks}
                selection={selection}
                onSelect={onSelect}
              />
            </TierGroup>
          )}
        </div>
      ) : (
        <div className={styles.sidebarBody}>
          {moduleTree.map((pkg) => (
            <PackageGroup
              key={pkg.name}
              pkg={pkg}
              selection={selection}
              onSelect={onSelect}
            />
          ))}

          {delta.unmapped_hunks.length > 0 && (
            <TierGroup
              title="Unmapped"
              count={delta.unmapped_hunks.length}
              open={openTiers.unmapped}
              onToggle={() => toggleTier("unmapped")}
            >
              <UnmappedList
                hunks={delta.unmapped_hunks}
                selection={selection}
                onSelect={onSelect}
              />
            </TierGroup>
          )}
        </div>
      )}
    </aside>
  );
};

const TierGroup: React.FC<{
  title: string;
  count: number;
  open: boolean;
  onToggle: () => void;
  children: React.ReactNode;
}> = ({ title, count, open, onToggle, children }) => (
  <section className={styles.tierGroup}>
    <button type="button" className={styles.tierHeader} onClick={onToggle}>
      <Chevron open={open} />
      <span className={styles.tierTitle}>{title}</span>
      <span className={styles.tierCount}>{count}</span>
    </button>
    {open && <div className={styles.tierContent}>{children}</div>}
  </section>
);

const outlineArchetypeClass: Record<ClusterArchetype, string> = {
  api_change: styles.archetypeApi,
  new_feature: styles.archetypeFeature,
  removal: styles.archetypeRemoval,
  refactor: styles.archetypeRefactor,
  wiring: styles.archetypeWiring,
  tests: styles.archetypeTests,
  logic_update: styles.archetypeLogic,
  mechanical: styles.archetypeMechanical,
};

const FlowOutlineGroup: React.FC<{
  flow: FlowSection;
  summaryState?: ClusterSummaryState;
  focused: boolean;
  selection: Selection;
  onSelectFlow: () => void;
  onSelectNode: (id: string) => void;
}> = ({
  flow,
  summaryState,
  focused,
  selection,
  onSelectFlow,
  onSelectNode,
}) => {
  const [open, setOpen] = useState(true);

  const renderStepRow = (step: FlowStep) => (
    <NodeRow
      key={step.node.id}
      node={step.node}
      depth={step.depth}
      relation={step.isSharedHub ? "shared" : step.relation}
      edgeChange={step.edgeChange}
      showFile
      signals={step.signals}
      active={selection?.type === "node" && selection.id === step.node.id}
      onSelect={() => onSelectNode(step.node.id)}
    />
  );

  const scopeText =
    flow.cluster.scope || archetypeLabel(flow.cluster.archetype);
  const archetypeText = archetypeLabel(flow.cluster.archetype);
  const summaryText = summaryState?.text ?? flow.cluster.summary;
  const archetypeClass =
    outlineArchetypeClass[flow.cluster.archetype] ?? styles.archetypeLogic;
  const title = clusterTitle(flow.cluster);
  const tooltip = summaryText
    ? `${title}\n${summaryText} - click to scroll to this group`
    : `${title} - click to scroll to this group`;

  return (
    <div
      className={`${styles.clusterGroup} ${focused ? styles.clusterFocused : ""}`}
    >
      <div className={styles.clusterHeaderRow}>
        <button
          type="button"
          className={styles.clusterChevronBtn}
          onClick={() => setOpen((v) => !v)}
          aria-label={open ? "Collapse group" : "Expand group"}
        >
          <Chevron open={open} />
        </button>
        <button
          type="button"
          className={styles.clusterHeader}
          onClick={onSelectFlow}
          title={tooltip}
        >
          <span className={styles.clusterTitleStack}>
            <span className={`${styles.clusterArchetypeTag} ${archetypeClass}`}>
              {archetypeText}
            </span>
            <span className={styles.clusterTitleText}>{scopeText}</span>
            {summaryText && (
              <span className={styles.clusterTitleSub}>{summaryText}</span>
            )}
          </span>
          {flow.signals.length > 0 && (
            <span
              className={styles.clusterSignalDot}
              title={flow.signals.map((s) => s.label).join(" · ")}
            />
          )}
        </button>
      </div>
      {open && (
        <ul className={`${styles.nodeList} ${styles.treeBranch}`}>
          {flow.sharedFoundations.map(renderStepRow)}
          {flow.steps.map(renderStepRow)}
        </ul>
      )}
    </div>
  );
};

interface PkgGroupData {
  name: string;
  files: { file: string; shortFile: string; nodes: NodeDelta[] }[];
}

const PackageGroup: React.FC<{
  pkg: PkgGroupData;
  selection: Selection;
  onSelect: (sel: Selection) => void;
}> = ({ pkg, selection, onSelect }) => {
  const [open, setOpen] = useState(true);
  const total = pkg.files.reduce((s, f) => s + f.nodes.length, 0);

  return (
    <section className={styles.tierGroup}>
      <button
        type="button"
        className={styles.tierHeader}
        onClick={() => setOpen((v) => !v)}
      >
        <Chevron open={open} />
        <span className={styles.tierTitle}>{pkg.name}</span>
        <span className={styles.tierCount}>{total}</span>
      </button>
      {open && (
        <div className={styles.tierContent}>
          {pkg.files.map((f) => (
            <div key={f.file} className={styles.moduleFileGroup}>
              <button
                type="button"
                className={`${styles.moduleFileLabel} ${styles.moduleFileLabelBtn} ${
                  selection?.type === "file" && selection.file === f.file
                    ? styles.moduleFileLabelBtnActive
                    : ""
                }`}
                title={f.file}
                onClick={() => onSelect({ type: "file", file: f.file })}
              >
                {f.shortFile}
              </button>
              <ul className={`${styles.nodeList} ${styles.treeBranch}`}>
                {f.nodes.map((node) => (
                  <NodeRow
                    key={node.id}
                    node={node}
                    depth={0}
                    active={
                      selection?.type === "node" && selection.id === node.id
                    }
                    onSelect={() => onSelect({ type: "node", id: node.id })}
                  />
                ))}
              </ul>
            </div>
          ))}
        </div>
      )}
    </section>
  );
};

const NodeRow: React.FC<{
  node: NodeDelta;
  depth: number;
  relation?: string;
  edgeChange?: EdgeDelta["change"];
  showFile?: boolean;
  signals?: ChangeSignal[];
  active: boolean;
  onSelect: () => void;
}> = ({
  node,
  depth,
  relation,
  edgeChange,
  showFile,
  signals,
  active,
  onSelect,
}) => {
  const signalTooltip = signals
    ?.map((signal) => signal.title ?? signal.label)
    .join(" · ");
  const file = nodeFile(node);
  const relChangeClass =
    edgeChange === "added"
      ? styles.relAdded
      : edgeChange === "removed"
        ? styles.relRemoved
        : "";
  return (
    <li
      className={styles.nodeItem}
      style={
        depth > 0
          ? ({ "--tree-depth": depth } as React.CSSProperties)
          : undefined
      }
    >
      <button
        type="button"
        className={`${styles.nodeBtn} ${active ? styles.nodeBtnActive : ""}`}
        onClick={onSelect}
        title={`${node.qualified_name} (${file})`}
      >
        <div className={styles.nodeRowContent}>
          <div className={styles.nodeRowMain}>
            {depth > 0 && (
              <span
                className={`${styles.treeConnector} ${relation ? relChangeClass : ""}`}
                title={
                  relation
                    ? treeRelationTooltip(relation, edgeChange)
                    : "Nested under the symbol above"
                }
              >
                <CornerDownRight size={ICON_SIZE.xs} aria-hidden="true" />
                {relation}
              </span>
            )}
            {relation && depth === 0 && (
              <span
                className={`${styles.nodeRelTag} ${relation === "shared" ? styles.relShared : ""}`}
                title={treeRelationTooltip(relation, edgeChange)}
              >
                {relation}
              </span>
            )}
            <span className={styles.nodeName}>{node.qualified_name}</span>
            {signalTooltip && (
              <span className={styles.nodeWarnDot} title={signalTooltip} />
            )}
            <span className={styles.nodeOpTag}>
              {shortOp(
                node.ops.includes("extracted_from")
                  ? "extracted_from"
                  : node.ops[0],
              )}
            </span>
          </div>
          {showFile && file && (
            <div className={styles.nodeRowFile}>{compactFileLabel(file)}</div>
          )}
        </div>
      </button>
    </li>
  );
};

const UnmappedList: React.FC<{
  hunks: RawFileDiff[];
  selection: Selection;
  onSelect: (sel: Selection) => void;
}> = ({ hunks, selection, onSelect }) => (
  <ul className={styles.nodeList}>
    {hunks.map((raw) => {
      const active =
        selection?.type === "unmapped" && selection.file === raw.file;
      return (
        <li key={`${raw.file}:${raw.reason}`}>
          <button
            type="button"
            className={`${styles.nodeBtn} ${active ? styles.nodeBtnActive : ""}`}
            onClick={() => onSelect({ type: "unmapped", file: raw.file })}
          >
            <span className={styles.nodeName}>{raw.file}</span>
            <span className={styles.nodeOpTag}>
              +{raw.added_lines}/-{raw.removed_lines}
            </span>
          </button>
        </li>
      );
    })}
  </ul>
);

function buildModuleTree(nodes: NodeDelta[]): PkgGroupData[] {
  const pkgMap = new Map<string, Map<string, NodeDelta[]>>();

  for (const n of nodes) {
    if (n.role !== "changed") continue;
    const file = nodeFile(n) || "(unknown)";
    const parts = file.split("/");
    const pkg =
      parts.length >= 2 &&
      (parts[0] === "crates" || parts[0] === "packages" || parts[0] === "apps")
        ? `${parts[0]}/${parts[1]}`
        : parts[0];

    let fileMap = pkgMap.get(pkg);
    if (!fileMap) {
      fileMap = new Map();
      pkgMap.set(pkg, fileMap);
    }
    let fileNodes = fileMap.get(file);
    if (!fileNodes) {
      fileNodes = [];
      fileMap.set(file, fileNodes);
    }
    fileNodes.push(n);
  }

  return Array.from(pkgMap.entries())
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([name, fileMap]) => ({
      name,
      files: Array.from(fileMap.entries())
        .sort(([a], [b]) => a.localeCompare(b))
        .map(([file, fileNodes]) => ({
          file,
          shortFile: file.startsWith(`${name}/`)
            ? file.slice(name.length + 1)
            : file,
          nodes: fileNodes,
        })),
    }));
}
