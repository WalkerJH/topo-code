import {
  nodeFile,
  type Cluster,
  type EdgeDelta,
  type NodeDelta,
  type RawFileDiff,
  type SystemDelta,
} from "./types";

export interface ChangeSignal {
  kind: "coupling" | "visibility" | "contract" | "bloat" | "impact";
  label: string;
  title?: string;
}

export interface CrossRef {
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
      return "Shared across clusters.";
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

export interface ExtractedFromRef {
  targetId: string;
  name: string;
  inDelta: boolean;
}

export interface FlowStep {
  node: NodeDelta;
  depth: number;
  relation?: string;
  edgeChange?: EdgeDelta["change"];
  isSharedHub?: boolean;
  hubCallerCount?: number;
  extractedFrom?: ExtractedFromRef;
  crossRefs: CrossRef[];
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
  return `topos-node-${encodeURIComponent(nodeId)}`;
}

export function flowAnchorId(clusterId: string): string {
  return `topos-flow-${encodeURIComponent(clusterId)}`;
}

export function unmappedAnchorId(file: string): string {
  return `topos-unmapped-${encodeURIComponent(file)}`;
}

export function fileAnchorId(file: string): string {
  return `topos-file-${encodeURIComponent(file)}`;
}

export function groupConsecutiveStepsByFile(steps: FlowStep[]): FileStepGroup[] {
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
        allCreated: step.node.ops.length === 1 && step.node.ops[0] === "created",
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
  const edgesByFrom = getEdgesByFrom(delta);
  const importAddedByFile = new Map<string, number>();
  for (const e of doc.importEdges) {
    if (e.change === "added") {
      const f = stripPrefix(e.from);
      importAddedByFile.set(f, (importAddedByFile.get(f) ?? 0) + 1);
    }
  }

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

    if (!pkgMap.has(pkg)) pkgMap.set(pkg, new Map());
    const fileMap = pkgMap.get(pkg)!;
    if (!fileMap.has(file)) fileMap.set(file, []);
    fileMap.get(file)!.push(n);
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
            return lineA - lineB || a.qualified_name.localeCompare(b.qualified_name);
          });
          const fileMemberSet = new Set(sortedNodes.map((n) => n.id));
          const steps: FlowStep[] = sortedNodes.map((node) => ({
            node,
            depth: 0,
            extractedFrom: resolveExtractedFrom(node, doc.nodeById),
            crossRefs: findExternalRefs(
              node.id,
              fileMemberSet,
              new Set(),
              edgesByFrom,
              doc.nodeById,
            ),
            signals: computeNodeSignals(
              node,
              doc.contextCallerCountByNode.get(node.id) ?? 0,
            ),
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
          const unchangedCallers = steps.reduce(
            (sum, s) => sum + (doc.contextCallerCountByNode.get(s.node.id) ?? 0),
            0,
          );
          const signals = aggregateSignals(
            steps,
            importAddedByFile.get(file) ?? 0,
            unchangedCallers,
          );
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
  const nodeById = new Map<string, NodeDelta>(delta.nodes.map((n) => [n.id, n]));

  // Count only unchanged repo (`role === "context"`) callers/consumers per node
  const contextCallerCountByNode = new Map<string, number>();
  for (const e of delta.edges) {
    if (
      (e.kind === "calls" || e.kind === "references_type") &&
      e.change === "unchanged_impacted"
    ) {
      const fromNode = nodeById.get(e.from);
      if (fromNode?.role === "context") {
        contextCallerCountByNode.set(
          e.to,
          (contextCallerCountByNode.get(e.to) ?? 0) + 1,
        );
      }
    }
  }

  const importEdges = delta.edges.filter(
    (e) => e.kind === "imports" && e.change !== "unchanged_impacted",
  );
  const addedImportsByFile = new Map<string, number>();
  for (const e of importEdges) {
    if (e.change === "added") {
      const file = stripPrefix(e.from);
      addedImportsByFile.set(file, (addedImportsByFile.get(file) ?? 0) + 1);
    }
  }

  // Map each changed node to its cluster id for cross-flow jump chips
  const clusterByNodeId = new Map<string, string>();
  for (const c of delta.clusters) {
    for (const nid of c.node_ids) {
      clusterByNodeId.set(nid, c.id);
    }
  }

  const substantiveClusters = delta.clusters.filter(
    (c) => c.category === "boundary" || c.category === "logic",
  );
  const connectedClusters = substantiveClusters.filter(
    (c) => c.node_ids.length >= 2,
  );
  const singleNodeClusters = substantiveClusters.filter(
    (c) => c.node_ids.length === 1,
  );

  // Build connected flows
  const flows: FlowSection[] = connectedClusters.map((cluster) =>
    buildFlowSection(
      cluster,
      nodeById,
      edgesByFrom,
      clusterByNodeId,
      contextCallerCountByNode,
      addedImportsByFile,
    ),
  );

  // Sort flows by significance: maintainability/contract signals + size
  flows.sort((a, b) => {
    const scoreA =
      a.signals.length * 4 +
      a.cluster.stats.boundary_changes * 3 +
      a.cluster.stats.added_cross_module_edges * 2 +
      a.cluster.node_ids.length;
    const scoreB =
      b.signals.length * 4 +
      b.cluster.stats.boundary_changes * 3 +
      b.cluster.stats.added_cross_module_edges * 2 +
      b.cluster.node_ids.length;
    return scoreB - scoreA;
  });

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
        extractedFrom: resolveExtractedFrom(node, nodeById),
        crossRefs: findExternalRefs(
          node.id,
          new Set([node.id]),
          new Set(),
          edgesByFrom,
          nodeById,
        ),
        signals: computeNodeSignals(
          node,
          contextCallerCountByNode.get(node.id) ?? 0,
        ),
        lineDelta: computeLineDelta(node),
      });
      continue;
    }
    const file = nodeFile(node) || "(unknown)";
    if (!standaloneByFile.has(file)) standaloneByFile.set(file, []);
    standaloneByFile.get(file)!.push(node);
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
        extractedFrom: resolveExtractedFrom(node, nodeById),
        crossRefs: findExternalRefs(
          node.id,
          new Set([node.id]),
          new Set(),
          edgesByFrom,
          nodeById,
        ),
        signals: computeNodeSignals(node, contextCallerCountByNode.get(node.id) ?? 0),
        lineDelta: computeLineDelta(node),
      }));
      const signals = aggregateSignals(
        steps,
        addedImportsByFile.get(file) ?? 0,
        steps.reduce(
          (sum, s) => sum + (contextCallerCountByNode.get(s.node.id) ?? 0),
          0,
        ),
      );
      return {
        file,
        shortFile: compactFileLabel(file),
        steps,
        signals,
      };
    });

  // Sort standalone file groups: files with signals first, then alphabetically
  standaloneGroups.sort(
    (a, b) => b.signals.length - a.signals.length || a.file.localeCompare(b.file),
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
  _clusterByNodeId: Map<string, string>,
  contextCallerCountByNode: Map<string, number>,
  addedImportsByFile: Map<string, number>,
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
    .sort((a, b) => (callInDegree.get(b.id) ?? 0) - (callInDegree.get(a.id) ?? 0))
    .map((node) => ({
      node,
      depth: 0,
      isSharedHub: true,
      hubCallerCount: callInDegree.get(node.id) ?? 0,
      extractedFrom: resolveExtractedFrom(node, nodeById),
      crossRefs: findExternalRefs(node.id, memberSet, sharedHubIds, edgesByFrom, nodeById),
      signals: computeNodeSignals(node, contextCallerCountByNode.get(node.id) ?? 0),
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
        const rel =
          e.change === "added"
            ? "new call"
            : e.change === "removed"
              ? "call removed"
              : "calls";
        children.get(e.from)!.push({ id: e.to, rel, change: e.change });
        inDegree.set(e.to, (inDegree.get(e.to) ?? 0) + 1);
      } else if (e.kind === "references_type") {
        const rel =
          e.change === "added"
            ? "new type ref"
            : e.change === "removed"
              ? "type ref removed"
              : "type ref";
        children.get(e.from)!.push({ id: e.to, rel, change: e.change });
        inDegree.set(e.to, (inDegree.get(e.to) ?? 0) + 1);
      } else if (e.kind === "member_of") {
        children.get(e.to)!.push({ id: e.from, rel: "method", change: e.change });
        inDegree.set(e.from, (inDegree.get(e.from) ?? 0) + 1);
      }
    }
  }

  // Also link extracted_from relationships inside the cluster
  for (const id of treeMemberIds) {
    const node = nodeById.get(id);
    const srcId = node?.related_ids?.extracted_from;
    if (srcId && treeMemberSet.has(srcId) && srcId !== id) {
      const existing = children.get(srcId)!.find((c) => c.id === id);
      if (existing) {
        existing.rel = "extracted";
      } else {
        children.get(srcId)!.push({ id, rel: "extracted" });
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
    const parentFile = nodeById.get(parentId)
      ? nodeFile(nodeById.get(parentId)!)
      : "";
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
      extractedFrom: resolveExtractedFrom(node, nodeById),
      crossRefs: findExternalRefs(id, memberSet, sharedHubIds, edgesByFrom, nodeById),
      signals: computeNodeSignals(node, contextCallerCountByNode.get(id) ?? 0),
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

  const addedImports = files.reduce(
    (sum, f) => sum + (addedImportsByFile.get(f) ?? 0),
    0,
  );
  const allSteps = [...sharedFoundations, ...steps];
  const signals = aggregateSignals(
    allSteps,
    addedImports,
    cluster.stats.impacted_unchanged_callers,
  );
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

function findExternalRefs(
  nodeId: string,
  memberSet: Set<string>,
  sharedHubIds: Set<string>,
  edgesByFrom: Map<string, EdgeDelta[]>,
  nodeById: Map<string, NodeDelta>,
): CrossRef[] {
  const outEdges = edgesByFrom.get(nodeId);
  if (!outEdges) return [];

  const refs: CrossRef[] = [];
  const seen = new Set<string>();

  for (const e of outEdges) {
    if (e.kind !== "calls" && e.kind !== "references_type") {
      continue;
    }
    const target = nodeById.get(e.to);
    if (!target || target.role !== "changed") continue;

    const rel =
      e.kind === "references_type"
        ? e.change === "added"
          ? "new type ref"
          : e.change === "removed"
            ? "type ref removed"
            : "type ref"
        : e.change === "added"
          ? "new call"
          : e.change === "removed"
            ? "call removed"
            : "calls";

    if (sharedHubIds.has(e.to) && !seen.has(e.to)) {
      seen.add(e.to);
      refs.push({
        targetId: e.to,
        name: target.qualified_name,
        relation: rel,
        scope: "shared",
        change: e.change,
      });
    } else if (!memberSet.has(e.to) && !seen.has(e.to)) {
      seen.add(e.to);
      refs.push({
        targetId: e.to,
        name: target.qualified_name,
        relation: rel,
        scope: "other_flow",
        change: e.change,
      });
    }
  }

  return refs;
}

export function resolveExtractedFrom(
  node: NodeDelta,
  nodeById?: Map<string, NodeDelta>,
): ExtractedFromRef | undefined {
  const targetId = node.related_ids?.extracted_from;
  if (!targetId || targetId === node.id) return undefined;
  const target = nodeById?.get(targetId);
  if (target) {
    return {
      targetId: target.id,
      name: target.qualified_name,
      inDelta: true,
    };
  }
  const stripped = stripPrefix(targetId);
  const sepIdx = stripped.indexOf(":");
  const fallbackName =
    sepIdx !== -1 ? stripped.slice(sepIdx + 1) || stripped : stripped;
  return {
    targetId,
    name: fallbackName,
    inDelta: false,
  };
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

export function computeNodeSignals(
  node: NodeDelta,
  unchangedCallerCount: number,
): ChangeSignal[] {
  const signals: ChangeSignal[] = [];

  if (
    node.ops.includes("visibility_changed") &&
    node.visibility === "public"
  ) {
    signals.push({
      kind: "visibility",
      label: "visibility widened",
      title: "Symbol visibility was widened to public",
    });
  }

  if (
    node.ops.includes("signature_changed") &&
    node.visibility === "public"
  ) {
    signals.push({
      kind: "contract",
      label: "public signature",
      title: "Public signature changed",
    });
  }

  const beforeLen = node.before_span
    ? node.before_span.end_line - node.before_span.start_line + 1
    : 0;
  const afterLen = node.after_span
    ? node.after_span.end_line - node.after_span.start_line + 1
    : 0;
  const netGrowth = afterLen - beforeLen;
  if (
    (node.kind === "function" || node.kind === "method") &&
    beforeLen > 0 &&
    netGrowth >= 40
  ) {
    signals.push({
      kind: "bloat",
      label: `+${netGrowth} lines`,
      title: `Function grew from ${beforeLen} to ${afterLen} lines`,
    });
  }

  if (unchangedCallerCount > 0) {
    signals.push({
      kind: "impact",
      label: `${unchangedCallerCount} ${unchangedCallerCount === 1 ? "caller" : "callers"}`,
      title: `${unchangedCallerCount} unchanged callers in the repository`,
    });
  }

  return signals;
}

function aggregateSignals(
  steps: FlowStep[],
  addedImports: number,
  unchangedCallers: number,
): ChangeSignal[] {
  const out: ChangeSignal[] = [];
  if (addedImports > 0) {
    out.push({
      kind: "coupling",
      label: `+${addedImports} ${addedImports === 1 ? "import" : "imports"}`,
      title: `${addedImports} new module import edge(s) in files touched by this cluster`,
    });
  }
  const visCount = steps.filter((s) =>
    s.signals.some((sig) => sig.kind === "visibility"),
  ).length;
  if (visCount > 0) {
    out.push({
      kind: "visibility",
      label:
        visCount === 1
          ? "visibility widened"
          : `${visCount} visibility widened`,
      title: "Symbol visibility widened to public",
    });
  }
  const sigCount = steps.filter((s) =>
    s.signals.some((sig) => sig.kind === "contract"),
  ).length;
  if (sigCount > 0) {
    out.push({
      kind: "contract",
      label:
        sigCount === 1
          ? "public signature"
          : `${sigCount} public signatures`,
      title: "Public signature changed",
    });
  }
  const bloatCount = steps.filter((s) =>
    s.signals.some((sig) => sig.kind === "bloat"),
  ).length;
  if (bloatCount > 0) {
    out.push({
      kind: "bloat",
      label:
        bloatCount === 1
          ? "function growth"
          : `${bloatCount} large functions`,
      title: "One or more functions grew by 40+ lines",
    });
  }
  if (unchangedCallers > 0) {
    out.push({
      kind: "impact",
      label: `${unchangedCallers} ${unchangedCallers === 1 ? "caller" : "callers"}`,
      title: `${unchangedCallers} unchanged repo callers impacted`,
    });
  }
  return out;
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
