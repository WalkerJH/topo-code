// This file is auto-generated from Rust change-model types by `npm run contract:gen`.
// Do not edit it by hand; run `npm run contract:gen` after changing the Rust model.
//
// Contract conventions:
// - Optional fields use `field?: T` and are omitted (not sent as `null`) when absent on the wire.
// - String enums are represented as string literal unions.
// - Serde internally tagged enums are represented as discriminated unions on the tag field.

export interface SystemDelta {
  base_ref: string;
  clusters: Cluster[];
  edges: EdgeDelta[];
  fidelity: Record<string, Fidelity>;
  head_ref: string;
  nodes: NodeDelta[];
  unmapped_hunks: RawFileDiff[];
}

export interface Cluster {
  archetype: ClusterArchetype;
  category: ClusterCategory;
  id: string;
  node_ids: string[];
  scope: string;
  stats: ClusterStats;
  summary?: string;
}

export type ClusterArchetype = "api_change" | "new_feature" | "removal" | "refactor" | "wiring" | "tests" | "logic_update" | "mechanical";

export type ClusterCategory = "boundary" | "logic" | "mechanical" | "unmapped";

export interface ClusterStats {
  added_cross_module_edges: number;
  boundary_changes: number;
  changed_nodes: number;
  impacted_unchanged_callers: number;
}

export type EdgeChange = "added" | "removed" | "unchanged_impacted";

export interface EdgeDelta {
  change: EdgeChange;
  from: string;
  kind: EdgeKind;
  resolution: Resolution;
  to: string;
}

export type EdgeKind = "imports" | "calls" | "references_type" | "implements" | "member_of" | "reads_writes";

export type EditOp = "created" | "deleted" | "moved" | "renamed" | "extracted_from" | "inlined_into" | "signature_changed" | "visibility_changed" | "wrapped" | "unwrapped" | "body_edited" | "body_rewritten" | "cosmetic_only";

export type Fidelity = "syntax" | "semantic";

export interface NodeDelta {
  after_span?: SourceSpan;
  before_span?: SourceSpan;
  fragmentation?: number;
  handle: string;
  id: string;
  kind: NodeKind;
  name: string;
  ops: EditOp[];
  preservation_ratio?: number;
  qualified_name: string;
  recommended_view: RecommendedView;
  related_ids?: Record<string, string>;
  role: NodeRole;
  structural_hunks?: StructuralHunk[];
  subkind?: string;
  text_diff?: string;
  visibility: Visibility;
}

export type NodeKind = "module" | "type" | "class" | "function" | "method" | "variable" | "macro" | "file";

export type NodeRole = "changed" | "context";

export interface RawFileDiff {
  added_lines: number;
  file: string;
  reason: string;
  removed_lines: number;
  unified_diff: string;
}

export type RecommendedView = "structural" | "text_diff" | "replacement" | "collapsed";

export type Resolution = "exact" | "approximate" | "dynamic_possible";

export interface SourceSpan {
  end_byte: number;
  end_line: number;
  file: string;
  start_byte: number;
  start_line: number;
}

export type StructuralHunk =
  | {
      after_lines: [number, number];
      before_lines: [number, number];
      line_count: number;
      op: "unchanged_block";
    }
  | {
      op: "wrapper";
      outer_lines: [number, number];
      preserved_after_lines: [number, number];
      preserved_before_lines: [number, number];
      preserved_line_count: number;
      wrapper_kind: string;
    }
  | {
      op: "unwrapper";
      preserved_after_lines: [number, number];
      preserved_before_lines: [number, number];
      preserved_line_count: number;
      removed_wrapper_kind: string;
    }
  | {
      after_lines: [number, number];
      op: "inserted";
      snippet: string;
    }
  | {
      before_lines: [number, number];
      op: "deleted";
      snippet: string;
    }
  | {
      after_lines: [number, number];
      before_lines: [number, number];
      context_diff?: string;
      diff: string;
      node_kind: string;
      op: "literal_diff";
    };

export type Visibility = "public" | "internal" | "private";
