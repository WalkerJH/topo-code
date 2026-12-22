import {
  type AggregateSignal,
  archetypeLabel,
  type EdgeChange,
  type EdgeDelta,
  type EdgeKind,
  type FileDiff,
  type Group,
  type RelatedSymbol,
  type SymbolDelta,
  type SymbolSignal,
  type SystemDelta,
  symbolExtractedFrom,
  symbolFile,
  symbolUnchangedCallerCount,
} from "../../types";

export type ReviewSectionKind = "shared" | "ungrouped" | "cosmetic";

export type Selection =
  | { type: "symbol"; id: string }
  | { type: "group"; id: string }
  | { type: "section"; section: ReviewSectionKind }
  | { type: "file_section"; file: string }
  | { type: "file"; file: string }
  | null;

export type GroupStageItem =
  | { kind: "shared"; key: string; label: string }
  | { kind: "group"; key: string; label: string; group: GroupSectionData }
  | { kind: "ungrouped"; key: string; label: string }
  | { kind: "cosmetic"; key: string; label: string }
  | { kind: "file"; key: string; label: string; file: FileDiff };

export type FileStageItem =
  | {
      kind: "semantic_file";
      key: string;
      label: string;
      file: string;
      pkg: string;
      fileGroup: FileLayoutGroup;
    }
  | {
      kind: "raw_file";
      key: string;
      label: string;
      file: string;
      raw: FileDiff;
    };

export interface ChangeSignal {
  kind: "coupling" | "visibility" | "contract" | "bloat" | "impact";
  label: string;
  title?: string;
}

export interface GroupCrossRef {
  targetId: string;
  name: string;
  relation: string;
  scope: "shared" | "other_group";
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

export interface GroupSymbol {
  symbol: SymbolDelta;
  depth: number;
  relation?: string;
  edgeChange?: EdgeDelta["change"];
  isSharedHub?: boolean;
  hubCallerCount?: number;
  extractedFrom?: RelatedSymbol;
  crossRefs: GroupCrossRef[];
  signals: ChangeSignal[];
  lineDelta: { added: number; removed: number };
}

export interface GroupSectionData {
  group: Group;
  files: string[];
  fileSummary: string;
  sharedSymbols: GroupSymbol[];
  symbols: GroupSymbol[];
  signals: ChangeSignal[];
  lineDelta: { added: number; removed: number };
}

export interface FileLayoutGroup {
  file: string;
  shortFile: string;
  pkg: string;
  allCreated: boolean;
  symbols: GroupSymbol[];
  signals: ChangeSignal[];
  lineDelta: { added: number; removed: number };
}

export interface PackageLayoutGroup {
  name: string;
  files: FileLayoutGroup[];
}

export interface GroupDocument {
  groups: GroupSectionData[];
  sharedSymbols: GroupSymbol[];
  ungroupedSymbols: GroupSymbol[];
  cosmeticSymbols: SymbolDelta[];
  files: FileDiff[];
  symbolById: Map<string, SymbolDelta>;
  groupIdBySymbolId: Map<string, string>;
  contextCallerCountBySymbol: Map<string, number>;
  totalChangedSymbols: number;
  totalFiles: number;
  totalLineDelta: { added: number; removed: number };
}

const MAX_VISUAL_DEPTH = 3;

const groupDocumentCache = new WeakMap<SystemDelta, GroupDocument>();
const fileLayoutCache = new WeakMap<
  SystemDelta,
  {
    packages: PackageLayoutGroup[];
    contextCallerCountBySymbol: Map<string, number>;
    totalChangedSymbols: number;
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
  for (const summary of delta.file_summaries ?? []) {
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

export function symbolAnchorId(nodeId: string): string {
  return `topo-code-symbol-${encodeURIComponent(nodeId)}`;
}

export function groupAnchorId(groupId: string): string {
  return `topo-code-group-${encodeURIComponent(groupId)}`;
}

export function fileDiffAnchorId(file: string): string {
  return `topo-code-file-diff-${encodeURIComponent(file)}`;
}

export function fileSectionAnchorId(file: string): string {
  return `topo-code-file-${encodeURIComponent(file)}`;
}

export interface SymbolTreeNode {
  symbol: GroupSymbol;
  stickyDepth: number;
  children: SymbolTreeNode[];
}

/**
 * Restructures a flat DFS-ordered sequence of symbols into a forest based on
 * `symbol.depth`. Because `buildGroupSectionData` already clamps `symbol.depth` to
 * `MAX_VISUAL_DEPTH`, symbols deeper than `MAX_VISUAL_DEPTH` share the same
 * `depth` and naturally become siblings instead of nesting further.
 */
export function nestSymbolsByDepth(symbols: GroupSymbol[]): SymbolTreeNode[] {
  const roots: SymbolTreeNode[] = [];
  const stack: SymbolTreeNode[] = [];

  for (const symbol of symbols) {
    while (
      stack.length > 0 &&
      stack[stack.length - 1].symbol.depth >= symbol.depth
    ) {
      stack.pop();
    }

    const parent = stack[stack.length - 1];
    const treeNode: SymbolTreeNode = {
      symbol,
      stickyDepth: parent
        ? Math.min(parent.stickyDepth + 1, MAX_VISUAL_DEPTH)
        : 0,
      children: [],
    };

    if (parent) {
      parent.children.push(treeNode);
    } else {
      roots.push(treeNode);
    }
    stack.push(treeNode);
  }

  return roots;
}

export function buildFileLayout(delta: SystemDelta): {
  packages: PackageLayoutGroup[];
  contextCallerCountBySymbol: Map<string, number>;
  totalChangedSymbols: number;
  totalFiles: number;
  totalLineDelta: { added: number; removed: number };
} {
  const cached = fileLayoutCache.get(delta);
  if (cached) return cached;

  const doc = buildGroupDocument(delta);
  const fileSignals = getFileSignals(delta);

  const pkgMap = new Map<string, Map<string, SymbolDelta[]>>();
  for (const n of delta.symbols) {
    if (n.role !== "changed") continue;
    const file = symbolFile(n) || "(unknown)";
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

  const packages: PackageLayoutGroup[] = Array.from(pkgMap.entries())
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([name, fileMap]) => ({
      name,
      files: Array.from(fileMap.entries())
        .sort(([a], [b]) => a.localeCompare(b))
        .map(([file, fileNodes]) => {
          const sortedSymbols = [...fileNodes].sort((a, b) => {
            const lineA = (a.after_span ?? a.before_span)?.start_line ?? 0;
            const lineB = (b.after_span ?? b.before_span)?.start_line ?? 0;
            return (
              lineA - lineB || a.qualified_name.localeCompare(b.qualified_name)
            );
          });
          const fileMemberSet = new Set(sortedSymbols.map((n) => n.id));
          const symbols: GroupSymbol[] = sortedSymbols.map((symbol) => ({
            symbol,
            depth: 0,
            extractedFrom: symbolExtractedFrom(symbol),
            crossRefs: visibleCrossRefs(symbol, fileMemberSet, new Set()),
            signals: displaySymbolSignals(symbol.signals),
            lineDelta: computeLineDelta(symbol),
          }));
          const allCreated =
            symbols.length > 0 &&
            symbols.every(
              (s) => s.symbol.ops.length === 1 && s.symbol.ops[0] === "created",
            );
          const lineDelta = symbols.reduce(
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
            symbols,
            signals,
            lineDelta,
          };
        }),
    }));

  const result = {
    packages,
    contextCallerCountBySymbol: doc.contextCallerCountBySymbol,
    totalChangedSymbols: doc.totalChangedSymbols,
    totalFiles: doc.totalFiles,
    totalLineDelta: doc.totalLineDelta,
  };
  fileLayoutCache.set(delta, result);
  return result;
}

export function buildGroupDocument(delta: SystemDelta): GroupDocument {
  const cached = groupDocumentCache.get(delta);
  if (cached) return cached;

  const edgesByFrom = getEdgesByFrom(delta);
  const symbolById = new Map<string, SymbolDelta>(
    delta.symbols.map((n) => [n.id, n]),
  );

  // Unchanged-caller counts are shared node facts computed once in Rust.
  const contextCallerCountBySymbol = new Map<string, number>();
  for (const symbol of delta.symbols) {
    const count = symbolUnchangedCallerCount(symbol);
    if (count > 0) contextCallerCountBySymbol.set(symbol.id, count);
  }

  const substantiveGroups = delta.groups.filter(
    (c) => c.category === "boundary" || c.category === "logic",
  );
  const connectedGroups = substantiveGroups.filter(
    (c) => c.symbol_ids.length >= 2,
  );
  const singleSymbolGroups = substantiveGroups.filter(
    (c) => c.symbol_ids.length === 1,
  );

  // Build connected groups in the canonical group order from the shared delta.
  const groups: GroupSectionData[] = connectedGroups.map((group) =>
    buildGroupSectionData(group, symbolById, edgesByFrom),
  );
  const groupIdBySymbolId = new Map<string, string>();
  for (const group of connectedGroups) {
    for (const id of group.symbol_ids) groupIdBySymbolId.set(id, group.id);
  }

  // Split single-symbol substantive groups into:
  // 1) Cross-group shared hubs (referenced by 2+ changed symbols in other groups)
  // 2) Truly ungrouped changes
  const incomingChangedCount = new Map<string, number>();
  for (const e of delta.edges) {
    if (
      (e.kind === "calls" || e.kind === "references_type") &&
      e.from !== e.to
    ) {
      const fromNode = symbolById.get(e.from);
      if (fromNode?.role === "changed") {
        incomingChangedCount.set(
          e.to,
          (incomingChangedCount.get(e.to) ?? 0) + 1,
        );
      }
    }
  }

  const sharedSymbols: GroupSymbol[] = [];
  const ungroupedSymbols: GroupSymbol[] = [];
  for (const c of singleSymbolGroups) {
    const symbol = symbolById.get(c.symbol_ids[0]);
    if (!symbol) continue;
    const callers = incomingChangedCount.get(symbol.id) ?? 0;
    if (callers >= 2) {
      sharedSymbols.push({
        symbol,
        depth: 0,
        isSharedHub: true,
        hubCallerCount: callers,
        extractedFrom: symbolExtractedFrom(symbol),
        crossRefs: visibleCrossRefs(symbol, new Set([symbol.id]), new Set()),
        signals: displaySymbolSignals(symbol.signals),
        lineDelta: computeLineDelta(symbol),
      });
      continue;
    }
    ungroupedSymbols.push({
      symbol,
      depth: 0,
      extractedFrom: symbolExtractedFrom(symbol),
      crossRefs: visibleCrossRefs(symbol, new Set([symbol.id]), new Set()),
      signals: displaySymbolSignals(symbol.signals),
      lineDelta: computeLineDelta(symbol),
    });
  }

  sharedSymbols.sort(
    (a, b) =>
      (b.hubCallerCount ?? 0) - (a.hubCallerCount ?? 0) ||
      a.symbol.qualified_name.localeCompare(b.symbol.qualified_name),
  );

  // Sort ungrouped symbols: symbols with signals first, then by file and line
  ungroupedSymbols.sort((a, b) => {
    const sigDiff = b.signals.length - a.signals.length;
    if (sigDiff !== 0) return sigDiff;
    const fileA = symbolFile(a.symbol) || "(unknown)";
    const fileB = symbolFile(b.symbol) || "(unknown)";
    const fileDiff = fileA.localeCompare(fileB);
    if (fileDiff !== 0) return fileDiff;
    const lineA =
      (a.symbol.after_span ?? a.symbol.before_span)?.start_line ?? 0;
    const lineB =
      (b.symbol.after_span ?? b.symbol.before_span)?.start_line ?? 0;
    return (
      lineA - lineB ||
      a.symbol.qualified_name.localeCompare(b.symbol.qualified_name)
    );
  });

  const cosmeticSymbols: SymbolDelta[] = delta.groups
    .filter((c) => c.category === "cosmetic")
    .flatMap((c) =>
      c.symbol_ids
        .map((nid) => symbolById.get(nid))
        .filter((n): n is SymbolDelta => Boolean(n)),
    );

  const changedSymbols = delta.symbols.filter((n) => n.role === "changed");
  const allFiles = new Set<string>();
  for (const n of changedSymbols) {
    const f = symbolFile(n);
    if (f) allFiles.add(f);
  }
  for (const u of delta.files) {
    allFiles.add(u.file);
  }

  const result: GroupDocument = {
    groups,
    sharedSymbols,
    ungroupedSymbols,
    cosmeticSymbols,
    files: delta.files,
    symbolById,
    groupIdBySymbolId,
    contextCallerCountBySymbol,
    totalChangedSymbols: changedSymbols.length,
    totalFiles: allFiles.size,
    totalLineDelta: sumLineDeltas([
      ...changedSymbols.map((n) => computeLineDelta(n)),
      ...delta.files.map((u) => ({
        added: u.added_lines,
        removed: u.removed_lines,
      })),
    ]),
  };
  groupDocumentCache.set(delta, result);
  return result;
}

function buildGroupSectionData(
  group: Group,
  symbolById: Map<string, SymbolDelta>,
  edgesByFrom: Map<string, EdgeDelta[]>,
): GroupSectionData {
  const memberSet = new Set(group.symbol_ids);

  // Count intra-group call in-degree to detect shared hubs (diamond fan-in)
  const callInDegree = new Map<string, number>();
  for (const id of group.symbol_ids) callInDegree.set(id, 0);

  for (const id of group.symbol_ids) {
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

  // In groups with >= 4 symbols, lift symbols called by >= 3 siblings into sharedSymbols
  const sharedHubIds = new Set<string>();
  if (group.symbol_ids.length >= 4) {
    for (const [id, deg] of callInDegree.entries()) {
      if (deg >= 3) {
        sharedHubIds.add(id);
      }
    }
  }

  const sharedSymbols: GroupSymbol[] = Array.from(sharedHubIds)
    .map((id) => symbolById.get(id))
    .filter((n): n is SymbolDelta => Boolean(n))
    .sort(
      (a, b) => (callInDegree.get(b.id) ?? 0) - (callInDegree.get(a.id) ?? 0),
    )
    .map((symbol) => ({
      symbol,
      depth: 0,
      isSharedHub: true,
      hubCallerCount: callInDegree.get(symbol.id) ?? 0,
      extractedFrom: symbolExtractedFrom(symbol),
      crossRefs: visibleCrossRefs(symbol, memberSet, sharedHubIds),
      signals: displaySymbolSignals(symbol.signals),
      lineDelta: computeLineDelta(symbol),
    }));

  // Build call/membership tree over non-hub members
  const treeMemberIds = group.symbol_ids.filter((id) => !sharedHubIds.has(id));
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

  // Also link extracted_from relationships inside the group
  for (const id of treeMemberIds) {
    const symbol = symbolById.get(id);
    const srcId = symbol ? symbolExtractedFrom(symbol)?.id : undefined;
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
      const na = symbolById.get(a);
      const nb = symbolById.get(b);
      const pubA = na?.visibility === "public" ? 1 : 0;
      const pubB = nb?.visibility === "public" ? 1 : 0;
      return (
        pubB - pubA ||
        (children.get(b)?.length ?? 0) - (children.get(a)?.length ?? 0)
      );
    });

  // Bias DFS child ordering toward same-file children first (then grouped by target file)
  // to reduce file jumping while reading through a group.
  for (const [parentId, list] of children.entries()) {
    const parentNode = symbolById.get(parentId);
    const parentFile = parentNode ? symbolFile(parentNode) : "";
    list.sort((a, b) => {
      const na = symbolById.get(a.id);
      const nb = symbolById.get(b.id);
      const fa = na ? symbolFile(na) : "";
      const fb = nb ? symbolFile(nb) : "";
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
  const symbols: GroupSymbol[] = [];

  const dfs = (
    id: string,
    depth: number,
    relation?: string,
    edgeChange?: EdgeDelta["change"],
  ) => {
    if (visited.has(id)) return;
    const symbol = symbolById.get(id);
    if (!symbol) return;
    visited.add(id);
    symbols.push({
      symbol,
      depth: Math.min(depth, MAX_VISUAL_DEPTH),
      relation,
      edgeChange,
      extractedFrom: symbolExtractedFrom(symbol),
      crossRefs: visibleCrossRefs(symbol, memberSet, sharedHubIds),
      signals: displaySymbolSignals(symbol.signals),
      lineDelta: computeLineDelta(symbol),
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
  for (const nid of group.symbol_ids) {
    const n = symbolById.get(nid);
    const f = n ? symbolFile(n) : "";
    if (f) fileCounts.set(f, (fileCounts.get(f) ?? 0) + 1);
  }
  const files = Array.from(fileCounts.entries())
    .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
    .map(([f]) => f);

  const fileSummary = formatFileSummary(files);

  const allSymbols = [...sharedSymbols, ...symbols];
  const signals = displayAggregateSignals(group.signals);
  const lineDelta = sumLineDeltas(allSymbols.map((s) => s.lineDelta));

  return {
    group,
    files,
    fileSummary,
    sharedSymbols,
    symbols,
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
  symbol: SymbolDelta,
  memberSet: Set<string>,
  sharedHubIds: Set<string>,
): GroupCrossRef[] {
  const refs: GroupCrossRef[] = [];
  const seen = new Set<string>();
  for (const ref of symbol.cross_refs ?? []) {
    if (ref.target_id === symbol.id || seen.has(ref.target_id)) continue;
    let scope: "shared" | "other_group" | null = null;
    if (sharedHubIds.has(ref.target_id)) {
      scope = "shared";
    } else if (!memberSet.has(ref.target_id)) {
      scope = "other_group";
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

export function computeLineDelta(symbol: SymbolDelta): LineDelta {
  if (!symbol.text_diff) {
    const beforeLines = symbol.before_span
      ? symbol.before_span.end_line - symbol.before_span.start_line + 1
      : 0;
    const afterLines = symbol.after_span
      ? symbol.after_span.end_line - symbol.after_span.start_line + 1
      : 0;
    return {
      added: Math.max(0, afterLines - beforeLines),
      removed: Math.max(0, beforeLines - afterLines),
    };
  }
  let added = 0;
  let removed = 0;
  for (const line of symbol.text_diff.split("\n")) {
    if (line.startsWith("+") && !line.startsWith("+++")) added++;
    else if (line.startsWith("-") && !line.startsWith("---")) removed++;
  }
  return { added, removed };
}

function formatSymbolSignal(signal: SymbolSignal): ChangeSignal {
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

function displaySymbolSignals(signals?: SymbolSignal[]): ChangeSignal[] {
  return (signals ?? []).map(formatSymbolSignal);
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

export function splitGroupTitle(title: string): {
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

export function splitFileLabel(label: string): {
  dir: string;
  basename: string;
} {
  const lastSlash = label.lastIndexOf("/");
  if (lastSlash < 0) return { dir: "", basename: label };
  return {
    dir: label.slice(0, lastSlash + 1),
    basename: label.slice(lastSlash + 1),
  };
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

export function buildGroupStageItems(doc: GroupDocument): GroupStageItem[] {
  const items: GroupStageItem[] = [];
  if (doc.sharedSymbols.length > 0) {
    items.push({
      kind: "shared",
      key: "section:shared",
      label: "Shared Across Groups",
    });
  }
  for (const group of doc.groups) {
    items.push({
      kind: "group",
      key: `group:${group.group.id}`,
      label: group.group.scope || archetypeLabel(group.group.archetype),
      group,
    });
  }
  if (doc.ungroupedSymbols.length > 0) {
    items.push({
      kind: "ungrouped",
      key: "section:ungrouped",
      label: "Ungrouped",
    });
  }
  if (doc.cosmeticSymbols.length > 0) {
    items.push({
      kind: "cosmetic",
      key: "section:cosmetic",
      label: "Cosmetic",
    });
  }
  for (const file of doc.files) {
    items.push({
      kind: "file",
      key: `file:${file.file}:${file.reason}`,
      label: compactFileLabel(file.file),
      file,
    });
  }
  return items;
}

export function resolveGroupStageIndex(
  items: GroupStageItem[],
  doc: GroupDocument,
  selection: Selection,
): number {
  if (items.length === 0) return -1;
  if (!selection) return 0;

  let idx = -1;
  if (selection.type === "group") {
    idx = items.findIndex(
      (item) => item.kind === "group" && item.group.group.id === selection.id,
    );
  } else if (selection.type === "section") {
    idx = items.findIndex((item) => item.kind === selection.section);
  } else if (selection.type === "file") {
    idx = items.findIndex(
      (item) => item.kind === "file" && item.file.file === selection.file,
    );
  } else if (selection.type === "file_section") {
    idx = items.findIndex(
      (item) =>
        item.kind === "group" && item.group.files.includes(selection.file),
    );
    if (idx < 0) {
      if (
        doc.sharedSymbols.some((s) => symbolFile(s.symbol) === selection.file)
      ) {
        idx = items.findIndex((item) => item.kind === "shared");
      } else if (
        doc.ungroupedSymbols.some(
          (s) => symbolFile(s.symbol) === selection.file,
        )
      ) {
        idx = items.findIndex((item) => item.kind === "ungrouped");
      } else if (
        doc.cosmeticSymbols.some((s) => symbolFile(s) === selection.file)
      ) {
        idx = items.findIndex((item) => item.kind === "cosmetic");
      }
    }
  } else if (selection.type === "symbol") {
    const groupId = doc.groupIdBySymbolId.get(selection.id);
    if (groupId) {
      idx = items.findIndex(
        (item) => item.kind === "group" && item.group.group.id === groupId,
      );
    } else if (doc.sharedSymbols.some((s) => s.symbol.id === selection.id)) {
      idx = items.findIndex((item) => item.kind === "shared");
    } else if (doc.ungroupedSymbols.some((s) => s.symbol.id === selection.id)) {
      idx = items.findIndex((item) => item.kind === "ungrouped");
    } else if (doc.cosmeticSymbols.some((s) => s.id === selection.id)) {
      idx = items.findIndex((item) => item.kind === "cosmetic");
    }
  }

  return Math.max(idx, 0);
}

export function selectionForGroupStageItem(
  item: GroupStageItem,
): Exclude<Selection, null> {
  switch (item.kind) {
    case "shared":
    case "ungrouped":
    case "cosmetic":
      return { type: "section", section: item.kind };
    case "group":
      return { type: "group", id: item.group.group.id };
    case "file":
      return { type: "file", file: item.file.file };
  }
}

export function buildFileStageItems(
  fileDoc: ReturnType<typeof buildFileLayout>,
  rawFiles: FileDiff[],
): FileStageItem[] {
  const items: FileStageItem[] = [];
  for (const pkg of fileDoc.packages) {
    for (const fileGroup of pkg.files) {
      items.push({
        kind: "semantic_file",
        key: `semantic:${fileGroup.file}`,
        label: fileGroup.shortFile,
        file: fileGroup.file,
        pkg: pkg.name,
        fileGroup,
      });
    }
  }
  for (const raw of rawFiles) {
    items.push({
      kind: "raw_file",
      key: `raw:${raw.file}:${raw.reason}`,
      label: compactFileLabel(raw.file),
      file: raw.file,
      raw,
    });
  }
  return items;
}

export function resolveFileStageIndex(
  items: FileStageItem[],
  delta: SystemDelta,
  selection: Selection,
): number {
  if (items.length === 0) return -1;
  if (!selection) return 0;

  let idx = -1;
  if (selection.type === "file_section") {
    idx = items.findIndex(
      (item) => item.kind === "semantic_file" && item.file === selection.file,
    );
    if (idx < 0) {
      idx = items.findIndex((item) => item.file === selection.file);
    }
  } else if (selection.type === "file") {
    idx = items.findIndex(
      (item) => item.kind === "raw_file" && item.file === selection.file,
    );
    if (idx < 0) {
      idx = items.findIndex((item) => item.file === selection.file);
    }
  } else if (selection.type === "symbol") {
    const sym = delta.symbols.find((s) => s.id === selection.id);
    const file = sym ? symbolFile(sym) : "";
    if (file) {
      idx = items.findIndex(
        (item) => item.kind === "semantic_file" && item.file === file,
      );
      if (idx < 0) {
        idx = items.findIndex((item) => item.file === file);
      }
    }
  } else if (selection.type === "group") {
    const doc = buildGroupDocument(delta);
    const group = doc.groups.find((g) => g.group.id === selection.id);
    const firstFile = group?.files[0];
    if (firstFile) {
      idx = items.findIndex((item) => item.file === firstFile);
    }
  }

  return Math.max(idx, 0);
}

export function selectionForFileStageItem(
  item: FileStageItem,
): Exclude<Selection, null> {
  if (item.kind === "semantic_file") {
    return { type: "file_section", file: item.file };
  }
  return { type: "file", file: item.file };
}
