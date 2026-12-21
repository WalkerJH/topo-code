import {
  type AggregateSignal,
  type Cluster,
  type EdgeChange,
  type EdgeDelta,
  type EdgeKind,
  type NodeDelta,
  type NodeSignal,
  nodeExtractedFrom,
  nodeFile,
  nodeUnchangedCallerCount,
  type RawFileDiff,
  type RelatedSymbol,
  type SystemDelta,
} from "./types";

export interface ChangeSignal {
  kind: "coupling" | "visibility" | "contract" | "bloat" | "impact";
  label: string;
  title?: string;
}

export interface FlowCrossRef {
  targetId: string;
  name: string;
  relation: string;
  scope: "shared" | "other_flow";
  change?: EdgeDelta["change"];
}

export function treeRelationTooltip(
  relation: string,
  edgeChange?: EdgeDelta["change"],
): string | undefined {
  switch (relation) {
    case "calls":
      return "Existing call edge: the parent symbol calls this symbol (unchanged in this diff).";
    case "new call":
      return "New call edge added in this change: the parent symbol now calls this symbol.";
    case "call removed":
      return "Call edge removed in this change: the parent symbol no longer calls this symbol.";
    case "type ref":
      return "Existing type reference: the parent symbol references this type (unchanged in this diff).";
    case "new type ref":
      return "New type reference added in this change: the parent symbol now references this type.";
    case "type ref removed":
      return "Type reference removed in this change: the parent symbol no longer references this type.";
    case "method":
      return edgeChange === "added"
        ? "New method: this symbol is a new member of the parent type."
        : edgeChange === "removed"
          ? "Removed method: this symbol is no longer a member of the parent type."
          : "Method: this symbol is a member of the parent type.";
    case "extracted":
      return "Extracted from the parent symbol.";
    case "shared":
      return "Shared across groups.";
    default:
      return undefined;
  }
}

export function crossRefTooltip(
  relation: string,
  targetName: string,
  edgeChange?: EdgeDelta["change"],
): string {
  switch (relation) {
    case "calls":
      return `Existing call edge (unchanged): this symbol calls ${targetName}.`;
    case "new call":
      return `New call edge added in this change: this symbol now calls ${targetName}.`;
    case "call removed":
      return `Call edge removed in this change: this symbol no longer calls ${targetName}.`;
    case "type ref":
      return `Existing type reference (unchanged): this symbol references ${targetName}.`;
    case "new type ref":
      return `New type reference added in this change: this symbol now references ${targetName}.`;
    case "type ref removed":
      return `Type reference removed in this change: this symbol no longer references ${targetName}.`;
    default:
      return edgeChange === "added"
        ? `New relation to ${targetName}.`
        : edgeChange === "removed"
          ? `Removed relation to ${targetName}.`
          : `Existing relation to ${targetName}.`;
  }
}

export interface FlowStep {
  node: NodeDelta;
  depth: number;
  relation?: string;
  edgeChange?: EdgeDelta["change"];
  isSharedHub?: boolean;
  hubCallerCount?: number;
  extractedFrom?: RelatedSymbol;
  crossRefs: FlowCrossRef[];
  signals: ChangeSignal[];
  lineDelta: { added: number; removed: number };
}

export interface FlowSection {
  cluster: Cluster;
  files: string[];
  fileSummary: string;
  sharedFoundations: FlowStep[];
  steps: FlowStep[];
  signals: ChangeSignal[];
  lineDelta: { added: number; removed: number };
}

export interface StandaloneFileGroup {
  file: string;
  shortFile: string;
  steps: FlowStep[];
  signals: ChangeSignal[];
}

export interface FileStepGroup {
  file: string;
  shortFile: string;
  allCreated: boolean;
  steps: FlowStep[];
}

export interface ModuleFileGroup {
  file: string;
  shortFile: string;
  pkg: string;
  allCreated: boolean;
  steps: FlowStep[];
  signals: ChangeSignal[];
  lineDelta: { added: number; removed: number };
}

export interface ModulePackageGroup {
  name: string;
  files: ModuleFileGroup[];
}

export interface FlowDocument {
  flows: FlowSection[];
  sharedNodes: FlowStep[];
  standaloneGroups: StandaloneFileGroup[];
  mechanicalNodes: NodeDelta[];
  unmappedHunks: RawFileDiff[];
  importEdges: EdgeDelta[];
  nodeById: Map<string, NodeDelta>;
  flowIdByNodeId: Map<string, string>;
  contextCallerCountByNode: Map<string, number>;
  totalChangedNodes: number;
  totalFiles: number;
  totalLineDelta: { added: number; removed: number };
}

const MAX_VISUAL_DEPTH = 3;

const flowDocumentCache = new WeakMap<SystemDelta, FlowDocument>();
const moduleNarrativeCache = new WeakMap<
  SystemDelta,
  {
    packages: ModulePackageGroup[];
    contextCallerCountByNode: Map<string, number>;
    totalChangedNodes: number;
    totalFiles: number;
    totalLineDelta: { added: number; removed: number };
  }
>();
const edgesByFromCache = new WeakMap<SystemDelta, Map<string, EdgeDelta[]>>();
const fileSignalsCache = new WeakMap<
  SystemDelta,
  Map<string, ChangeSignal[]>
>();

function getFileSignals(delta: SystemDelta): Map<string, ChangeSignal[]> {
  const cached = fileSignalsCache.get(delta);
  if (cached) return cached;
  const map = new Map<string, ChangeSignal[]>();
  for (const summary of delta.files ?? []) {
    map.set(summary.file, displayAggregateSignals(summary.signals));
  }
  fileSignalsCache.set(delta, map);
  return map;
}

function getEdgesByFrom(delta: SystemDelta): Map<string, EdgeDelta[]> {
  const cached = edgesByFromCache.get(delta);
  if (cached) return cached;
  const map = new Map<string, EdgeDelta[]>();
  for (const e of delta.edges) {
    if (e.from === e.to) continue;
    let list = map.get(e.from);
    if (!list) {
      list = [];
      map.set(e.from, list);
    }
    list.push(e);
  }
  edgesByFromCache.set(delta, map);
  return map;
}

export function nodeAnchorId(nodeId: string): string {
  return `topo-code-node-${encodeURIComponent(nodeId)}`;
}

export function flowAnchorId(clusterId: string): string {
  return `topo-code-flow-${encodeURIComponent(clusterId)}`;
}

export function unmappedAnchorId(file: string): string {
  return `topo-code-unmapped-${encodeURIComponent(file)}`;
}

export function fileAnchorId(file: string): string {
  return `topo-code-file-${encodeURIComponent(file)}`;
}

export interface FlowStepTreeNode {
  step: FlowStep;
  stickyDepth: number;
  children: FlowStepTreeNode[];
}

/**
 * Restructures a flat DFS-ordered sequence of steps (within a single file block)
 * into a forest based on `step.depth`. Because `buildFlowSection` already clamps
 * `step.depth` to `MAX_VISUAL_DEPTH`, nodes deeper than `MAX_VISUAL_DEPTH` share
 * the same `depth` and naturally become siblings instead of nesting further.
 */
export function nestStepsByDepth(steps: FlowStep[]): FlowStepTreeNode[] {
  const roots: FlowStepTreeNode[] = [];
  const stack: FlowStepTreeNode[] = [];

  for (const step of steps) {
    while (
      stack.length > 0 &&
      stack[stack.length - 1].step.depth >= step.depth
    ) {
      stack.pop();
    }

    const parent = stack[stack.length - 1];
    const node: FlowStepTreeNode = {
      step,
      stickyDepth: parent
        ? Math.min(parent.stickyDepth + 1, MAX_VISUAL_DEPTH)
        : 0,
      children: [],
    };

    if (parent) {
      parent.children.push(node);
    } else {
      roots.push(node);
    }
    stack.push(node);
  }

  return roots;
}

export function groupConsecutiveStepsByFile(
  steps: FlowStep[],
): FileStepGroup[] {
  const groups: FileStepGroup[] = [];
  for (const step of steps) {
    const file = nodeFile(step.node) || "(unknown)";
    const last = groups[groups.length - 1];
    if (last && last.file === file) {
      last.steps.push(step);
      if (!(step.node.ops.length === 1 && step.node.ops[0] === "created")) {
        last.allCreated = false;
      }
    } else {
      groups.push({
        file,
        shortFile: compactFileLabel(file),
        allCreated:
          step.node.ops.length === 1 && step.node.ops[0] === "created",
        steps: [step],
      });
    }
  }
  return groups;
}

export function buildModuleNarrative(delta: SystemDelta): {
  packages: ModulePackageGroup[];
  contextCallerCountByNode: Map<string, number>;
  totalChangedNodes: number;
  totalFiles: number;
  totalLineDelta: { added: number; removed: number };
} {
  const cached = moduleNarrativeCache.get(delta);
  if (cached) return cached;

  const doc = buildFlowDocument(delta);
  const fileSignals = getFileSignals(delta);

  const pkgMap = new Map<string, Map<string, NodeDelta[]>>();
  for (const n of delta.nodes) {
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

  const packages: ModulePackageGroup[] = Array.from(pkgMap.entries())
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([name, fileMap]) => ({
      name,
      files: Array.from(fileMap.entries())
        .sort(([a], [b]) => a.localeCompare(b))
        .map(([file, fileNodes]) => {
          const sortedNodes = [...fileNodes].sort((a, b) => {
            const lineA = (a.after_span ?? a.before_span)?.start_line ?? 0;
            const lineB = (b.after_span ?? b.before_span)?.start_line ?? 0;
            return (
              lineA - lineB || a.qualified_name.localeCompare(b.qualified_name)
            );
          });
          const fileMemberSet = new Set(sortedNodes.map((n) => n.id));
          const steps: FlowStep[] = sortedNodes.map((node) => ({
            node,
            depth: 0,
            extractedFrom: nodeExtractedFrom(node),
            crossRefs: visibleCrossRefs(node, fileMemberSet, new Set()),
            signals: displayNodeSignals(node.signals),
            lineDelta: computeLineDelta(node),
          }));
          const allCreated =
            steps.length > 0 &&
            steps.every(
              (s) => s.node.ops.length === 1 && s.node.ops[0] === "created",
            );
          const lineDelta = steps.reduce(
            (acc, s) => ({
              added: acc.added + s.lineDelta.added,
              removed: acc.removed + s.lineDelta.removed,
            }),
            { added: 0, removed: 0 },
          );
          const signals = fileSignals.get(file) ?? [];
          return {
            file,
            shortFile: file.startsWith(`${name}/`)
              ? file.slice(name.length + 1)
              : compactFileLabel(file),
            pkg: name,
            allCreated,
            steps,
            signals,
            lineDelta,
          };
        }),
    }));

  const result = {
    packages,
    contextCallerCountByNode: doc.contextCallerCountByNode,
    totalChangedNodes: doc.totalChangedNodes,
    totalFiles: doc.totalFiles,
    totalLineDelta: doc.totalLineDelta,
  };
  moduleNarrativeCache.set(delta, result);
  return result;
}

export function buildFlowDocument(delta: SystemDelta): FlowDocument {
  const cached = flowDocumentCache.get(delta);
  if (cached) return cached;

  const edgesByFrom = getEdgesByFrom(delta);
  const nodeById = new Map<string, NodeDelta>(
    delta.nodes.map((n) => [n.id, n]),
  );

  // Unchanged-caller counts are shared node facts computed once in Rust.
  const contextCallerCountByNode = new Map<string, number>();
  for (const node of delta.nodes) {
    const count = nodeUnchangedCallerCount(node);
    if (count > 0) contextCallerCountByNode.set(node.id, count);
  }

  const importEdges = delta.edges.filter(
    (e) => e.kind === "imports" && e.change !== "unchanged_impacted",
  );
  const fileSignals = getFileSignals(delta);

  const substantiveClusters = delta.clusters.filter(
    (c) => c.category === "boundary" || c.category === "logic",
  );
  const connectedClusters = substantiveClusters.filter(
    (c) => c.node_ids.length >= 2,
  );
  const singleNodeClusters = substantiveClusters.filter(
    (c) => c.node_ids.length === 1,
  );

  // Build connected flows in the canonical cluster order from the shared delta.
  const flows: FlowSection[] = connectedClusters.map((cluster) =>
    buildFlowSection(cluster, nodeById, edgesByFrom),
  );
  const flowIdByNodeId = new Map<string, string>();
  for (const cluster of connectedClusters) {
    for (const id of cluster.node_ids) flowIdByNodeId.set(id, cluster.id);
  }

  // Split single-node substantive clusters into:
  // 1) Cross-flow shared hubs (referenced by 2+ changed nodes in other flows)
  // 2) Truly standalone changes grouped by file
  const incomingChangedCount = new Map<string, number>();
  for (const e of delta.edges) {
    if (
      (e.kind === "calls" || e.kind === "references_type") &&
      e.from !== e.to
    ) {
      const fromNode = nodeById.get(e.from);
      if (fromNode?.role === "changed") {
        incomingChangedCount.set(
          e.to,
          (incomingChangedCount.get(e.to) ?? 0) + 1,
        );
      }
    }
  }

  const sharedNodes: FlowStep[] = [];
  const standaloneByFile = new Map<string, NodeDelta[]>();
  for (const c of singleNodeClusters) {
    const node = nodeById.get(c.node_ids[0]);
    if (!node) continue;
    const callers = incomingChangedCount.get(node.id) ?? 0;
    if (callers >= 2) {
      sharedNodes.push({
        node,
        depth: 0,
        isSharedHub: true,
        hubCallerCount: callers,
        extractedFrom: nodeExtractedFrom(node),
        crossRefs: visibleCrossRefs(node, new Set([node.id]), new Set()),
        signals: displayNodeSignals(node.signals),
        lineDelta: computeLineDelta(node),
      });
      continue;
    }
    const file = nodeFile(node) || "(unknown)";
    let fileNodes = standaloneByFile.get(file);
    if (!fileNodes) {
      fileNodes = [];
      standaloneByFile.set(file, fileNodes);
    }
    fileNodes.push(node);
  }

  sharedNodes.sort(
    (a, b) =>
      (b.hubCallerCount ?? 0) - (a.hubCallerCount ?? 0) ||
      a.node.qualified_name.localeCompare(b.node.qualified_name),
  );

  const standaloneGroups: StandaloneFileGroup[] = Array.from(
    standaloneByFile.entries(),
  )
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([file, nodes]) => {
      const steps: FlowStep[] = nodes.map((node) => ({
        node,
        depth: 0,
        extractedFrom: nodeExtractedFrom(node),
        crossRefs: visibleCrossRefs(node, new Set([node.id]), new Set()),
        signals: displayNodeSignals(node.signals),
        lineDelta: computeLineDelta(node),
      }));
      return {
        file,
        shortFile: compactFileLabel(file),
        steps,
        signals: fileSignals.get(file) ?? [],
      };
    });

  // Sort standalone file groups: files with signals first, then alphabetically
  standaloneGroups.sort(
    (a, b) =>
      b.signals.length - a.signals.length || a.file.localeCompare(b.file),
  );

  const mechanicalNodes: NodeDelta[] = delta.clusters
    .filter((c) => c.category === "mechanical")
    .flatMap((c) =>
      c.node_ids
        .map((nid) => nodeById.get(nid))
        .filter((n): n is NodeDelta => Boolean(n)),
    );

  const changedNodes = delta.nodes.filter((n) => n.role === "changed");
  const allFiles = new Set<string>();
  for (const n of changedNodes) {
    const f = nodeFile(n);
    if (f) allFiles.add(f);
  }
  for (const u of delta.unmapped_hunks) {
    allFiles.add(u.file);
  }

  const result: FlowDocument = {
    flows,
    sharedNodes,
    standaloneGroups,
    mechanicalNodes,
    unmappedHunks: delta.unmapped_hunks,
    importEdges,
    nodeById,
    flowIdByNodeId,
    contextCallerCountByNode,
    totalChangedNodes: changedNodes.length,
    totalFiles: allFiles.size,
    totalLineDelta: sumLineDeltas([
      ...changedNodes.map((n) => computeLineDelta(n)),
      ...delta.unmapped_hunks.map((u) => ({
        added: u.added_lines,
        removed: u.removed_lines,
      })),
    ]),
  };
  flowDocumentCache.set(delta, result);
  return result;
}

function buildFlowSection(
  cluster: Cluster,
  nodeById: Map<string, NodeDelta>,
  edgesByFrom: Map<string, EdgeDelta[]>,
): FlowSection {
  const memberSet = new Set(cluster.node_ids);

  // Count intra-flow call in-degree to detect shared hubs (diamond fan-in)
  const callInDegree = new Map<string, number>();
  for (const id of cluster.node_ids) callInDegree.set(id, 0);

  for (const id of cluster.node_ids) {
    const outEdges = edgesByFrom.get(id);
    if (!outEdges) continue;
    for (const e of outEdges) {
      if (
        (e.kind === "calls" || e.kind === "references_type") &&
        memberSet.has(e.to)
      ) {
        callInDegree.set(e.to, (callInDegree.get(e.to) ?? 0) + 1);
      }
    }
  }

  // In clusters with >= 4 nodes, lift nodes called by >= 3 siblings into sharedFoundations
  const sharedHubIds = new Set<string>();
  if (cluster.node_ids.length >= 4) {
    for (const [id, deg] of callInDegree.entries()) {
      if (deg >= 3) {
        sharedHubIds.add(id);
      }
    }
  }

  const sharedFoundations: FlowStep[] = Array.from(sharedHubIds)
    .map((id) => nodeById.get(id))
    .filter((n): n is NodeDelta => Boolean(n))
    .sort(
      (a, b) => (callInDegree.get(b.id) ?? 0) - (callInDegree.get(a.id) ?? 0),
    )
    .map((node) => ({
      node,
      depth: 0,
      isSharedHub: true,
      hubCallerCount: callInDegree.get(node.id) ?? 0,
      extractedFrom: nodeExtractedFrom(node),
      crossRefs: visibleCrossRefs(node, memberSet, sharedHubIds),
      signals: displayNodeSignals(node.signals),
      lineDelta: computeLineDelta(node),
    }));

  // Build call/membership tree over non-hub members
  const treeMemberIds = cluster.node_ids.filter((id) => !sharedHubIds.has(id));
  const treeMemberSet = new Set(treeMemberIds);

  const children = new Map<
    string,
    { id: string; rel: string; change?: EdgeDelta["change"] }[]
  >();
  const inDegree = new Map<string, number>();
  for (const id of treeMemberIds) {
    children.set(id, []);
    inDegree.set(id, 0);
  }

  for (const id of treeMemberIds) {
    const outEdges = edgesByFrom.get(id);
    if (!outEdges) continue;
    for (const e of outEdges) {
      if (!treeMemberSet.has(e.to)) continue;
      if (e.kind === "calls") {
        const list = children.get(e.from);
        if (!list) continue;
        const rel =
          e.change === "added"
            ? "new call"
            : e.change === "removed"
              ? "call removed"
              : "calls";
        list.push({ id: e.to, rel, change: e.change });
        inDegree.set(e.to, (inDegree.get(e.to) ?? 0) + 1);
      } else if (e.kind === "references_type") {
        const list = children.get(e.from);
        if (!list) continue;
        const rel =
          e.change === "added"
            ? "new type ref"
            : e.change === "removed"
              ? "type ref removed"
              : "type ref";
        list.push({ id: e.to, rel, change: e.change });
        inDegree.set(e.to, (inDegree.get(e.to) ?? 0) + 1);
      } else if (e.kind === "member_of") {
        const list = children.get(e.to);
        if (!list) continue;
        list.push({ id: e.from, rel: "method", change: e.change });
        inDegree.set(e.from, (inDegree.get(e.from) ?? 0) + 1);
      }
    }
  }

  // Also link extracted_from relationships inside the cluster
  for (const id of treeMemberIds) {
    const node = nodeById.get(id);
    const srcId = node ? nodeExtractedFrom(node)?.id : undefined;
    if (srcId && treeMemberSet.has(srcId) && srcId !== id) {
      const list = children.get(srcId);
      if (!list) continue;
      const existing = list.find((c) => c.id === id);
      if (existing) {
        existing.rel = "extracted";
      } else {
        list.push({ id, rel: "extracted" });
        inDegree.set(id, (inDegree.get(id) ?? 0) + 1);
      }
    }
  }

  const roots = treeMemberIds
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

  // Bias DFS child ordering toward same-file children first (then grouped by target file)
  // so consecutive steps from the same file stay together in cohesive file blocks.
  for (const [parentId, list] of children.entries()) {
    const parentNode = nodeById.get(parentId);
    const parentFile = parentNode ? nodeFile(parentNode) : "";
    list.sort((a, b) => {
      const na = nodeById.get(a.id);
      const nb = nodeById.get(b.id);
      const fa = na ? nodeFile(na) : "";
      const fb = nb ? nodeFile(nb) : "";
      const sameA = fa === parentFile ? 0 : 1;
      const sameB = fb === parentFile ? 0 : 1;
      if (sameA !== sameB) return sameA - sameB;
      if (fa !== fb) return fa.localeCompare(fb);
      const lineA = (na?.after_span ?? na?.before_span)?.start_line ?? 0;
      const lineB = (nb?.after_span ?? nb?.before_span)?.start_line ?? 0;
      return lineA - lineB;
    });
  }

  const visited = new Set<string>();
  const steps: FlowStep[] = [];

  const dfs = (
    id: string,
    depth: number,
    relation?: string,
    edgeChange?: EdgeDelta["change"],
  ) => {
    if (visited.has(id)) return;
    const node = nodeById.get(id);
    if (!node) return;
    visited.add(id);
    steps.push({
      node,
      depth: Math.min(depth, MAX_VISUAL_DEPTH),
      relation,
      edgeChange,
      extractedFrom: nodeExtractedFrom(node),
      crossRefs: visibleCrossRefs(node, memberSet, sharedHubIds),
      signals: displayNodeSignals(node.signals),
      lineDelta: computeLineDelta(node),
    });
    for (const child of children.get(id) ?? []) {
      dfs(child.id, depth + 1, child.rel, child.change);
    }
  };

  for (const r of roots) {
    dfs(r, 0);
  }
  for (const id of treeMemberIds) {
    if (!visited.has(id)) {
      dfs(id, 0);
    }
  }

  const fileCounts = new Map<string, number>();
  for (const nid of cluster.node_ids) {
    const n = nodeById.get(nid);
    const f = n ? nodeFile(n) : "";
    if (f) fileCounts.set(f, (fileCounts.get(f) ?? 0) + 1);
  }
  const files = Array.from(fileCounts.entries())
    .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
    .map(([f]) => f);

  const fileSummary = formatFileSummary(files);

  const allSteps = [...sharedFoundations, ...steps];
  const signals = displayAggregateSignals(cluster.signals);
  const lineDelta = sumLineDeltas(allSteps.map((s) => s.lineDelta));

  return {
    cluster,
    files,
    fileSummary,
    sharedFoundations,
    steps,
    signals,
    lineDelta,
  };
}

function crossRefRelation(edgeKind: EdgeKind, change: EdgeChange): string {
  if (edgeKind === "references_type") {
    return change === "added"
      ? "new type ref"
      : change === "removed"
        ? "type ref removed"
        : "type ref";
  }
  return change === "added"
    ? "new call"
    : change === "removed"
      ? "call removed"
      : "calls";
}

function visibleCrossRefs(
  node: NodeDelta,
  memberSet: Set<string>,
  sharedHubIds: Set<string>,
): FlowCrossRef[] {
  const refs: FlowCrossRef[] = [];
  const seen = new Set<string>();
  for (const ref of node.cross_refs ?? []) {
    if (ref.target_id === node.id || seen.has(ref.target_id)) continue;
    let scope: "shared" | "other_flow" | null = null;
    if (sharedHubIds.has(ref.target_id)) {
      scope = "shared";
    } else if (!memberSet.has(ref.target_id)) {
      scope = "other_flow";
    }
    if (!scope) continue;
    seen.add(ref.target_id);
    refs.push({
      targetId: ref.target_id,
      name: ref.target_name,
      relation: crossRefRelation(ref.edge_kind, ref.change),
      scope,
      change: ref.change,
    });
  }
  return refs;
}

export type LineDelta = { added: number; removed: number };

export function sumLineDeltas(deltas: LineDelta[]): LineDelta {
  let added = 0;
  let removed = 0;
  for (const d of deltas) {
    added += d.added;
    removed += d.removed;
  }
  return { added, removed };
}

export function computeLineDelta(node: NodeDelta): LineDelta {
  if (!node.text_diff) {
    const beforeLines = node.before_span
      ? node.before_span.end_line - node.before_span.start_line + 1
      : 0;
    const afterLines = node.after_span
      ? node.after_span.end_line - node.after_span.start_line + 1
      : 0;
    return {
      added: Math.max(0, afterLines - beforeLines),
      removed: Math.max(0, beforeLines - afterLines),
    };
  }
  let added = 0;
  let removed = 0;
  for (const line of node.text_diff.split("\n")) {
    if (line.startsWith("+") && !line.startsWith("+++")) added++;
    else if (line.startsWith("-") && !line.startsWith("---")) removed++;
  }
  return { added, removed };
}

function formatNodeSignal(signal: NodeSignal): ChangeSignal {
  switch (signal.kind) {
    case "visibility_widened":
      return {
        kind: "visibility",
        label: "visibility widened",
        title: "Symbol visibility was widened to public",
      };
    case "public_signature_changed":
      return {
        kind: "contract",
        label: "public signature",
        title: "Public signature changed",
      };
    case "function_growth":
      return {
        kind: "bloat",
        label: `+${signal.net_growth} lines`,
        title: `Function grew from ${signal.before_lines} to ${signal.after_lines} lines`,
      };
    case "unchanged_caller_impact":
      return {
        kind: "impact",
        label: `${signal.count} ${signal.count === 1 ? "caller" : "callers"}`,
        title: `${signal.count} unchanged callers in the repository`,
      };
  }
}

function displayNodeSignals(signals?: NodeSignal[]): ChangeSignal[] {
  return (signals ?? []).map(formatNodeSignal);
}

function formatAggregateSignal(signal: AggregateSignal): ChangeSignal {
  switch (signal.kind) {
    case "added_imports":
      return {
        kind: "coupling",
        label: `+${signal.count} ${signal.count === 1 ? "import" : "imports"}`,
        title: `${signal.count} new module import edge(s) in files touched by this group`,
      };
    case "visibility_widened":
      return {
        kind: "visibility",
        label:
          signal.count === 1
            ? "visibility widened"
            : `${signal.count} visibility widened`,
        title: "Symbol visibility widened to public",
      };
    case "public_signature_changed":
      return {
        kind: "contract",
        label:
          signal.count === 1
            ? "public signature"
            : `${signal.count} public signatures`,
        title: "Public signature changed",
      };
    case "function_growth":
      return {
        kind: "bloat",
        label:
          signal.count === 1
            ? "function growth"
            : `${signal.count} large functions`,
        title: "One or more functions grew by 40+ lines",
      };
    case "unchanged_caller_impact":
      return {
        kind: "impact",
        label: `${signal.count} ${signal.count === 1 ? "caller" : "callers"}`,
        title: `${signal.count} unchanged repo callers impacted`,
      };
  }
}

function displayAggregateSignals(signals?: AggregateSignal[]): ChangeSignal[] {
  return (signals ?? []).map(formatAggregateSignal);
}

export function formatFileSummary(files: string[]): string {
  if (files.length === 0) return "";
  const shown = files.slice(0, 2).map((f) => f.split("/").pop() ?? f);
  const extra = files.length - shown.length;
  return extra > 0 ? `${shown.join(", ")} +${extra}` : shown.join(", ");
}

export function splitFlowTitle(title: string): {
  primary: string;
  secondary?: string;
} {
  for (const sep of [" → ", " ← "]) {
    const idx = title.indexOf(sep);
    if (idx !== -1) {
      return {
        primary: title.slice(0, idx),
        secondary: `${sep.trim()} ${title.slice(idx + sep.length)}`,
      };
    }
  }
  return { primary: title };
}

export function stripPrefix(id: string): string {
  return id.replace(/^(mod:|sym:|file:)/, "");
}

export function shortPath(p: string): string {
  const parts = p.split("/");
  return parts.length > 2 ? parts.slice(-2).join("/") : p;
}

export function compactFileLabel(file: string): string {
  const parts = file.split("/");
  if (
    parts.length >= 4 &&
    (parts[0] === "crates" || parts[0] === "packages" || parts[0] === "apps") &&
    parts[2] === "src"
  ) {
    return `${parts[1]}/${parts.slice(3).join("/")}`;
  }
  return parts.length > 2 ? parts.slice(-2).join("/") : file;
}

export function shortOp(op?: string): string {
  switch (op) {
    case "created":
      return "new";
    case "deleted":
      return "deleted";
    case "moved":
      return "moved";
    case "renamed":
      return "renamed";
    case "extracted_from":
      return "extracted";
    case "wrapped":
      return "wrapped";
    case "unwrapped":
      return "unwrapped";
    case "body_rewritten":
      return "rewritten";
    case "body_edited":
      return "edited";
    case "signature_changed":
      return "signature";
    case "visibility_changed":
      return "visibility";
    case "cosmetic_only":
      return "formatting";
    default:
      return op ?? "";
  }
}
