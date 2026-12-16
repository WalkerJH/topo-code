use change_model::{
    EdgeChange, EdgeDelta, EdgeKind, NodeDelta, NodeKind, NodeRole, RecommendedView, Resolution,
    SystemDelta,
};
use code_analysis::index::RepoIndex;
use code_analysis::lang::{
    ExtractedSymbol, call_matches_symbol, canonical_owner_name, type_ref_matches_symbol,
};
use std::collections::{HashMap, HashSet};

/// Enriches a `SystemDelta` with unchanged `Context` callers and `UnchangedImpacted` edges.
pub fn enrich_delta(index: &RepoIndex, delta: &mut SystemDelta) {
    enrich_delta_excluding(index, delta, &HashSet::new());
}

/// Enriches an already-computed unenriched `SystemDelta` in place using this cached index,
/// excluding files already represented in the delta. Avoids re-reading git and re-parsing
/// all changed files when background index warmup completes.
pub fn enrich_cached_delta(index: &RepoIndex, delta: &mut SystemDelta) {
    if !delta.nodes.iter().any(|n| n.role == NodeRole::Changed) {
        return;
    }
    let mut exclude: HashSet<String> = HashSet::new();
    for n in &delta.nodes {
        if n.role == NodeRole::Changed {
            if let Some(sp) = &n.after_span {
                exclude.insert(sp.file.clone());
            }
            if let Some(sp) = &n.before_span {
                exclude.insert(sp.file.clone());
            }
        }
    }
    for h in &delta.unmapped_hunks {
        exclude.insert(h.file.clone());
    }
    enrich_delta_excluding(index, delta, &exclude);
}

pub fn enrich_delta_excluding(
    index: &RepoIndex,
    delta: &mut SystemDelta,
    exclude_paths: &HashSet<String>,
) {
    let changed_by_name = index_changed_nodes_by_name(&delta.nodes, false);
    let changed_types_by_name = index_changed_nodes_by_name(&delta.nodes, true);
    if changed_by_name.is_empty() && changed_types_by_name.is_empty() {
        return;
    }

    let mut existing_node_ids: HashSet<String> =
        delta.nodes.iter().map(|n| n.id.clone()).collect();
    let mut existing_edges: HashSet<(String, String, EdgeKind, EdgeChange)> = delta
        .edges
        .iter()
        .map(|e| (e.from.clone(), e.to.clone(), e.kind, e.change))
        .collect();

    let candidate_files = index.candidate_files_for_names(
        changed_by_name.keys().map(String::as_str),
        changed_types_by_name.keys().map(String::as_str),
    );

    let mut context_nodes: Vec<NodeDelta> = Vec::new();
    let mut new_edges: Vec<EdgeDelta> = Vec::new();
    let mut callers_per_changed: HashMap<String, HashSet<String>> = HashMap::new();

    for file in candidate_files {
        if exclude_paths.contains(&file.path) {
            continue;
        }
        let import_strings: Vec<&str> = file.imports.iter().map(|i| i.source.as_str()).collect();
        let sym_by_id: HashMap<String, &ExtractedSymbol> = file
            .symbols
            .iter()
            .map(|s| (s.canonical_id(), s))
            .collect();

        for call in &file.calls {
            let Some(targets) = changed_by_name.get(&call.callee) else {
                continue;
            };
            let Some(caller_id) = &call.enclosing_symbol else {
                continue;
            };
            let Some(caller_sym) = sym_by_id.get(caller_id) else {
                continue;
            };

            for (target_file, target_id) in targets {
                if *target_id == *caller_id {
                    continue;
                }
                let target_owner = canonical_owner_name(target_id);
                if !call_matches_symbol(
                    &file.path,
                    target_file,
                    &call.callee,
                    target_owner,
                    caller_sym.owner_name.as_deref(),
                    call,
                    &import_strings,
                    &index.package_roots,
                    file.lang,
                    false,
                ) {
                    continue;
                }

                // Record unchanged caller as a `Context` node
                if existing_node_ids.insert(caller_id.clone()) {
                    context_nodes.push(NodeDelta {
                        handle: String::new(),
                        id: caller_id.clone(),
                        kind: caller_sym.kind,
                        subkind: caller_sym.subkind.clone(),
                        name: caller_sym.name.clone(),
                        qualified_name: caller_sym.qualified_name.clone(),
                        visibility: caller_sym.visibility,
                        role: NodeRole::Context,
                        ops: Vec::new(),
                        signals: Vec::new(),
                        related_symbols: Vec::new(),
                        cross_refs: Vec::new(),
                        preservation_ratio: None,
                        fragmentation: None,
                        recommended_view: RecommendedView::Collapsed,
                        before_span: Some(caller_sym.span.clone()),
                        after_span: Some(caller_sym.span.clone()),
                        structural_hunks: None,
                        text_diff: None,
                    });
                }

                let edge_key = (
                    caller_id.clone(),
                    target_id.clone(),
                    EdgeKind::Calls,
                    EdgeChange::UnchangedImpacted,
                );
                if existing_edges.insert(edge_key) {
                    new_edges.push(EdgeDelta {
                        from: caller_id.clone(),
                        to: target_id.clone(),
                        kind: EdgeKind::Calls,
                        change: EdgeChange::UnchangedImpacted,
                        resolution: Resolution::Approximate,
                    });
                }

                callers_per_changed
                    .entry(target_id.clone())
                    .or_default()
                    .insert(caller_id.clone());
            }
        }

        for tref in &file.type_refs {
            let Some(targets) = changed_types_by_name.get(&tref.type_name) else {
                continue;
            };
            let Some(consumer_id) = &tref.enclosing_symbol else {
                continue;
            };
            let Some(consumer_sym) = sym_by_id.get(consumer_id) else {
                continue;
            };

            for (target_file, target_id) in targets {
                if *target_id == *consumer_id {
                    continue;
                }
                if !type_ref_matches_symbol(
                    &file.path,
                    target_file,
                    &tref.type_name,
                    &import_strings,
                    &index.package_roots,
                    file.lang,
                ) {
                    continue;
                }

                if existing_node_ids.insert(consumer_id.clone()) {
                    context_nodes.push(NodeDelta {
                        handle: String::new(),
                        id: consumer_id.clone(),
                        kind: consumer_sym.kind,
                        subkind: consumer_sym.subkind.clone(),
                        name: consumer_sym.name.clone(),
                        qualified_name: consumer_sym.qualified_name.clone(),
                        visibility: consumer_sym.visibility,
                        role: NodeRole::Context,
                        ops: Vec::new(),
                        signals: Vec::new(),
                        related_symbols: Vec::new(),
                        cross_refs: Vec::new(),
                        preservation_ratio: None,
                        fragmentation: None,
                        recommended_view: RecommendedView::Collapsed,
                        before_span: Some(consumer_sym.span.clone()),
                        after_span: Some(consumer_sym.span.clone()),
                        structural_hunks: None,
                        text_diff: None,
                    });
                }

                let edge_key = (
                    consumer_id.clone(),
                    target_id.clone(),
                    EdgeKind::ReferencesType,
                    EdgeChange::UnchangedImpacted,
                );
                if existing_edges.insert(edge_key) {
                    new_edges.push(EdgeDelta {
                        from: consumer_id.clone(),
                        to: target_id.clone(),
                        kind: EdgeKind::ReferencesType,
                        change: EdgeChange::UnchangedImpacted,
                        resolution: Resolution::Approximate,
                    });
                }

                callers_per_changed
                    .entry(target_id.clone())
                    .or_default()
                    .insert(consumer_id.clone());
            }
        }
    }

    // Assign stable handles (`ctx1`, `ctx2`, ...) to context nodes
    context_nodes.sort_by(|a, b| a.id.cmp(&b.id));
    for (idx, n) in context_nodes.iter_mut().enumerate() {
        n.handle = format!("ctx{}", idx + 1);
    }

    delta.nodes.extend(context_nodes);
    delta.edges.extend(new_edges);

    // Update cluster stats with impacted unchanged caller counts
    for cluster in &mut delta.clusters {
        let mut unique_callers = HashSet::new();
        for nid in &cluster.node_ids {
            if let Some(callers) = callers_per_changed.get(nid) {
                unique_callers.extend(callers.iter().cloned());
            }
        }
        cluster.stats.impacted_unchanged_callers = unique_callers.len();
    }
    crate::engine::finalize_delta_facts(delta);
}

fn index_changed_nodes_by_name(
    nodes: &[NodeDelta],
    types_only: bool,
) -> HashMap<String, Vec<(String, String)>> {
    let mut map: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for n in nodes {
        if n.role != NodeRole::Changed {
            continue;
        }
        // Newly created symbols didn't exist before the diff and cannot have
        // pre-existing unchanged callers impacted by a breaking change.
        if n.before_span.is_none() || n.ops.contains(&change_model::EditOp::Created) {
            continue;
        }
        if types_only && !matches!(n.kind, NodeKind::Type | NodeKind::Class) {
            continue;
        }
        let file = n
            .after_span
            .as_ref()
            .or(n.before_span.as_ref())
            .map(|s| s.file.clone())
            .unwrap_or_default();
        if !file.is_empty() {
            map.entry(n.name.clone())
                .or_default()
                .push((file, n.id.clone()));
        }
    }
    map
}
