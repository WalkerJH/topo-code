export type Fidelity = "syntax" | "semantic";

export type NodeKind =
  | "module"
  | "type"
  | "class"
  | "function"
  | "method"
  | "variable"
  | "macro"
  | "file";

export type Visibility = "public" | "internal" | "private";
export type NodeRole = "changed" | "context";

export type EditOp =
  | "created"
  | "deleted"
  | "moved"
  | "renamed"
  | "extracted_from"
  | "inlined_into"
  | "signature_changed"
  | "visibility_changed"
  | "wrapped"
  | "unwrapped"
  | "body_edited"
  | "body_rewritten"
  | "cosmetic_only";

export type RecommendedView = "structural" | "text_diff" | "replacement" | "collapsed";

export interface SourceSpan {
  file: string;
  start_line: number;
  end_line: number;
  start_byte: number;
  end_byte: number;
}

export type StructuralHunk =
  | {
      op: "unchanged_block";
      before_lines: [number, number];
      after_lines: [number, number];
      line_count: number;
    }
  | {
      op: "wrapper";
      wrapper_kind: string;
      outer_lines: [number, number];
      preserved_before_lines: [number, number];
      preserved_after_lines: [number, number];
      preserved_line_count: number;
    }
  | {
      op: "unwrapper";
      removed_wrapper_kind: string;
      preserved_before_lines: [number, number];
      preserved_after_lines: [number, number];
      preserved_line_count: number;
    }
  | {
      op: "inserted";
      after_lines: [number, number];
      snippet: string;
    }
  | {
      op: "deleted";
      before_lines: [number, number];
      snippet: string;
    }
  | {
      op: "literal_diff";
      node_kind: string;
      before_lines: [number, number];
      after_lines: [number, number];
      diff: string;
      context_diff?: string;
    };

export interface NodeDelta {
  handle: string;
  id: string;
  kind: NodeKind;
  subkind?: string;
  name: string;
  qualified_name: string;
  visibility: Visibility;
  role: NodeRole;
  ops: EditOp[];
  related_ids?: Record<string, string>;
  preservation_ratio?: number;
  fragmentation?: number;
  recommended_view: RecommendedView;
  before_span?: SourceSpan;
  after_span?: SourceSpan;
  structural_hunks?: StructuralHunk[];
  text_diff?: string;
  before_content_hash?: string;
  after_content_hash?: string;
}

export type EdgeKind =
  | "imports"
  | "calls"
  | "references_type"
  | "implements"
  | "member_of"
  | "reads_writes";

export type EdgeChange = "added" | "removed" | "unchanged_impacted";
export type Resolution = "exact" | "approximate" | "dynamic_possible";

export interface EdgeDelta {
  from: string;
  to: string;
  kind: EdgeKind;
  change: EdgeChange;
  resolution: Resolution;
}

export type ClusterCategory = "boundary" | "logic" | "mechanical" | "unmapped";

export type ClusterArchetype =
  | "api_change"
  | "new_feature"
  | "removal"
  | "refactor"
  | "wiring"
  | "tests"
  | "logic_update"
  | "mechanical";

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

export interface ClusterStats {
  changed_nodes: number;
  boundary_changes: number;
  impacted_unchanged_callers: number;
  added_cross_module_edges: number;
}

export interface Cluster {
  id: string;
  title: string;
  archetype: ClusterArchetype;
  scope: string;
  summary?: string;
  category: ClusterCategory;
  node_ids: string[];
  stats: ClusterStats;
}

export interface RawFileDiff {
  file: string;
  reason: string;
  added_lines: number;
  removed_lines: number;
  unified_diff: string;
}

export interface SystemDelta {
  version: string;
  base_ref: string;
  head_ref: string;
  fidelity: Record<string, Fidelity>;
  nodes: NodeDelta[];
  edges: EdgeDelta[];
  clusters: Cluster[];
  unmapped_hunks: RawFileDiff[];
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
