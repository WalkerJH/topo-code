pub mod contract;

pub use code_model::{EdgeKind, Fidelity, NodeKind, Resolution, SourceSpan, Visibility};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Top-level System Graph Delta representing all changes between `base_ref` and `head_ref`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SystemDelta {
    pub base_ref: String,
    pub head_ref: String,
    /// Per-language analysis fidelity so consumers never mistake approximations for certainty.
    pub fidelity: BTreeMap<String, Fidelity>,
    /// Changed symbols plus minimal unchanged `context` neighbors referenced by edges.
    pub symbols: Vec<SymbolDelta>,
    /// Added, removed, and impacted relationships between symbols.
    pub edges: Vec<EdgeDelta>,
    /// Connected components of changed symbols, ordered canonically by shared impact facts.
    pub groups: Vec<Group>,
    /// Per-file change signals aggregated from changed symbols and added imports.
    pub file_summaries: Vec<FileSummary>,
    /// Conservation of diff: non-code files, parse-error files, and top-level changes outside symbols.
    pub files: Vec<FileDiff>,
}

impl SystemDelta {
    pub fn json_schema() -> schemars::Schema {
        schemars::generate::SchemaSettings::draft07()
            .into_generator()
            .into_root_schema_for::<SystemDelta>()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SymbolRole {
    Changed,
    Context,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditOp {
    Created,
    Deleted,
    Moved,
    Renamed,
    ExtractedFrom,
    InlinedInto,
    SignatureChanged,
    VisibilityChanged,
    Wrapped,
    Unwrapped,
    BodyEdited,
    BodyRewritten,
    CosmeticOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecommendedView {
    Structural,
    TextDiff,
    Replacement,
    Collapsed,
}

/// Structured change signal facts for a changed symbol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SymbolSignal {
    VisibilityWidened,
    PublicSignatureChanged,
    FunctionGrowth {
        before_lines: usize,
        after_lines: usize,
        net_growth: usize,
    },
    UnchangedCallerImpact {
        count: usize,
    },
}

/// Structured aggregate change signal facts for a group or file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AggregateSignal {
    AddedImports { count: usize },
    VisibilityWidened { count: usize },
    PublicSignatureChanged { count: usize },
    FunctionGrowth { count: usize },
    UnchangedCallerImpact { count: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RelatedKind {
    BeforeId,
    ExtractedFrom,
    ConsolidatedInto,
}

/// Canonical reference to another symbol related to a changed symbol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RelatedSymbol {
    pub kind: RelatedKind,
    pub id: String,
    /// Resolved symbol name when present in the delta, otherwise canonical fallback from `id`.
    pub name: String,
    pub in_delta: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
}

/// Reference from a changed symbol to another changed symbol, independent of group layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CrossRef {
    pub target_id: String,
    pub target_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_handle: Option<String>,
    pub edge_kind: EdgeKind,
    pub change: EdgeChange,
    pub resolution: Resolution,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_group_id: Option<String>,
}

/// Per-file shared facts consumed by both UI and agent renderers.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct FileSummary {
    pub file: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signals: Vec<AggregateSignal>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SymbolDelta {
    /// Short session-scoped handle (e.g. `n1`, `n2`) for compact manifests and pull queries.
    pub handle: String,
    /// Stable canonical identifier (e.g. `sym:src/orders/sync.ts:syncOrders`).
    pub id: String,
    pub kind: NodeKind,
    /// Language-native refinement (e.g. `trait`, `struct`, `enum`, `interface`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subkind: Option<String>,
    pub name: String,
    pub qualified_name: String,
    pub visibility: Visibility,
    pub role: SymbolRole,
    pub ops: Vec<EditOp>,
    /// Structured change signals computed once by analysis.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signals: Vec<SymbolSignal>,
    /// Canonicalized related-symbol relationships (including extracted-from resolution).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related_symbols: Vec<RelatedSymbol>,
    /// Outgoing references to other changed symbols, independent of group membership.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cross_refs: Vec<CrossRef>,
    /// Dice similarity (0.0..=1.0) of non-trivial AST subtrees between before and after.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preservation_ratio: Option<f32>,
    /// Count of disconnected edit islands inside the symbol.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fragmentation: Option<usize>,
    pub recommended_view: RecommendedView,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before_span: Option<SourceSpan>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_span: Option<SourceSpan>,
    /// Lazily materialized structural projection (None until requested).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structural_hunks: Option<Vec<StructuralHunk>>,
    /// Lazily materialized unified diff fallback for this symbol's span.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_diff: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum StructuralHunk {
    UnchangedBlock {
        before_lines: (usize, usize),
        after_lines: (usize, usize),
        line_count: usize,
    },
    Wrapper {
        wrapper_kind: String,
        outer_lines: (usize, usize),
        preserved_before_lines: (usize, usize),
        preserved_after_lines: (usize, usize),
        preserved_line_count: usize,
    },
    Unwrapper {
        removed_wrapper_kind: String,
        preserved_before_lines: (usize, usize),
        preserved_after_lines: (usize, usize),
        preserved_line_count: usize,
    },
    Inserted {
        after_lines: (usize, usize),
        snippet: String,
    },
    Deleted {
        before_lines: (usize, usize),
        snippet: String,
    },
    LiteralDiff {
        node_kind: String,
        before_lines: (usize, usize),
        after_lines: (usize, usize),
        diff: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_diff: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EdgeChange {
    Added,
    Removed,
    UnchangedImpacted,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EdgeDelta {
    pub from: String,
    pub to: String,
    pub kind: EdgeKind,
    pub change: EdgeChange,
    pub resolution: Resolution,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum GroupCategory {
    Boundary,
    Logic,
    Cosmetic,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum GroupArchetype {
    ApiChange,
    NewCode,
    Removal,
    Restructure,
    Wiring,
    Tests,
    LogicUpdate,
    Cosmetic,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct GroupStats {
    pub changed_symbols: usize,
    pub boundary_changes: usize,
    pub impacted_unchanged_callers: usize,
    pub added_cross_module_edges: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Group {
    pub id: String,
    pub archetype: GroupArchetype,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub category: GroupCategory,
    pub symbol_ids: Vec<String>,
    pub stats: GroupStats,
    /// Aggregate change signals computed once by analysis.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signals: Vec<AggregateSignal>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FileDiff {
    pub file: String,
    pub reason: String,
    pub added_lines: usize,
    pub removed_lines: usize,
    pub unified_diff: String,
}
