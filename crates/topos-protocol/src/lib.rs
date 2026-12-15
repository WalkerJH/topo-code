pub mod manifest;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const PROTOCOL_VERSION: &str = "0.1";

/// Top-level System Graph Delta representing all changes between `base_ref` and `head_ref`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SystemDelta {
    pub version: String,
    pub base_ref: String,
    pub head_ref: String,
    /// Per-language analysis fidelity so consumers never mistake approximations for certainty.
    pub fidelity: BTreeMap<String, Fidelity>,
    /// Changed entities plus minimal unchanged `context` neighbors referenced by edges.
    pub nodes: Vec<NodeDelta>,
    /// Added, removed, and impacted relationships between nodes.
    pub edges: Vec<EdgeDelta>,
    /// Connected components of changed nodes, ordered by impact.
    pub clusters: Vec<Cluster>,
    /// Conservation of diff: non-code files, parse-error files, and top-level hunks outside symbols.
    pub unmapped_hunks: Vec<RawFileDiff>,
}

impl SystemDelta {
    pub fn to_manifest(&self) -> String {
        manifest::render_manifest(self)
    }

    pub fn json_schema() -> schemars::schema::RootSchema {
        schemars::schema_for!(SystemDelta)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Fidelity {
    Syntax,
    Semantic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Module,
    Type,
    Class,
    Function,
    Method,
    Variable,
    Macro,
    File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    Public,
    Internal,
    Private,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NodeRole {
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SourceSpan {
    pub file: String,
    /// 1-based inclusive start line.
    pub start_line: usize,
    /// 1-based inclusive end line.
    pub end_line: usize,
    /// 0-based byte offset start.
    pub start_byte: usize,
    /// 0-based byte offset end (exclusive).
    pub end_byte: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct NodeDelta {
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
    pub role: NodeRole,
    pub ops: Vec<EditOp>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub related_ids: BTreeMap<String, String>,
    /// Dice similarity (0.0..=1.0) of non-trivial AST subtrees between before and after.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preservation_ratio: Option<f32>,
    /// Count of disconnected edit islands inside the node.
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
    /// Lazily materialized unified diff fallback for this node's span.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_diff: Option<String>,
    /// BLAKE3 content hash (hex) of the before-side file, for content-keyed projection materialization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_content_hash: Option<String>,
    /// BLAKE3 content hash (hex) of the after-side file, for content-keyed projection materialization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_content_hash: Option<String>,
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

impl StructuralHunk {
    pub fn format_summary(&self) -> String {
        match self {
            StructuralHunk::Wrapper {
                wrapper_kind,
                outer_lines,
                preserved_before_lines,
                preserved_after_lines,
                preserved_line_count,
            } => format!(
                "[WRAPPED in {wrapper_kind}] lines {}..{} (preserved {preserved_line_count} unchanged lines: before {}..{} -> after {}..{})",
                outer_lines.0,
                outer_lines.1,
                preserved_before_lines.0,
                preserved_before_lines.1,
                preserved_after_lines.0,
                preserved_after_lines.1
            ),
            StructuralHunk::Unwrapper {
                removed_wrapper_kind,
                preserved_line_count,
                ..
            } => format!(
                "[UNWRAPPED {removed_wrapper_kind}] preserved {preserved_line_count} unchanged lines"
            ),
            StructuralHunk::UnchangedBlock {
                before_lines,
                after_lines,
                line_count,
            } => format!(
                "[UNCHANGED {line_count} lines] before {}..{} -> after {}..{}",
                before_lines.0, before_lines.1, after_lines.0, after_lines.1
            ),
            StructuralHunk::Inserted {
                after_lines,
                snippet,
            } => format!("[INSERTED lines {}..{}]\n{snippet}", after_lines.0, after_lines.1),
            StructuralHunk::Deleted {
                before_lines,
                snippet,
            } => format!("[DELETED lines {}..{}]\n{snippet}", before_lines.0, before_lines.1),
            StructuralHunk::LiteralDiff {
                node_kind,
                after_lines,
                diff,
                ..
            } => format!(
                "[LITERAL DIFF ({node_kind}) lines {}..{}]\n{diff}",
                after_lines.0, after_lines.1
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    Imports,
    Calls,
    ReferencesType,
    Implements,
    MemberOf,
    ReadsWrites,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EdgeChange {
    Added,
    Removed,
    UnchangedImpacted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    Exact,
    Approximate,
    DynamicPossible,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EdgeDelta {
    pub from: String,
    pub to: String,
    pub kind: EdgeKind,
    pub change: EdgeChange,
    pub resolution: Resolution,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClusterCategory {
    Boundary,
    Logic,
    Mechanical,
    Unmapped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClusterArchetype {
    ApiChange,
    NewFeature,
    Removal,
    Refactor,
    Wiring,
    Tests,
    LogicUpdate,
    Mechanical,
}

impl ClusterArchetype {
    pub fn label(self) -> &'static str {
        match self {
            ClusterArchetype::ApiChange => "API Change",
            ClusterArchetype::NewFeature => "New Feature",
            ClusterArchetype::Removal => "Removal",
            ClusterArchetype::Refactor => "Refactor",
            ClusterArchetype::Wiring => "Cross-Module Wiring",
            ClusterArchetype::Tests => "Tests",
            ClusterArchetype::LogicUpdate => "Logic Update",
            ClusterArchetype::Mechanical => "Mechanical",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ClusterStats {
    pub changed_nodes: usize,
    pub boundary_changes: usize,
    pub impacted_unchanged_callers: usize,
    pub added_cross_module_edges: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Cluster {
    pub id: String,
    pub title: String,
    pub archetype: ClusterArchetype,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub category: ClusterCategory,
    pub node_ids: Vec<String>,
    pub stats: ClusterStats,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RawFileDiff {
    pub file: String,
    pub reason: String,
    pub added_lines: usize,
    pub removed_lines: usize,
    pub unified_diff: String,
}
