import React, { useMemo, useState } from "react";
import {
  buildFlowDocument,
  compactFileLabel,
  shortOp,
  shortPath,
  splitFlowTitle,
  stripPrefix,
  type FlowSection,
  type FlowStep,
} from "./flowLayout";
import {
  nodeFile,
  type NodeDelta,
  type RawFileDiff,
  type SystemDelta,
} from "./types";

export type Selection =
  | { type: "node"; id: string }
  | { type: "file"; file: string }
  | { type: "unmapped"; file: string }
  | null;

export type SidebarMode = "flow" | "module";

interface ImpactOutlineProps {
  delta: SystemDelta;
  mode: SidebarMode;
  onModeChange: (mode: SidebarMode) => void;
  selection: Selection;
  focusedClusterId: string | null;
  onSelect: (sel: Selection) => void;
  onSelectFlow: (clusterId: string | null) => void;
}

export const ImpactOutline: React.FC<ImpactOutlineProps> = ({
  delta,
  mode,
  onModeChange,
  selection,
  focusedClusterId,
  onSelect,
  onSelectFlow,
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
    <aside className="topos-sidebar">
      <div className="sidebar-mode-bar">
        <button
          className={`mode-tab ${mode === "flow" ? "active" : ""}`}
          onClick={() => onModeChange("flow")}
        >
          By Flow
        </button>
        <button
          className={`mode-tab ${mode === "module" ? "active" : ""}`}
          onClick={() => onModeChange("module")}
        >
          By Module
        </button>
      </div>

      {mode === "flow" ? (
        <div className="sidebar-body">
          <button
            className={`all-flows-btn ${focusedClusterId === null ? "active" : ""}`}
            onClick={() => onSelectFlow(null)}
          >
            <span>All Flows</span>
            <span className="tier-count">{doc.totalChangedNodes} symbols</span>
          </button>

          {doc.flows.length > 0 && (
            <TierGroup
              title="Flows"
              count={doc.flows.length}
              open={openTiers.flows}
              onToggle={() => toggleTier("flows")}
            >
              {doc.flows.map((flow) => (
                <FlowOutlineGroup
                  key={flow.cluster.id}
                  flow={flow}
                  focused={focusedClusterId === flow.cluster.id}
                  selection={selection}
                  onSelectFlow={() => onSelectFlow(flow.cluster.id)}
                  onSelectNode={(id) => onSelect({ type: "node", id })}
                />
              ))}
            </TierGroup>
          )}

          {doc.sharedNodes.length > 0 && (
            <TierGroup
              title="Shared Across Flows"
              count={doc.sharedNodes.length}
              open={openTiers.shared}
              onToggle={() => toggleTier("shared")}
            >
              <ul className="topos-node-list">
                {doc.sharedNodes.map((step) => (
                  <NodeRow
                    key={step.node.id}
                    node={step.node}
                    depth={0}
                    relation="shared"
                    showFile
                    hasWarning={step.signals.length > 0}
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

          {doc.standaloneGroups.length > 0 && (
            <TierGroup
              title="Standalone (by file)"
              count={doc.standaloneGroups.reduce(
                (sum, g) => sum + g.steps.length,
                0,
              )}
              open={openTiers.standalone}
              onToggle={() => toggleTier("standalone")}
            >
              {doc.standaloneGroups.map((group) => (
                <div key={group.file} className="module-file-group">
                  <div className="module-file-label" title={group.file}>
                    {group.shortFile}
                  </div>
                  <ul className="topos-node-list tree-branch">
                    {group.steps.map((step) => (
                      <NodeRow
                        key={step.node.id}
                        node={step.node}
                        depth={0}
                        hasWarning={step.signals.length > 0}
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
              title="Topology Edges"
              count={doc.importEdges.length}
              open={openTiers.topology}
              onToggle={() => toggleTier("topology")}
            >
              <ul className="topos-edge-list">
                {doc.importEdges.map((e, idx) => (
                  <li key={idx} className={`topos-edge-item edge-${e.change}`}>
                    <span className="edge-sign">
                      {e.change === "added" ? "+" : "-"}
                    </span>
                    <span className="edge-text" title={`${e.from} -> ${e.to}`}>
                      {shortPath(stripPrefix(e.from))} → {stripPrefix(e.to)}
                    </span>
                  </li>
                ))}
              </ul>
            </TierGroup>
          )}

          {doc.mechanicalNodes.length > 0 && (
            <TierGroup
              title="Mechanical & Cosmetic"
              count={doc.mechanicalNodes.length}
              open={openTiers.mechanical}
              onToggle={() => toggleTier("mechanical")}
            >
              <ul className="topos-node-list">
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
        <div className="sidebar-body">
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
  <section className="tier-group">
    <button className="tier-header" onClick={onToggle}>
      <span className="tier-chevron">{open ? "▾" : "▸"}</span>
      <span className="tier-title">{title}</span>
      <span className="tier-count">{count}</span>
    </button>
    {open && <div className="tier-content">{children}</div>}
  </section>
);

const FlowOutlineGroup: React.FC<{
  flow: FlowSection;
  focused: boolean;
  selection: Selection;
  onSelectFlow: () => void;
  onSelectNode: (id: string) => void;
}> = ({ flow, focused, selection, onSelectFlow, onSelectNode }) => {
  const [open, setOpen] = useState(true);

  const renderStepRow = (step: FlowStep) => (
    <NodeRow
      key={step.node.id}
      node={step.node}
      depth={step.depth}
      relation={step.isSharedHub ? "shared" : step.relation}
      showFile
      hasWarning={step.signals.length > 0}
      active={selection?.type === "node" && selection.id === step.node.id}
      onSelect={() => onSelectNode(step.node.id)}
    />
  );

  const { primary, secondary } = splitFlowTitle(flow.cluster.title);

  return (
    <div className={`cluster-group ${focused ? "cluster-focused" : ""}`}>
      <div className="cluster-header-row">
        <button
          className="cluster-chevron-btn"
          onClick={() => setOpen((v) => !v)}
          aria-label={open ? "Collapse flow" : "Expand flow"}
        >
          <span className="tier-chevron">{open ? "▾" : "▸"}</span>
        </button>
        <button
          className="cluster-header"
          onClick={onSelectFlow}
          title={`${flow.cluster.title} — click to focus this flow`}
        >
          <span className="cluster-title-stack">
            <span className="cluster-title-text">{primary}</span>
            {secondary && (
              <span className="cluster-title-sub">{secondary}</span>
            )}
          </span>
          {flow.signals.length > 0 && (
            <span
              className="cluster-signal-dot"
              title={flow.signals.map((s) => s.label).join(" · ")}
            />
          )}
        </button>
      </div>
      {open && (
        <ul className="topos-node-list tree-branch">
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
    <section className="tier-group">
      <button className="tier-header" onClick={() => setOpen((v) => !v)}>
        <span className="tier-chevron">{open ? "▾" : "▸"}</span>
        <span className="tier-title">{pkg.name}</span>
        <span className="tier-count">{total}</span>
      </button>
      {open && (
        <div className="tier-content">
          {pkg.files.map((f) => (
            <div key={f.file} className="module-file-group">
              <button
                className={`module-file-label module-file-label-btn ${
                  selection?.type === "file" && selection.file === f.file
                    ? "active"
                    : ""
                }`}
                title={f.file}
                onClick={() => onSelect({ type: "file", file: f.file })}
              >
                {f.shortFile}
              </button>
              <ul className="topos-node-list tree-branch">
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
  showFile?: boolean;
  hasWarning?: boolean;
  active: boolean;
  onSelect: () => void;
}> = ({ node, depth, relation, showFile, hasWarning, active, onSelect }) => {
  const file = nodeFile(node);
  return (
    <li style={{ paddingLeft: `${depth * 12}px` }}>
      <button
        className={`topos-node-btn ${active ? "active" : ""}`}
        onClick={onSelect}
        title={`${node.qualified_name} (${file})`}
      >
        <div className="node-row-content">
          <div className="node-row-main">
            {depth > 0 && <span className="tree-connector">↳</span>}
            <span className="node-name">{node.qualified_name}</span>
            {relation && (
              <span
                className={`node-rel-tag ${relation === "shared" ? "rel-shared" : ""}`}
              >
                {relation}
              </span>
            )}
            {hasWarning && <span className="node-warn-dot" title="Maintainability / impact signal" />}
            <span className="node-op-tag">{shortOp(node.ops[0])}</span>
          </div>
          {showFile && file && (
            <div className="node-row-file">{compactFileLabel(file)}</div>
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
  <ul className="topos-node-list">
    {hunks.map((raw) => {
      const active =
        selection?.type === "unmapped" && selection.file === raw.file;
      return (
        <li key={`${raw.file}:${raw.reason}`}>
          <button
            className={`topos-node-btn ${active ? "active" : ""}`}
            onClick={() => onSelect({ type: "unmapped", file: raw.file })}
          >
            <span className="node-name">{raw.file}</span>
            <span className="node-op-tag">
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

    if (!pkgMap.has(pkg)) pkgMap.set(pkg, new Map());
    const fileMap = pkgMap.get(pkg)!;
    if (!fileMap.has(file)) fileMap.set(file, []);
    fileMap.get(file)!.push(n);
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
