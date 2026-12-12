use crate::{
    ClusterCategory, EdgeChange, EdgeKind, EditOp, Fidelity, NodeDelta, NodeKind, NodeRole,
    RecommendedView, Resolution, SystemDelta, Visibility,
};
use std::collections::HashMap;
use std::fmt::Write;

/// Renders a compact text manifest of a `SystemDelta`.
pub fn render_manifest(delta: &SystemDelta) -> String {
    let mut out = String::new();

    // Header
    let fidelity_str = if delta.fidelity.is_empty() {
        "none".to_string()
    } else {
        delta
            .fidelity
            .iter()
            .map(|(lang, f)| {
                let label = match f {
                    Fidelity::Syntax => "syntax",
                    Fidelity::Semantic => "semantic",
                };
                format!("{lang}={label}")
            })
            .collect::<Vec<_>>()
            .join(", ")
    };

    let _ = writeln!(
        out,
        "# System Delta ({}..{}) | fidelity: {}",
        delta.base_ref, delta.head_ref, fidelity_str
    );

    let node_by_id: HashMap<&str, &NodeDelta> =
        delta.nodes.iter().map(|n| (n.id.as_str(), n)).collect();

    // Section 1: Boundary & Topology
    let topology_edges: Vec<_> = delta
        .edges
        .iter()
        .filter(|e| e.kind == EdgeKind::Imports && e.change != EdgeChange::UnchangedImpacted)
        .collect();
    let boundary_nodes: Vec<_> = delta
        .nodes
        .iter()
        .filter(|n| {
            n.role == NodeRole::Changed
                && n.visibility == Visibility::Public
                && n.ops.iter().any(|op| {
                    matches!(
                        op,
                        EditOp::Created
                            | EditOp::Deleted
                            | EditOp::SignatureChanged
                            | EditOp::VisibilityChanged
                    )
                })
        })
        .collect();

    if !topology_edges.is_empty() || !boundary_nodes.is_empty() {
        let _ = writeln!(out, "\n## Boundary & Topology");
        for edge in &topology_edges {
            let verb = match edge.change {
                EdgeChange::Added => "ADDED",
                EdgeChange::Removed => "REMOVED",
                EdgeChange::UnchangedImpacted => "IMPACTED",
            };
            let res = resolution_label(edge.resolution);
            let _ = writeln!(
                out,
                "- {verb} edge ({res}): {} -> {} [imports]",
                short_id(&edge.from),
                short_id(&edge.to)
            );
        }
        for node in &boundary_nodes {
            let verb = primary_verb(&node.ops);
            let ops = format_ops(&node.ops);
            let _ = writeln!(
                out,
                "- {verb} {} {}: {} ({}) [id: {}]",
                visibility_label(node.visibility),
                kind_label(node.kind, node.subkind.as_deref()),
                node.qualified_name,
                ops,
                node.handle
            );
        }
    }

    // Section 2: Clusters
    for cluster in &delta.clusters {
        match cluster.category {
            ClusterCategory::Mechanical => {
                let mut moved = 0usize;
                let mut renamed = 0usize;
                let mut cosmetic = 0usize;
                for nid in &cluster.node_ids {
                    if let Some(n) = node_by_id.get(nid.as_str()) {
                        if n.ops.contains(&EditOp::Moved) {
                            moved += 1;
                        }
                        if n.ops.contains(&EditOp::Renamed) {
                            renamed += 1;
                        }
                        if n.ops.contains(&EditOp::CosmeticOnly) {
                            cosmetic += 1;
                        }
                    }
                }
                let mut parts = Vec::new();
                if moved > 0 {
                    parts.push(format!("{moved} moved"));
                }
                if renamed > 0 {
                    parts.push(format!("{renamed} renamed"));
                }
                if cosmetic > 0 {
                    parts.push(format!("{cosmetic} cosmetic_only"));
                }
                if parts.is_empty() {
                    parts.push(format!("{} mechanical", cluster.node_ids.len()));
                }
                let _ = writeln!(
                    out,
                    "\n## Cluster {} [mechanical] (collapsed) [id: {}]",
                    cluster.id, cluster.id
                );
                let _ = writeln!(out, "- {}", parts.join(", "));
            }
            ClusterCategory::Unmapped => {}
            ClusterCategory::Boundary | ClusterCategory::Logic => {
                let cat = match cluster.category {
                    ClusterCategory::Boundary => "boundary",
                    ClusterCategory::Logic => "logic",
                    _ => "other",
                };
                let _ = writeln!(
                    out,
                    "\n## {} [{cat}] ({} changed, {} unchanged callers) [id: {}]",
                    cluster.title,
                    cluster.stats.changed_nodes,
                    cluster.stats.impacted_unchanged_callers,
                    cluster.id
                );
                if let Some(summary) = cluster.summary.as_deref().filter(|s| !s.trim().is_empty()) {
                    let _ = writeln!(out, "> {summary}");
                }

                for nid in &cluster.node_ids {
                    if let Some(node) = node_by_id.get(nid.as_str()) {
                        let verb = primary_verb(&node.ops);
                        let _ = writeln!(
                            out,
                            "- {verb} {} {}: {} [id: {}]",
                            visibility_label(node.visibility),
                            kind_label(node.kind, node.subkind.as_deref()),
                            node.qualified_name,
                            node.handle
                        );

                        let mut meta = vec![format!("ops: {}", format_ops(&node.ops))];
                        if let Some(p) = node.preservation_ratio {
                            meta.push(format!("preservation: {:.0}%", p * 100.0));
                        }
                        meta.push(format!("view: {}", view_label(node.recommended_view)));
                        let _ = writeln!(out, "  {}", meta.join(" | "));

                        if !node.related_ids.is_empty() {
                            let rels: Vec<String> = node
                                .related_ids
                                .iter()
                                .map(|(k, v)| format!("{k}: {}", short_id(v)))
                                .collect();
                            let _ = writeln!(out, "  related: {}", rels.join(", "));
                        }

                        // Inline added/removed call edges originating from this node
                        let node_edges: Vec<_> = delta
                            .edges
                            .iter()
                            .filter(|e| {
                                e.from == node.id
                                    && e.kind == EdgeKind::Calls
                                    && e.change != EdgeChange::UnchangedImpacted
                            })
                            .collect();
                        if !node_edges.is_empty() {
                            let edge_strs: Vec<String> = node_edges
                                .iter()
                                .map(|e| {
                                    let sign = if e.change == EdgeChange::Added {
                                        "+"
                                    } else {
                                        "-"
                                    };
                                    let target = node_by_id
                                        .get(e.to.as_str())
                                        .map(|n| n.handle.as_str())
                                        .unwrap_or_else(|| short_id(&e.to));
                                    format!("{sign} calls {target}")
                                })
                                .collect();
                            let _ = writeln!(out, "  edges: {}", edge_strs.join(", "));
                        }
                    }
                }
            }
        }
    }

    // Section 3: Unmapped (Conservation of Diff)
    if !delta.unmapped_hunks.is_empty() {
        let _ = writeln!(out, "\n## Unmapped");
        for raw in &delta.unmapped_hunks {
            let _ = writeln!(
                out,
                "- {} (+{}/-{} lines) [{}]",
                raw.file, raw.added_lines, raw.removed_lines, raw.reason
            );
        }
    }

    if delta.nodes.is_empty() && delta.edges.is_empty() && delta.unmapped_hunks.is_empty() {
        let _ = writeln!(out, "\nNo changes detected.");
    }

    out
}

/// Formats a single node's header and diff (structural or text fallback) for CLI and MCP consumers.
pub fn format_node_diff(node: &NodeDelta, view_override: Option<RecommendedView>) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Node: {} ({})", node.qualified_name, node.handle);
    let _ = writeln!(out, "  id: {}", node.id);
    let _ = writeln!(out, "  ops: {:?}", node.ops);
    if !node.related_ids.is_empty() {
        let rels: Vec<String> = node
            .related_ids
            .iter()
            .map(|(k, v)| format!("{k}: {}", short_id(v)))
            .collect();
        let _ = writeln!(out, "  related: {}", rels.join(", "));
    }
    if let Some(p) = node.preservation_ratio {
        let _ = writeln!(
            out,
            "  preservation: {:.0}% | fragmentation: {} | recommended_view: {:?}",
            p * 100.0,
            node.fragmentation.unwrap_or(0),
            node.recommended_view
        );
    }

    let mode = view_override.unwrap_or(node.recommended_view);
    let use_structural =
        mode == RecommendedView::Structural && !node.structural_hunks.is_empty();

    if use_structural {
        let _ = writeln!(out, "\n--- Structural View ---");
        for hunk in &node.structural_hunks {
            let _ = writeln!(out, "{}", hunk.format_summary());
        }
    } else {
        let _ = writeln!(out, "\n--- Text Diff ---");
        if let Some(diff) = &node.text_diff {
            out.push_str(diff);
        }
    }

    out
}

fn short_id(id: &str) -> &str {
    id.strip_prefix("sym:")
        .or_else(|| id.strip_prefix("mod:"))
        .or_else(|| id.strip_prefix("file:"))
        .unwrap_or(id)
}

fn primary_verb(ops: &[EditOp]) -> &'static str {
    if ops.contains(&EditOp::Created) {
        "CREATED"
    } else if ops.contains(&EditOp::Deleted) {
        "DELETED"
    } else if ops.contains(&EditOp::Moved) {
        "MOVED"
    } else {
        "CHANGED"
    }
}

fn format_ops(ops: &[EditOp]) -> String {
    ops.iter()
        .map(|op| match op {
            EditOp::Created => "created",
            EditOp::Deleted => "deleted",
            EditOp::Moved => "moved",
            EditOp::Renamed => "renamed",
            EditOp::ExtractedFrom => "extracted_from",
            EditOp::InlinedInto => "inlined_into",
            EditOp::SignatureChanged => "signature_changed",
            EditOp::VisibilityChanged => "visibility_changed",
            EditOp::Wrapped => "wrapped",
            EditOp::Unwrapped => "unwrapped",
            EditOp::BodyEdited => "body_edited",
            EditOp::BodyRewritten => "body_rewritten",
            EditOp::CosmeticOnly => "cosmetic_only",
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn visibility_label(v: Visibility) -> &'static str {
    match v {
        Visibility::Public => "public",
        Visibility::Internal => "internal",
        Visibility::Private => "private",
    }
}

fn kind_label(kind: NodeKind, subkind: Option<&str>) -> String {
    if let Some(sk) = subkind {
        return sk.to_string();
    }
    match kind {
        NodeKind::Module => "module",
        NodeKind::Type => "type",
        NodeKind::Class => "class",
        NodeKind::Function => "function",
        NodeKind::Method => "method",
        NodeKind::Variable => "variable",
        NodeKind::Macro => "macro",
        NodeKind::File => "file",
    }
    .to_string()
}

fn view_label(v: RecommendedView) -> &'static str {
    match v {
        RecommendedView::Structural => "structural",
        RecommendedView::TextDiff => "text_diff",
        RecommendedView::Replacement => "replacement",
        RecommendedView::Collapsed => "collapsed",
    }
}

fn resolution_label(r: Resolution) -> &'static str {
    match r {
        Resolution::Exact => "exact",
        Resolution::Approximate => "approximate",
        Resolution::DynamicPossible => "dynamic_possible",
    }
}
