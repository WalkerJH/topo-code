import type {
  EdgeChange,
  EdgeKind,
  Group,
  GroupArchetype,
  RelatedSymbol,
  Resolution,
  SourceSpan,
  SymbolDelta,
} from "./generated/change-model";

export type {
  AggregateSignal,
  CrossRef,
  EdgeChange,
  EdgeDelta,
  EdgeKind,
  EditOp,
  Fidelity,
  FileDiff,
  FileSummary,
  Group,
  GroupArchetype,
  GroupCategory,
  GroupStats,
  NodeKind,
  RecommendedView,
  RelatedKind,
  RelatedSymbol,
  Resolution,
  SourceSpan,
  StructuralHunk,
  SymbolDelta,
  SymbolRole,
  SymbolSignal,
  SystemDelta,
  Visibility,
} from "./generated/change-model";

export interface TaskAnchorFields {
  surface?: string | null;
  file?: string | null;
  line_start?: number | null;
  line_end?: number | null;
  symbol?: string | null;
}

export interface GroupSummaryState {
  text?: string;
  loading?: boolean;
}

export function archetypeLabel(archetype?: GroupArchetype): string {
  switch (archetype) {
    case "api_change":
      return "API Change";
    case "new_code":
      return "New Code";
    case "removal":
      return "Removal";
    case "restructure":
      return "Restructure";
    case "wiring":
      return "Wiring";
    case "tests":
      return "Tests";
    case "logic_update":
      return "Logic Update";
    case "cosmetic":
      return "Cosmetic";
    default:
      return "Change";
  }
}

export function groupTitle(group: Pick<Group, "archetype" | "scope">): string {
  const label = archetypeLabel(group.archetype);
  return group.scope ? `${label}\n${group.scope}` : label;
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
  target?: SymbolDelta;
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

export function symbolFile(symbol: SymbolDelta): string {
  return symbol.after_span?.file ?? symbol.before_span?.file ?? "";
}

export function symbolExtractedFrom(
  symbol: SymbolDelta,
): RelatedSymbol | undefined {
  return symbol.related_symbols?.find((rel) => rel.kind === "extracted_from");
}

export function symbolUnchangedCallerCount(symbol: SymbolDelta): number {
  const signal = symbol.signals?.find(
    (sig) => sig.kind === "unchanged_caller_impact",
  );
  return signal && "count" in signal ? signal.count : 0;
}
