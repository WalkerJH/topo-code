import type {
  Cluster,
  ClusterArchetype,
  Diagnostic,
  DiagnosticSeverity,
  EdgeChange,
  EdgeKind,
  NodeDelta,
  RelatedSymbol,
  Resolution,
  SourceSpan,
} from "./generated/change-model";

export type {
  AggregateSignal,
  Cluster,
  ClusterArchetype,
  ClusterCategory,
  ClusterStats,
  CrossRef,
  Diagnostic,
  DiagnosticSeverity,
  EdgeChange,
  EdgeDelta,
  EdgeKind,
  EditOp,
  Fidelity,
  FileSummary,
  NodeDelta,
  NodeKind,
  NodeRole,
  NodeSignal,
  RawFileDiff,
  RecommendedView,
  RelatedKind,
  RelatedSymbol,
  Resolution,
  SourceSpan,
  StructuralHunk,
  SystemDelta,
  Visibility,
} from "./generated/change-model";

export interface ClusterSummaryState {
  text?: string;
  loading?: boolean;
}

export function archetypeLabel(archetype?: ClusterArchetype): string {
  switch (archetype) {
    case "api_change":
      return "API Change";
    case "new_feature":
      return "New Code";
    case "removal":
      return "Removal";
    case "refactor":
      return "Restructure";
    case "wiring":
      return "Shared";
    case "tests":
      return "Tests";
    case "logic_update":
      return "Logic Update";
    case "mechanical":
      return "Mechanical";
    default:
      return "Change";
  }
}

export function clusterTitle(cluster: Pick<Cluster, "archetype" | "scope">): string {
  const label = archetypeLabel(cluster.archetype);
  return cluster.scope ? `${label} · ${cluster.scope}` : label;
}

export interface NeighborEntry {
  direction: "caller" | "callee";
  edge_kind: EdgeKind;
  edge_change: EdgeChange;
  resolution: Resolution;
  handle: string;
  id: string;
  qualified_name: string;
  file: string;
  span?: SourceSpan;
  snippet?: string;
}

export interface NeighborhoodResponse {
  target_handle: string;
  target_id: string;
  neighbors: NeighborEntry[];
  target?: NodeDelta;
}

export interface SemanticRange {
  start_line: number;
  start_character: number;
  end_line: number;
  end_character: number;
}

export interface SemanticLocation {
  file: string;
  range: SemanticRange;
  symbol: string;
  display_name?: string | null;
  canonical_id?: string | null;
  line: number;
  column: number;
}

export function nodeFile(node: NodeDelta): string {
  return node.after_span?.file ?? node.before_span?.file ?? "";
}

export function nodeExtractedFrom(node: NodeDelta): RelatedSymbol | undefined {
  return node.related_symbols?.find((rel) => rel.kind === "extracted_from");
}

export function nodeUnchangedCallerCount(node: NodeDelta): number {
  const signal = node.signals?.find(
    (sig) => sig.kind === "unchanged_caller_impact",
  );
  return signal && "count" in signal ? signal.count : 0;
}
