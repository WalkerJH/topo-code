import type {
  Cluster,
  ClusterArchetype,
  EdgeChange,
  EdgeKind,
  NodeDelta,
  Resolution,
  SourceSpan,
} from "./generated/change-model";

export type {
  Cluster,
  ClusterArchetype,
  ClusterCategory,
  ClusterStats,
  EdgeChange,
  EdgeDelta,
  EdgeKind,
  EditOp,
  Fidelity,
  NodeDelta,
  NodeKind,
  NodeRole,
  RawFileDiff,
  RecommendedView,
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
      return "New Feature";
    case "removal":
      return "Removal";
    case "refactor":
      return "Refactor";
    case "wiring":
      return "Cross-Module Wiring";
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

export function nodeFile(node: NodeDelta): string {
  return node.after_span?.file ?? node.before_span?.file ?? "";
}
