use change_model::{
    AggregateSignal, Cluster, ClusterArchetype, ClusterCategory, EdgeChange, EdgeKind, EditOp,
    Fidelity, NodeDelta, NodeKind, NodeRole, NodeSignal, RecommendedView, RelatedKind, Resolution,
    StructuralHunk, SystemDelta, Visibility,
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
    if delta
        .edges
        .iter()
        .any(|edge| edge.change == EdgeChange::Removed)
    {
        let _ = writeln!(
            out,
            "note: Removed edges are approximate tree-sitter edges"
        );
    }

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

    // Section 1b: Warnings (Boundary nodes with shared unchanged-caller impact signal)
    let boundary_warnings: Vec<(&NodeDelta, usize)> = boundary_nodes
        .iter()
        .filter_map(|&node| {
            node.signals.iter().find_map(|signal| match signal {
                NodeSignal::UnchangedCallerImpact { count } if *count > 0 => Some((node, *count)),
                _ => None,
            })
        })
        .collect();

    if !boundary_warnings.is_empty() {
        let _ = writeln!(out, "\n## Warnings");
        for (node, caller_count) in &boundary_warnings {
            let _ = writeln!(
                out,
                "- {} {}: {} [id: {}] has {} unchanged caller{}",
                visibility_label(node.visibility),
                kind_label(node.kind, node.subkind.as_deref()),
                node.qualified_name,
                node.handle,
                caller_count,
                if *caller_count == 1 { "" } else { "s" }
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
                    cluster_title(cluster),
                    cluster.stats.changed_nodes,
                    cluster.stats.impacted_unchanged_callers,
                    cluster.id
                );
                if let Some(summary) = cluster.summary.as_deref().filter(|s| !s.trim().is_empty()) {
                    let _ = writeln!(out, "> {summary}");
                }
                if !cluster.signals.is_empty() {
                    let _ = writeln!(out, "> signals: {}", format_aggregate_signals(&cluster.signals));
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
                        if !node.signals.is_empty() {
                            meta.push(format!("signals: {}", format_node_signals(&node.signals)));
                        }
                        let _ = writeln!(out, "  {}", meta.join(" | "));

                        if !node.related_symbols.is_empty() {
                            let rels: Vec<String> = node
                                .related_symbols
                                .iter()
                                .map(|rel| format!("{}: {}", related_kind_label(rel.kind), rel.name))
                                .collect();
                            let _ = writeln!(out, "  related: {}", rels.join(", "));
                        }

                        // Inline added/removed call references originating from this node
                        let node_refs: Vec<_> = node
                            .cross_refs
                            .iter()
                            .filter(|r| {
                                r.edge_kind == EdgeKind::Calls
                                    && r.change != EdgeChange::UnchangedImpacted
                            })
                            .collect();
                        if !node_refs.is_empty() {
                            let edge_strs: Vec<String> = node_refs
                                .iter()
                                .map(|r| {
                                    let sign = if r.change == EdgeChange::Added {
                                        "+"
                                    } else {
                                        "-"
                                    };
                                    let target = r
                                        .target_handle
                                        .clone()
                                        .unwrap_or_else(|| short_id(&r.target_id).to_string());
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

    // Section 4: Live language-server diagnostics
    if !delta.diagnostics.is_empty() {
        let _ = writeln!(out, "\n## Diagnostics");
        for diag in &delta.diagnostics {
            let severity = match diag.severity {
                change_model::DiagnosticSeverity::Error => "error",
                change_model::DiagnosticSeverity::Warning => "warning",
                change_model::DiagnosticSeverity::Information => "info",
                change_model::DiagnosticSeverity::Hint => "hint",
            };
            let source = diag
                .source
                .as_deref()
                .map(|s| format!(" [{s}]"))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "- {}:{}:{}: {severity}: {}{source}",
                diag.file, diag.start_line, diag.start_column, diag.message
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
    if !node.signals.is_empty() {
        let _ = writeln!(out, "  signals: {}", format_node_signals(&node.signals));
    }
    if !node.related_symbols.is_empty() {
        let rels: Vec<String> = node
            .related_symbols
            .iter()
            .map(|rel| format!("{}: {}", related_kind_label(rel.kind), rel.name))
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
    let hunks = node.structural_hunks.as_deref().unwrap_or(&[]);
    let use_structural = mode == RecommendedView::Structural && !hunks.is_empty();

    if use_structural {
        let _ = writeln!(out, "\n--- Structural View ---");
        for hunk in hunks {
            let _ = writeln!(out, "{}", format_structural_hunk(hunk));
        }
    } else {
        let _ = writeln!(out, "\n--- Text Diff ---");
        if let Some(diff) = &node.text_diff {
            out.push_str(diff);
        }
    }

    out
}

fn format_structural_hunk(hunk: &StructuralHunk) -> String {
    match hunk {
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

fn cluster_title(cluster: &Cluster) -> String {
    let label = archetype_label(cluster.archetype);
    if cluster.scope.is_empty() {
        label.to_string()
    } else {
        format!("{label} · {}", cluster.scope)
    }
}

fn archetype_label(archetype: ClusterArchetype) -> &'static str {
    match archetype {
        ClusterArchetype::ApiChange => "API Change",
        ClusterArchetype::NewFeature => "New Code",
        ClusterArchetype::Removal => "Removal",
        ClusterArchetype::Refactor => "Restructure",
        ClusterArchetype::Wiring => "Shared",
        ClusterArchetype::Tests => "Tests",
        ClusterArchetype::LogicUpdate => "Logic Update",
        ClusterArchetype::Mechanical => "Mechanical",
    }
}

fn related_kind_label(kind: RelatedKind) -> &'static str {
    match kind {
        RelatedKind::BeforeId => "before_id",
        RelatedKind::ExtractedFrom => "extracted_from",
        RelatedKind::ConsolidatedInto => "consolidated_into",
    }
}

fn format_node_signals(signals: &[NodeSignal]) -> String {
    signals
        .iter()
        .map(|signal| match signal {
            NodeSignal::VisibilityWidened => "visibility widened".to_string(),
            NodeSignal::PublicSignatureChanged => "public signature changed".to_string(),
            NodeSignal::FunctionGrowth {
                before_lines,
                after_lines,
                net_growth,
            } => format!(
                "function grew from {before_lines} to {after_lines} lines (+{net_growth})"
            ),
            NodeSignal::UnchangedCallerImpact { count } => {
                format!("{count} unchanged caller{}", if *count == 1 { "" } else { "s" })
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn format_aggregate_signals(signals: &[AggregateSignal]) -> String {
    signals
        .iter()
        .map(|signal| match signal {
            AggregateSignal::AddedImports { count } => {
                format!("+{count} added import{}", if *count == 1 { "" } else { "s" })
            }
            AggregateSignal::VisibilityWidened { count } => {
                format!("{count} visibility widened")
            }
            AggregateSignal::PublicSignatureChanged { count } => {
                format!("{count} public signature{}", if *count == 1 { "" } else { "s" })
            }
            AggregateSignal::FunctionGrowth { count } => {
                format!("{count} large function{}", if *count == 1 { "" } else { "s" })
            }
            AggregateSignal::UnchangedCallerImpact { count } => {
                format!("{count} unchanged caller{}", if *count == 1 { "" } else { "s" })
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn short_id(id: &str) -> &str {
    id.strip_prefix("sym:")
        .or_else(|| id.strip_prefix("mod:"))
        .or_else(|| id.strip_prefix("file:"))
        .unwrap_or(id)
}

fn primary_verb(ops: &[EditOp]) -> &'static str {
    if ops.contains(&EditOp::ExtractedFrom) {
        "EXTRACTED"
    } else if ops.contains(&EditOp::Created) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use change_model::{Cluster, ClusterArchetype, ClusterStats, EdgeDelta, RelatedSymbol};
    use std::collections::BTreeMap;

    fn make_node(
        handle: &str,
        id: &str,
        qualified_name: &str,
        visibility: Visibility,
        role: NodeRole,
        ops: Vec<EditOp>,
    ) -> NodeDelta {
        NodeDelta {
            handle: handle.to_string(),
            id: id.to_string(),
            kind: NodeKind::Function,
            subkind: None,
            name: qualified_name.rsplit('.').next().unwrap_or(qualified_name).to_string(),
            qualified_name: qualified_name.to_string(),
            visibility,
            role,
            ops,
            signals: Vec::new(),
            related_symbols: Vec::new(),
            cross_refs: Vec::new(),
            preservation_ratio: None,
            fragmentation: None,
            recommended_view: RecommendedView::TextDiff,
            before_span: None,
            after_span: None,
            structural_hunks: None,
            text_diff: None,
        }
    }

    fn make_delta(nodes: Vec<NodeDelta>, edges: Vec<EdgeDelta>, clusters: Vec<Cluster>) -> SystemDelta {
        SystemDelta {
            base_ref: "main".to_string(),
            head_ref: "working-tree".to_string(),
            fidelity: BTreeMap::new(),
            nodes,
            edges,
            clusters,
            files: Vec::new(),
            unmapped_hunks: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    #[test]
    fn primary_verb_prefers_extracted_over_created() {
        assert_eq!(primary_verb(&[EditOp::ExtractedFrom]), "EXTRACTED");
        assert_eq!(
            primary_verb(&[EditOp::Created, EditOp::ExtractedFrom]),
            "EXTRACTED"
        );
        assert_eq!(primary_verb(&[EditOp::Created]), "CREATED");
        assert_eq!(primary_verb(&[EditOp::Deleted]), "DELETED");
        assert_eq!(primary_verb(&[EditOp::Moved]), "MOVED");
        assert_eq!(primary_verb(&[EditOp::BodyEdited]), "CHANGED");
    }

    #[test]
    fn render_manifest_uses_extracted_verb() {
        let mut extracted = make_node(
            "n1",
            "sym:src/orders.ts:computeSubtotal",
            "orders.computeSubtotal",
            Visibility::Public,
            NodeRole::Changed,
            vec![EditOp::Created, EditOp::ExtractedFrom],
        );
        extracted.related_symbols.push(RelatedSymbol {
            kind: RelatedKind::ExtractedFrom,
            id: "sym:src/orders.ts:processOrders".to_string(),
            name: "processOrders".to_string(),
            in_delta: true,
            handle: Some("n2".to_string()),
        });

        let cluster = Cluster {
            id: "c1".to_string(),
            archetype: ClusterArchetype::Refactor,
            scope: "src/orders.ts".to_string(),
            summary: None,
            category: ClusterCategory::Boundary,
            node_ids: vec![extracted.id.clone()],
            stats: ClusterStats {
                changed_nodes: 1,
                boundary_changes: 1,
                impacted_unchanged_callers: 0,
                added_cross_module_edges: 0,
            },
            signals: Vec::new(),
        };

        let delta = make_delta(vec![extracted], Vec::new(), vec![cluster]);
        let manifest = render_manifest(&delta);

        assert!(
            manifest.contains("- EXTRACTED public function: orders.computeSubtotal (created, extracted_from) [id: n1]"),
            "manifest:\n{manifest}"
        );
        assert!(
            manifest.contains("- EXTRACTED public function: orders.computeSubtotal [id: n1]"),
            "manifest:\n{manifest}"
        );
        assert!(
            manifest.contains("related: extracted_from: processOrders"),
            "manifest:\n{manifest}"
        );
        assert!(!manifest.contains("## Warnings"), "manifest:\n{manifest}");
    }

    #[test]
    fn render_manifest_includes_warnings_for_boundary_with_unchanged_context_callers() {
        let mut boundary = make_node(
            "n1",
            "sym:src/api.ts:syncOrders",
            "api.syncOrders",
            Visibility::Public,
            NodeRole::Changed,
            vec![EditOp::SignatureChanged],
        );
        boundary.signals.push(NodeSignal::UnchangedCallerImpact { count: 2 });
        let changed_caller = make_node(
            "n2",
            "sym:src/api.ts:helperCaller",
            "api.helperCaller",
            Visibility::Private,
            NodeRole::Changed,
            vec![EditOp::BodyEdited],
        );
        let ctx1 = make_node(
            "ctx1",
            "sym:src/jobs.ts:nightlySync",
            "jobs.nightlySync",
            Visibility::Public,
            NodeRole::Context,
            Vec::new(),
        );
        let ctx2 = make_node(
            "ctx2",
            "sym:src/cli.ts:runSync",
            "cli.runSync",
            Visibility::Public,
            NodeRole::Context,
            Vec::new(),
        );
        let mut boundary_single = make_node(
            "n3",
            "sym:src/api.ts:OrderConfig",
            "api.OrderConfig",
            Visibility::Public,
            NodeRole::Changed,
            vec![EditOp::VisibilityChanged],
        );
        boundary_single
            .signals
            .push(NodeSignal::UnchangedCallerImpact { count: 1 });

        let edges = vec![
            EdgeDelta {
                from: ctx1.id.clone(),
                to: boundary.id.clone(),
                kind: EdgeKind::Calls,
                change: EdgeChange::UnchangedImpacted,
                resolution: Resolution::Approximate,
            },
            // Duplicate edge kind from same Context node should still count as 1 unique caller
            EdgeDelta {
                from: ctx1.id.clone(),
                to: boundary.id.clone(),
                kind: EdgeKind::ReferencesType,
                change: EdgeChange::UnchangedImpacted,
                resolution: Resolution::Approximate,
            },
            EdgeDelta {
                from: ctx2.id.clone(),
                to: boundary.id.clone(),
                kind: EdgeKind::Calls,
                change: EdgeChange::UnchangedImpacted,
                resolution: Resolution::Approximate,
            },
            // Changed caller must NOT be counted as an unchanged Context caller
            EdgeDelta {
                from: changed_caller.id.clone(),
                to: boundary.id.clone(),
                kind: EdgeKind::Calls,
                change: EdgeChange::UnchangedImpacted,
                resolution: Resolution::Approximate,
            },
            // Single unchanged type-reference caller on second boundary node
            EdgeDelta {
                from: ctx2.id.clone(),
                to: boundary_single.id.clone(),
                kind: EdgeKind::ReferencesType,
                change: EdgeChange::UnchangedImpacted,
                resolution: Resolution::Approximate,
            },
        ];

        let delta = make_delta(
            vec![boundary, changed_caller, boundary_single, ctx1, ctx2],
            edges,
            Vec::new(),
        );
        let manifest = render_manifest(&delta);

        assert!(manifest.contains("\n## Warnings\n"), "manifest:\n{manifest}");
        assert!(
            manifest.contains("- public function: api.syncOrders [id: n1] has 2 unchanged callers"),
            "manifest:\n{manifest}"
        );
        assert!(
            manifest.contains("- public function: api.OrderConfig [id: n3] has 1 unchanged caller\n"),
            "manifest:\n{manifest}"
        );
    }

    #[test]
    fn render_manifest_omits_warnings_for_non_boundary_nodes_with_context_callers() {
        let mut non_boundary_private = make_node(
            "n1",
            "sym:src/internal.ts:parseLine",
            "internal.parseLine",
            Visibility::Private,
            NodeRole::Changed,
            vec![EditOp::SignatureChanged],
        );
        non_boundary_private
            .signals
            .push(NodeSignal::UnchangedCallerImpact { count: 1 });
        let mut non_boundary_body_only = make_node(
            "n2",
            "sym:src/api.ts:formatPrice",
            "api.formatPrice",
            Visibility::Public,
            NodeRole::Changed,
            vec![EditOp::BodyEdited],
        );
        non_boundary_body_only
            .signals
            .push(NodeSignal::UnchangedCallerImpact { count: 1 });
        let ctx = make_node(
            "ctx1",
            "sym:src/jobs.ts:nightlySync",
            "jobs.nightlySync",
            Visibility::Public,
            NodeRole::Context,
            Vec::new(),
        );

        let edges = vec![
            EdgeDelta {
                from: ctx.id.clone(),
                to: non_boundary_private.id.clone(),
                kind: EdgeKind::Calls,
                change: EdgeChange::UnchangedImpacted,
                resolution: Resolution::Approximate,
            },
            EdgeDelta {
                from: ctx.id.clone(),
                to: non_boundary_body_only.id.clone(),
                kind: EdgeKind::Calls,
                change: EdgeChange::UnchangedImpacted,
                resolution: Resolution::Approximate,
            },
        ];

        let delta = make_delta(
            vec![non_boundary_private, non_boundary_body_only, ctx],
            edges,
            Vec::new(),
        );
        let manifest = render_manifest(&delta);

        assert!(!manifest.contains("## Warnings"), "manifest:\n{manifest}");
    }
}
