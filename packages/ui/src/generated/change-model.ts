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
  diagnostics?: Diagnostic[];
  edges: EdgeDelta[];
  fidelity: Record<string, Fidelity>;
  files: FileSummary[];
  head_ref: string;
  nodes: NodeDelta[];
  unmapped_hunks: RawFileDiff[];
}

export type AggregateSignal =
  | {
      count: number;
      kind: "added_imports";
    }
  | {
      count: number;
      kind: "visibility_widened";
    }
  | {
      count: number;
      kind: "public_signature_changed";
    }
  | {
      count: number;
      kind: "function_growth";
    }
  | {
      count: number;
      kind: "unchanged_caller_impact";
    };

export interface Cluster {
  archetype: ClusterArchetype;
  category: ClusterCategory;
  id: string;
  node_ids: string[];
  scope: string;
  signals?: AggregateSignal[];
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

export interface CrossRef {
  change: EdgeChange;
  edge_kind: EdgeKind;
  resolution: Resolution;
  target_cluster_id?: string;
  target_handle?: string;
  target_id: string;
  target_name: string;
}

export interface Diagnostic {
  code?: string;
  end_column: number;
  end_line: number;
  file: string;
  message: string;
  severity: DiagnosticSeverity;
  source?: string;
  start_column: number;
  start_line: number;
}

export type DiagnosticSeverity = "error" | "warning" | "information" | "hint";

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

export interface FileSummary {
  file: string;
  signals?: AggregateSignal[];
}

export interface NodeDelta {
  after_span?: SourceSpan;
  before_span?: SourceSpan;
  cross_refs?: CrossRef[];
  fragmentation?: number;
  handle: string;
  id: string;
  kind: NodeKind;
  name: string;
  ops: EditOp[];
  preservation_ratio?: number;
  qualified_name: string;
  recommended_view: RecommendedView;
  related_symbols?: RelatedSymbol[];
  role: NodeRole;
  signals?: NodeSignal[];
  structural_hunks?: StructuralHunk[];
  subkind?: string;
  text_diff?: string;
  visibility: Visibility;
}

export type NodeKind = "module" | "type" | "class" | "function" | "method" | "variable" | "macro" | "file";

export type NodeRole = "changed" | "context";

export type NodeSignal =
  | {
      kind: "visibility_widened";
    }
  | {
      kind: "public_signature_changed";
    }
  | {
      after_lines: number;
      before_lines: number;
      kind: "function_growth";
      net_growth: number;
    }
  | {
      count: number;
      kind: "unchanged_caller_impact";
    };

export interface RawFileDiff {
  added_lines: number;
  file: string;
  reason: string;
  removed_lines: number;
  unified_diff: string;
}

export type RecommendedView = "structural" | "text_diff" | "replacement" | "collapsed";

export type RelatedKind = "before_id" | "extracted_from" | "consolidated_into";

export interface RelatedSymbol {
  handle?: string;
  id: string;
  in_delta: boolean;
  kind: RelatedKind;
  name: string;
}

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
