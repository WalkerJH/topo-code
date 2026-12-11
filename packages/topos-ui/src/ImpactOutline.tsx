import React, { useMemo, useState } from "react";
import type { Cluster, EdgeDelta, NodeDelta, RawFileDiff, SystemDelta } from "./types";

export type Selection =
  | { type: "node"; id: string }
  | { type: "unmapped"; file: string }
  | null;

type SidebarMode = "flow" | "module";

interface ImpactOutlineProps {
  delta: SystemDelta;
  selection: Selection;
  onSelect: (sel: Selection) => void;
}

interface TreeItem {
  node: NodeDelta;
  depth: number;
  relation?: string;
}

export const ImpactOutline: React.FC<ImpactOutlineProps> = ({
  delta,
  selection,
  onSelect,
}) => {
  const [mode, setMode] = useState<SidebarMode>("flow");
  const [openTiers, setOpenTiers] = useState<Record<string, boolean>>({
    topology: false,
    boundary: true,
    logic: true,
    mechanical: false,
    unmapped: true,
  });

  const toggleTier = (key: string) =>
    setOpenTiers((prev) => ({ ...prev, [key]: !prev[key] }));

  const nodeById = useMemo(
    () => new Map<string, NodeDelta>(delta.nodes.map((n) => [n.id, n])),
    [delta.nodes],
  );

  const importEdges = useMemo(
    () =>
      delta.edges.filter(
        (e) => e.kind === "imports" && e.change !== "unchanged_impacted",
      ),
    [delta.edges],
  );

  const boundaryClusters = useMemo(
    () => delta.clusters.filter((c) => c.category === "boundary"),
    [delta.clusters],
  );
  const logicClusters = useMemo(
    () => delta.clusters.filter((c) => c.category === "logic"),
    [delta.clusters],
  );
  const mechanicalClusters = useMemo(
    () => delta.clusters.filter((c) => c.category === "mechanical"),
    [delta.clusters],
  );

  const moduleTree = useMemo(() => buildModuleTree(delta.nodes), [delta.nodes]);

  return (
    <aside className="topos-sidebar">
      <div className="sidebar-mode-bar">
        <button
          className={`mode-tab ${mode === "flow" ? "active" : ""}`}
          onClick={() => setMode("flow")}
        >
          By Flow
        </button>
        <button
          className={`mode-tab ${mode === "module" ? "active" : ""}`}
          onClick={() => setMode("module")}
        >
          By Module
        </button>
      </div>

      {mode === "flow" ? (
        <div className="sidebar-body">
          {importEdges.length > 0 && (
            <TierGroup
              title="Topology Edges"
              count={importEdges.length}
              open={openTiers.topology}
              onToggle={() => toggleTier("topology")}
            >
              <ul className="topos-edge-list">
                {importEdges.map((e, idx) => (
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

          {boundaryClusters.length > 0 && (
            <TierGroup
              title="Boundary Changes"
              badge="boundary"
              count={boundaryClusters.reduce((s, c) => s + c.node_ids.length, 0)}
              open={openTiers.boundary}
              onToggle={() => toggleTier("boundary")}
            >
              {boundaryClusters.map((c) => (
                <ClusterTreeGroup
                  key={c.id}
                  cluster={c}
                  nodeById={nodeById}
                  edges={delta.edges}
                  selection={selection}
                  onSelect={onSelect}
                />
              ))}
            </TierGroup>
          )}

          {logicClusters.length > 0 && (
            <TierGroup
              title="Logic Changes"
              badge="logic"
              count={logicClusters.reduce((s, c) => s + c.node_ids.length, 0)}
              open={openTiers.logic}
              onToggle={() => toggleTier("logic")}
            >
              {logicClusters.map((c) => (
                <ClusterTreeGroup
                  key={c.id}
                  cluster={c}
                  nodeById={nodeById}
                  edges={delta.edges}
                  selection={selection}
                  onSelect={onSelect}
                />
              ))}
            </TierGroup>
          )}

          {mechanicalClusters.length > 0 && (
            <TierGroup
              title="Mechanical & Cosmetic"
              count={mechanicalClusters.reduce(
                (s, c) => s + c.node_ids.length,
                0,
              )}
              open={openTiers.mechanical}
              onToggle={() => toggleTier("mechanical")}
            >
              <ul className="topos-node-list">
                {mechanicalClusters.flatMap((c) =>
                  c.node_ids.map((nid) => {
                    const node = nodeById.get(nid);
                    if (!node) return null;
                    return (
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
                    );
                  }),
                )}
              </ul>
            </TierGroup>
          )}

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
  badge?: "boundary" | "logic";
  count: number;
  open: boolean;
  onToggle: () => void;
  children: React.ReactNode;
}> = ({ title, badge, count, open, onToggle, children }) => (
  <section className="tier-group">
    <button className="tier-header" onClick={onToggle}>
      <span className="tier-chevron">{open ? "▾" : "▸"}</span>
      {badge && <span className={`tier-dot dot-${badge}`} />}
      <span className="tier-title">{title}</span>
      <span className="tier-count">{count}</span>
    </button>
    {open && <div className="tier-content">{children}</div>}
  </section>
);

const ClusterTreeGroup: React.FC<{
  cluster: Cluster;
  nodeById: Map<string, NodeDelta>;
  edges: EdgeDelta[];
  selection: Selection;
  onSelect: (sel: Selection) => void;
}> = ({ cluster, nodeById, edges, selection, onSelect }) => {
  const [open, setOpen] = useState(true);
  const items = useMemo(
    () => buildClusterCallTree(cluster, nodeById, edges),
    [cluster, nodeById, edges],
  );

  // Single-node clusters don't need an extra nested wrapper heading
  if (items.length === 1) {
    const item = items[0];
    return (
      <div className="cluster-single">
        <NodeRow
          node={item.node}
          depth={0}
          showFile
          callerCount={cluster.stats.impacted_unchanged_callers}
          active={selection?.type === "node" && selection.id === item.node.id}
          onSelect={() => onSelect({ type: "node", id: item.node.id })}
        />
      </div>
    );
  }

  return (
    <div className="cluster-group">
      <button className="cluster-header" onClick={() => setOpen((v) => !v)}>
        <span className="tier-chevron">{open ? "▾" : "▸"}</span>
        <span className="cluster-title-text" title={cluster.title}>
          {cluster.title}
        </span>
        {cluster.stats.impacted_unchanged_callers > 0 && (
          <span className="badge badge-impact">
            {cluster.stats.impacted_unchanged_callers} callers
          </span>
        )}
      </button>
      {open && (
        <ul className="topos-node-list tree-branch">
          {items.map((item) => (
            <NodeRow
              key={item.node.id}
              node={item.node}
              depth={item.depth}
              relation={item.relation}
              showFile
              active={
                selection?.type === "node" && selection.id === item.node.id
              }
              onSelect={() => onSelect({ type: "node", id: item.node.id })}
            />
          ))}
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
              <div className="module-file-label" title={f.file}>
                {f.shortFile}
              </div>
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
  callerCount?: number;
  active: boolean;
  onSelect: () => void;
}> = ({ node, depth, relation, showFile, callerCount, active, onSelect }) => {
  const file = node.after_span?.file ?? node.before_span?.file ?? "";
  return (
    <li style={{ paddingLeft: `${depth * 14}px` }}>
      <button
        className={`topos-node-btn ${active ? "active" : ""}`}
        onClick={onSelect}
        title={`${node.qualified_name} (${file})`}
      >
        <div className="node-row-content">
          <div className="node-row-main">
            {depth > 0 && <span className="tree-connector">↳</span>}
            <span className="node-name">{node.qualified_name}</span>
            {relation && <span className="node-rel-tag">{relation}</span>}
            {callerCount && callerCount > 0 ? (
              <span className="badge badge-impact">{callerCount}</span>
            ) : (
              <span className="node-op-tag">{shortOp(node.ops[0])}</span>
            )}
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

/**
 * Orders a cluster's nodes as a directed call/membership tree rooted at entry-point callers.
 */
function buildClusterCallTree(
  cluster: Cluster,
  nodeById: Map<string, NodeDelta>,
  edges: EdgeDelta[],
): TreeItem[] {
  const memberSet = new Set(cluster.node_ids);
  const children = new Map<string, { id: string; rel: string }[]>();
  const inDegree = new Map<string, number>();

  for (const id of cluster.node_ids) {
    children.set(id, []);
    inDegree.set(id, 0);
  }

  for (const e of edges) {
    if (!memberSet.has(e.from) || !memberSet.has(e.to) || e.from === e.to) {
      continue;
    }
    if (e.kind === "calls") {
      children.get(e.from)!.push({ id: e.to, rel: "called" });
      inDegree.set(e.to, (inDegree.get(e.to) ?? 0) + 1);
    } else if (e.kind === "member_of") {
      // Owner is parent of method
      children.get(e.to)!.push({ id: e.from, rel: "method" });
      inDegree.set(e.from, (inDegree.get(e.from) ?? 0) + 1);
    }
  }

  // Roots: nodes with inDegree 0 (prefer public / higher out-degree first)
  const roots = cluster.node_ids
    .filter((id) => (inDegree.get(id) ?? 0) === 0)
    .sort((a, b) => {
      const na = nodeById.get(a);
      const nb = nodeById.get(b);
      const pubA = na?.visibility === "public" ? 1 : 0;
      const pubB = nb?.visibility === "public" ? 1 : 0;
      return (
        pubB - pubA ||
        (children.get(b)?.length ?? 0) - (children.get(a)?.length ?? 0)
      );
    });

  const visited = new Set<string>();
  const result: TreeItem[] = [];

  const dfs = (id: string, depth: number, relation?: string) => {
    if (visited.has(id)) return;
    const node = nodeById.get(id);
    if (!node) return;
    visited.add(id);
    result.push({ node, depth, relation });
    for (const child of children.get(id) ?? []) {
      dfs(child.id, depth + 1, child.rel);
    }
  };

  for (const r of roots) {
    dfs(r, 0);
  }
  // Fallback for any nodes in cycles
  for (const id of cluster.node_ids) {
    if (!visited.has(id)) {
      dfs(id, 0);
    }
  }

  return result;
}

function buildModuleTree(nodes: NodeDelta[]): PkgGroupData[] {
  const pkgMap = new Map<string, Map<string, NodeDelta[]>>();

  for (const n of nodes) {
    if (n.role !== "changed") continue;
    const file = n.after_span?.file ?? n.before_span?.file ?? "(unknown)";
    const parts = file.split("/");
    const pkg =
      parts.length >= 2 && (parts[0] === "crates" || parts[0] === "packages" || parts[0] === "apps")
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

function stripPrefix(id: string): string {
  return id.replace(/^(mod:|sym:|file:)/, "");
}

function shortPath(p: string): string {
  const parts = p.split("/");
  return parts.length > 2 ? parts.slice(-2).join("/") : p;
}

function compactFileLabel(file: string): string {
  const parts = file.split("/");
  // Turn `crates/topos-cli/src/main.rs` -> `topos-cli/main.rs`
  if (
    parts.length >= 4 &&
    (parts[0] === "crates" || parts[0] === "packages" || parts[0] === "apps") &&
    parts[2] === "src"
  ) {
    return `${parts[1]}/${parts.slice(3).join("/")}`;
  }
  return parts.length > 2 ? parts.slice(-2).join("/") : file;
}

function shortOp(op?: string): string {
  switch (op) {
    case "created":
      return "new";
    case "deleted":
      return "del";
    case "moved":
      return "moved";
    case "wrapped":
      return "wrap";
    case "body_rewritten":
      return "rewrite";
    case "body_edited":
      return "edit";
    case "signature_changed":
      return "sig";
    case "cosmetic_only":
      return "fmt";
    default:
      return op ?? "";
  }
}
