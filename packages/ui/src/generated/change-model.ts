// This file is auto-generated from Rust change-model types by `npm run contract:gen`.
// Do not edit it by hand; run `npm run contract:gen` after changing the Rust model.
//
// Contract conventions:
// - Optional fields use `field?: T` and are omitted (not sent as `null`) when absent on the wire.
// - String enums are represented as string literal unions.
// - Serde internally tagged enums are represented as discriminated unions on the tag field.

export interface SystemDelta {
  base_ref: string;
  edges: EdgeDelta[];
  fidelity: Record<string, Fidelity>;
  file_summaries: FileSummary[];
  files: FileDiff[];
  groups: Group[];
  head_ref: string;
  symbols: SymbolDelta[];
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

export interface CrossRef {
  change: EdgeChange;
  edge_kind: EdgeKind;
  resolution: Resolution;
  target_group_id?: string;
  target_handle?: string;
  target_id: string;
  target_name: string;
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

export interface FileDiff {
  added_lines: number;
  file: string;
  reason: string;
  removed_lines: number;
  unified_diff: string;
}

export interface FileSummary {
  file: string;
  signals?: AggregateSignal[];
}

export interface Group {
  archetype: GroupArchetype;
  category: GroupCategory;
  id: string;
  scope: string;
  signals?: AggregateSignal[];
  stats: GroupStats;
  summary?: string;
  symbol_ids: string[];
}

export type GroupArchetype = "api_change" | "new_code" | "removal" | "restructure" | "wiring" | "tests" | "logic_update" | "cosmetic";

export type GroupCategory = "boundary" | "logic" | "cosmetic";

export interface GroupStats {
  added_cross_module_edges: number;
  boundary_changes: number;
  changed_symbols: number;
  impacted_unchanged_callers: number;
}

export type NodeKind = "module" | "type" | "class" | "function" | "method" | "variable" | "macro" | "file";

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

export interface SymbolDelta {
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
  role: SymbolRole;
  signals?: SymbolSignal[];
  structural_hunks?: StructuralHunk[];
  subkind?: string;
  text_diff?: string;
  visibility: Visibility;
}

export type SymbolRole = "changed" | "context";

export type SymbolSignal =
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

export type Visibility = "public" | "internal" | "private";
