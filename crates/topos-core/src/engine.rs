use crate::ast_diff::{diff_symbol_nodes, slice_span, unified_diff};
use crate::git::{ChangedFile, read_changed_files};
use crate::lang::{
    ExtractedSymbol, LanguageId, ParsedFile, file_matches_imports, parse_file,
};
use crate::matcher::{MatchedEntity, match_entities};
use anyhow::Result;
use similar::{ChangeTag, TextDiff};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::Path;
use topos_protocol::{
    Cluster, ClusterCategory, ClusterStats, EdgeChange, EdgeDelta, EdgeKind, EditOp, Fidelity,
    NodeDelta, NodeRole, PROTOCOL_VERSION, RawFileDiff, RecommendedView, Resolution, SystemDelta,
    Visibility,
};

pub fn compute_delta(
    repo: &Path,
    base_ref: &str,
    head_ref: Option<&str>,
) -> Result<SystemDelta> {
    let changed_files = read_changed_files(repo, base_ref, head_ref)?;
    let head_label = head_ref.unwrap_or("working-tree");
    let mut delta = compute_delta_from_files(base_ref, head_label, &changed_files)?;

    // Enrich with whole-repo parallel index for unchanged_impacted callers
    let exclude: HashSet<String> = changed_files.iter().map(|f| f.path.clone()).collect();
    if let Ok(index) = crate::index::RepoIndex::build(repo, &exclude) {
        index.enrich_delta(&mut delta);
    }

    Ok(delta)
}

pub fn compute_delta_from_files(
    base_ref: &str,
    head_ref: &str,
    changed_files: &[ChangedFile],
) -> Result<SystemDelta> {
    let mut fidelity: BTreeMap<String, Fidelity> = BTreeMap::new();
    let mut before_parsed: HashMap<String, ParsedFile> = HashMap::new();
    let mut after_parsed: HashMap<String, ParsedFile> = HashMap::new();
    let mut unmapped_hunks: Vec<RawFileDiff> = Vec::new();
    let mut renamed_files: HashMap<String, String> = HashMap::new();

    for cf in changed_files {
        if let Some(old_p) = &cf.before_path {
            renamed_files.insert(old_p.clone(), cf.path.clone());
        }

        let lang = LanguageId::from_path(&cf.path)
            .or_else(|| cf.before_path.as_deref().and_then(LanguageId::from_path));

        let Some(lang) = lang else {
            unmapped_hunks.push(make_raw_file_diff(cf, "unsupported_language"));
            continue;
        };

        let mut parse_failed = false;
        let b_path = cf.before_path.as_deref().unwrap_or(&cf.path);

        if let Some(before_src) = &cf.before_content {
            match parse_file(b_path, lang, before_src) {
                Ok(pf) if !pf.has_errors => {
                    before_parsed.insert(b_path.to_string(), pf);
                }
                _ => {
                    parse_failed = true;
                }
            }
        }

        if let Some(after_src) = &cf.after_content {
            match parse_file(&cf.path, lang, after_src) {
                Ok(pf) if !pf.has_errors => {
                    after_parsed.insert(cf.path.clone(), pf);
                }
                _ => {
                    parse_failed = true;
                }
            }
        }

        if parse_failed {
            before_parsed.remove(b_path);
            after_parsed.remove(&cf.path);
            unmapped_hunks.push(make_raw_file_diff(cf, "parse_error"));
            continue;
        }

        fidelity.insert(lang.key().to_string(), Fidelity::Syntax);
    }

    // Collect all symbols across parsed files
    let mut before_symbols: Vec<ExtractedSymbol> = Vec::new();
    for pf in before_parsed.values() {
        before_symbols.extend(pf.symbols.iter().cloned());
    }
    let mut after_symbols: Vec<ExtractedSymbol> = Vec::new();
    for pf in after_parsed.values() {
        after_symbols.extend(pf.symbols.iter().cloned());
    }

    // Deterministic entity matching
    let matched = match_entities(&before_symbols, &after_symbols, &renamed_files);

    let mut nodes: Vec<NodeDelta> = Vec::new();
    // Track which lines in each after/before file are covered by changed nodes (for conservation of diff)
    let mut covered_after_lines: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
    let mut covered_before_lines: HashMap<String, Vec<(usize, usize)>> = HashMap::new();

    for entry in matched {
        match entry {
            MatchedEntity::Matched {
                before_idx,
                after_idx,
                moved,
                renamed,
            } => {
                let b = &before_symbols[before_idx];
                let a = &after_symbols[after_idx];
                let b_pf = &before_parsed[&b.file];
                let a_pf = &after_parsed[&a.file];

                let b_text = slice_span(&b_pf.source, &b.span);
                let a_text = slice_span(&a_pf.source, &a.span);

                // Skip completely identical, unmoved, unrenamed symbols
                if !moved && !renamed && b_text == a_text {
                    continue;
                }

                let diff_res = diff_symbol_nodes(
                    &b_pf.tree,
                    &b_pf.source,
                    &b.span,
                    b.body_span.as_ref(),
                    &b.signature_text,
                    b.normalized_ast_hash,
                    &a_pf.tree,
                    &a_pf.source,
                    &a.span,
                    a.body_span.as_ref(),
                    &a.signature_text,
                    a.normalized_ast_hash,
                );

                let mut ops = Vec::new();
                if moved {
                    ops.push(EditOp::Moved);
                }
                if renamed {
                    ops.push(EditOp::Renamed);
                }
                if b.visibility != a.visibility {
                    ops.push(EditOp::VisibilityChanged);
                }
                for op in diff_res.ops {
                    // Don't attach CosmeticOnly if the symbol was moved/renamed/visibility-changed
                    if op == EditOp::CosmeticOnly && !ops.is_empty() {
                        continue;
                    }
                    if !ops.contains(&op) {
                        ops.push(op);
                    }
                }

                let mut related_ids = BTreeMap::new();
                if moved || renamed {
                    related_ids.insert("before_id".to_string(), b.canonical_id());
                }

                let recommended_view = if ops.iter().all(|op| {
                    matches!(op, EditOp::Moved | EditOp::Renamed | EditOp::CosmeticOnly)
                }) {
                    RecommendedView::Collapsed
                } else {
                    diff_res.recommended_view
                };

                covered_before_lines
                    .entry(b.file.clone())
                    .or_default()
                    .push((b.span.start_line, b.span.end_line));
                covered_after_lines
                    .entry(a.file.clone())
                    .or_default()
                    .push((a.span.start_line, a.span.end_line));

                nodes.push(NodeDelta {
                    handle: String::new(),
                    id: a.canonical_id(),
                    kind: a.kind,
                    subkind: a.subkind.clone(),
                    name: a.name.clone(),
                    qualified_name: a.qualified_name.clone(),
                    visibility: a.visibility,
                    role: NodeRole::Changed,
                    ops,
                    related_ids,
                    preservation_ratio: Some(diff_res.preservation_ratio),
                    fragmentation: Some(diff_res.fragmentation),
                    recommended_view,
                    before_span: Some(b.span.clone()),
                    after_span: Some(a.span.clone()),
                    structural_hunks: diff_res.structural_hunks,
                    text_diff: Some(diff_res.text_diff),
                });
            }
            MatchedEntity::Created {
                after_idx,
                extracted_from,
            } => {
                let a = &after_symbols[after_idx];
                let a_pf = &after_parsed[&a.file];
                let a_text = slice_span(&a_pf.source, &a.span);
                let diff = unified_diff(&a.file, &a.file, "", a_text, 1, a.span.start_line);

                let mut ops = vec![EditOp::Created];
                let mut related_ids = BTreeMap::new();
                if let Some(src_idx) = extracted_from {
                    ops.push(EditOp::ExtractedFrom);
                    related_ids.insert(
                        "extracted_from".to_string(),
                        before_symbols[src_idx].canonical_id(),
                    );
                }

                covered_after_lines
                    .entry(a.file.clone())
                    .or_default()
                    .push((a.span.start_line, a.span.end_line));

                nodes.push(NodeDelta {
                    handle: String::new(),
                    id: a.canonical_id(),
                    kind: a.kind,
                    subkind: a.subkind.clone(),
                    name: a.name.clone(),
                    qualified_name: a.qualified_name.clone(),
                    visibility: a.visibility,
                    role: NodeRole::Changed,
                    ops,
                    related_ids,
                    preservation_ratio: None,
                    fragmentation: None,
                    recommended_view: RecommendedView::TextDiff,
                    before_span: None,
                    after_span: Some(a.span.clone()),
                    structural_hunks: Vec::new(),
                    text_diff: Some(diff),
                });
            }
            MatchedEntity::Deleted {
                before_idx,
                consolidated_into,
            } => {
                let b = &before_symbols[before_idx];
                let b_pf = &before_parsed[&b.file];
                let b_text = slice_span(&b_pf.source, &b.span);
                let diff = unified_diff(&b.file, &b.file, b_text, "", b.span.start_line, 1);

                covered_before_lines
                    .entry(b.file.clone())
                    .or_default()
                    .push((b.span.start_line, b.span.end_line));

                let mut related_ids = BTreeMap::new();
                if let Some(target_idx) = consolidated_into {
                    related_ids.insert(
                        "consolidated_into".to_string(),
                        after_symbols[target_idx].canonical_id(),
                    );
                }

                nodes.push(NodeDelta {
                    handle: String::new(),
                    id: b.canonical_id(),
                    kind: b.kind,
                    subkind: b.subkind.clone(),
                    name: b.name.clone(),
                    qualified_name: b.qualified_name.clone(),
                    visibility: b.visibility,
                    role: NodeRole::Changed,
                    ops: vec![EditOp::Deleted],
                    related_ids,
                    preservation_ratio: None,
                    fragmentation: None,
                    recommended_view: RecommendedView::TextDiff,
                    before_span: Some(b.span.clone()),
                    after_span: None,
                    structural_hunks: Vec::new(),
                    text_diff: Some(diff),
                });
            }
        }
    }

    // Compute edges (imports + import-scoped / intra-file calls + member_of)
    let edges = compute_edges(&before_parsed, &after_parsed, &renamed_files, &nodes);

    // Conservation of diff: check if any parsed file has changed lines outside all symbols & imports
    for cf in changed_files {
        let b_path = cf.before_path.as_deref().unwrap_or(&cf.path);
        let has_parsed = before_parsed.contains_key(b_path) || after_parsed.contains_key(&cf.path);
        if !has_parsed {
            continue;
        }
        let mut cov_a = covered_after_lines.get(&cf.path).cloned().unwrap_or_default();
        if let Some(apf) = after_parsed.get(&cf.path) {
            for imp in &apf.imports {
                cov_a.push((imp.span.start_line, imp.span.end_line));
            }
        }
        let mut cov_b = covered_before_lines.get(b_path).cloned().unwrap_or_default();
        if let Some(bpf) = before_parsed.get(b_path) {
            for imp in &bpf.imports {
                cov_b.push((imp.span.start_line, imp.span.end_line));
            }
        }

        if let Some(raw) = find_uncovered_hunk(cf, &cov_b, &cov_a) {
            unmapped_hunks.push(raw);
        }
    }

    // Sort nodes deterministically & assign handles (n1, n2, ...)
    nodes.sort_by(|a, b| a.id.cmp(&b.id));
    for (idx, n) in nodes.iter_mut().enumerate() {
        n.handle = format!("n{}", idx + 1);
    }

    // Cluster changed nodes into connected components
    let clusters = build_clusters(&nodes, &edges);

    Ok(SystemDelta {
        version: PROTOCOL_VERSION.to_string(),
        base_ref: base_ref.to_string(),
        head_ref: head_ref.to_string(),
        fidelity,
        nodes,
        edges,
        clusters,
        unmapped_hunks,
    })
}

fn compute_edges(
    before_parsed: &HashMap<String, ParsedFile>,
    after_parsed: &HashMap<String, ParsedFile>,
    renamed_files: &HashMap<String, String>,
    changed_nodes: &[NodeDelta],
) -> Vec<EdgeDelta> {
    let mut edges = Vec::new();
    let mut seen_edges = HashSet::new();

    // 1. Module import deltas
    let all_after_files: BTreeSet<&str> = after_parsed.keys().map(|s| s.as_str()).collect();
    let mut before_imports_by_file: HashMap<String, BTreeSet<String>> = HashMap::new();
    for (path, pf) in before_parsed {
        let mapped = renamed_files.get(path).cloned().unwrap_or_else(|| path.clone());
        let set = before_imports_by_file.entry(mapped).or_default();
        for imp in &pf.imports {
            set.insert(imp.source.clone());
        }
    }

    let mut after_imports_by_file: HashMap<String, BTreeSet<String>> = HashMap::new();
    for (path, pf) in after_parsed {
        let set = after_imports_by_file.entry(path.clone()).or_default();
        for imp in &pf.imports {
            set.insert(imp.source.clone());
        }
    }

    let mut union_files: BTreeSet<String> = before_imports_by_file.keys().cloned().collect();
    union_files.extend(after_imports_by_file.keys().cloned());

    for file in &union_files {
        let b_set = before_imports_by_file.get(file);
        let a_set = after_imports_by_file.get(file);
        let empty = BTreeSet::new();
        let b_set = b_set.unwrap_or(&empty);
        let a_set = a_set.unwrap_or(&empty);

        for imp in a_set.difference(b_set) {
            let key = (
                format!("mod:{file}"),
                format!("mod:{imp}"),
                EdgeKind::Imports,
                EdgeChange::Added,
            );
            if seen_edges.insert(key.clone()) {
                edges.push(EdgeDelta {
                    from: key.0,
                    to: key.1,
                    kind: EdgeKind::Imports,
                    change: EdgeChange::Added,
                    resolution: Resolution::Exact,
                });
            }
        }
        for imp in b_set.difference(a_set) {
            let key = (
                format!("mod:{file}"),
                format!("mod:{imp}"),
                EdgeKind::Imports,
                EdgeChange::Removed,
            );
            if seen_edges.insert(key.clone()) {
                edges.push(EdgeDelta {
                    from: key.0,
                    to: key.1,
                    kind: EdgeKind::Imports,
                    change: EdgeChange::Removed,
                    resolution: Resolution::Exact,
                });
            }
        }
    }

    // 2. Intra-file & import-scoped cross-file call edges
    let after_sym_by_name = index_symbols_by_name(after_parsed);
    let before_sym_by_name = index_symbols_by_name(before_parsed);

    let before_call_edges = collect_scoped_call_edges(before_parsed, &before_sym_by_name, renamed_files);
    let after_call_edges = collect_scoped_call_edges(after_parsed, &after_sym_by_name, &HashMap::new());

    let changed_ids: HashSet<&str> = changed_nodes.iter().map(|n| n.id.as_str()).collect();

    for (from, to) in after_call_edges.difference(&before_call_edges) {
        if changed_ids.contains(from.as_str()) || changed_ids.contains(to.as_str()) {
            let key = (from.clone(), to.clone(), EdgeKind::Calls, EdgeChange::Added);
            if seen_edges.insert(key.clone()) {
                edges.push(EdgeDelta {
                    from: key.0,
                    to: key.1,
                    kind: EdgeKind::Calls,
                    change: EdgeChange::Added,
                    resolution: Resolution::Approximate,
                });
            }
        }
    }
    for (from, to) in before_call_edges.difference(&after_call_edges) {
        if changed_ids.contains(from.as_str()) || changed_ids.contains(to.as_str()) {
            let key = (from.clone(), to.clone(), EdgeKind::Calls, EdgeChange::Removed);
            if seen_edges.insert(key.clone()) {
                edges.push(EdgeDelta {
                    from: key.0,
                    to: key.1,
                    kind: EdgeKind::Calls,
                    change: EdgeChange::Removed,
                    resolution: Resolution::Approximate,
                });
            }
        }
    }
    // Preserved call edges between two changed nodes keep existing call chains intact in flows.
    for (from, to) in after_call_edges.intersection(&before_call_edges) {
        if changed_ids.contains(from.as_str()) && changed_ids.contains(to.as_str()) {
            let key = (
                from.clone(),
                to.clone(),
                EdgeKind::Calls,
                EdgeChange::UnchangedImpacted,
            );
            if seen_edges.insert(key.clone()) {
                edges.push(EdgeDelta {
                    from: key.0,
                    to: key.1,
                    kind: EdgeKind::Calls,
                    change: EdgeChange::UnchangedImpacted,
                    resolution: Resolution::Approximate,
                });
            }
        }
    }

    // 3. Intra-file & import-scoped cross-file type-reference edges
    let after_types_by_name = index_type_symbols_by_name(after_parsed);
    let before_types_by_name = index_type_symbols_by_name(before_parsed);

    let before_type_edges =
        collect_scoped_type_ref_edges(before_parsed, &before_types_by_name, renamed_files);
    let after_type_edges =
        collect_scoped_type_ref_edges(after_parsed, &after_types_by_name, &HashMap::new());

    for (from, to) in after_type_edges.difference(&before_type_edges) {
        if changed_ids.contains(from.as_str()) || changed_ids.contains(to.as_str()) {
            let key = (
                from.clone(),
                to.clone(),
                EdgeKind::ReferencesType,
                EdgeChange::Added,
            );
            if seen_edges.insert(key.clone()) {
                edges.push(EdgeDelta {
                    from: key.0,
                    to: key.1,
                    kind: EdgeKind::ReferencesType,
                    change: EdgeChange::Added,
                    resolution: Resolution::Approximate,
                });
            }
        }
    }
    for (from, to) in before_type_edges.difference(&after_type_edges) {
        if changed_ids.contains(from.as_str()) || changed_ids.contains(to.as_str()) {
            let key = (
                from.clone(),
                to.clone(),
                EdgeKind::ReferencesType,
                EdgeChange::Removed,
            );
            if seen_edges.insert(key.clone()) {
                edges.push(EdgeDelta {
                    from: key.0,
                    to: key.1,
                    kind: EdgeKind::ReferencesType,
                    change: EdgeChange::Removed,
                    resolution: Resolution::Approximate,
                });
            }
        }
    }
    for (from, to) in after_type_edges.intersection(&before_type_edges) {
        if changed_ids.contains(from.as_str()) && changed_ids.contains(to.as_str()) {
            let key = (
                from.clone(),
                to.clone(),
                EdgeKind::ReferencesType,
                EdgeChange::UnchangedImpacted,
            );
            if seen_edges.insert(key.clone()) {
                edges.push(EdgeDelta {
                    from: key.0,
                    to: key.1,
                    kind: EdgeKind::ReferencesType,
                    change: EdgeChange::UnchangedImpacted,
                    resolution: Resolution::Approximate,
                });
            }
        }
    }

    // 4. `member_of` edges for changed methods (e.g. Rust impl methods or TS class methods)
    for file in all_after_files {
        if let Some(pf) = after_parsed.get(file) {
            for sym in &pf.symbols {
                if let Some(owner) = &sym.owner_name {
                    let sym_id = sym.canonical_id();
                    if changed_ids.contains(sym_id.as_str()) {
                        let owner_id = format!("sym:{file}#{owner}");
                        let key = (sym_id, owner_id, EdgeKind::MemberOf, EdgeChange::UnchangedImpacted);
                        if seen_edges.insert(key.clone()) {
                            edges.push(EdgeDelta {
                                from: key.0,
                                to: key.1,
                                kind: EdgeKind::MemberOf,
                                change: EdgeChange::UnchangedImpacted,
                                resolution: Resolution::Exact,
                            });
                        }
                    }
                }
            }
        }
    }

    edges
}

fn index_symbols_by_name(parsed: &HashMap<String, ParsedFile>) -> HashMap<String, Vec<(String, String)>> {
    let mut map: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for (file, pf) in parsed {
        for sym in &pf.symbols {
            map.entry(sym.name.clone())
                .or_default()
                .push((file.clone(), sym.canonical_id()));
        }
    }
    map
}

fn index_type_symbols_by_name(
    parsed: &HashMap<String, ParsedFile>,
) -> HashMap<String, Vec<(String, String)>> {
    let mut map: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for (file, pf) in parsed {
        for sym in &pf.symbols {
            if matches!(sym.kind, topos_protocol::NodeKind::Type | topos_protocol::NodeKind::Class)
            {
                map.entry(sym.name.clone())
                    .or_default()
                    .push((file.clone(), sym.canonical_id()));
            }
        }
    }
    map
}

/// Resolves type references strictly within the same file OR to files explicitly referenced by imports.
fn collect_scoped_type_ref_edges(
    parsed: &HashMap<String, ParsedFile>,
    type_sym_by_name: &HashMap<String, Vec<(String, String)>>,
    renamed_files: &HashMap<String, String>,
) -> BTreeSet<(String, String)> {
    let mut edges = BTreeSet::new();

    for (file, pf) in parsed {
        let import_strings: Vec<&str> = pf.imports.iter().map(|i| i.source.as_str()).collect();
        for tref in &pf.type_refs {
            let Some(consumer_id) = &tref.enclosing_symbol else {
                continue;
            };
            let Some(targets) = type_sym_by_name.get(&tref.type_name) else {
                continue;
            };

            let consumer_id = if let Some(new_file) = renamed_files.get(file) {
                consumer_id.replacen(file, new_file, 1)
            } else {
                consumer_id.clone()
            };

            for (target_file, target_id) in targets {
                if *target_id == consumer_id {
                    continue;
                }
                let same_file = target_file == file;
                let imported = !same_file
                    && file_matches_imports(target_file, &tref.type_name, &import_strings);
                if same_file || imported {
                    let norm_target = if let Some(new_file) = renamed_files.get(target_file) {
                        target_id.replacen(target_file, new_file, 1)
                    } else {
                        target_id.clone()
                    };
                    edges.insert((consumer_id.clone(), norm_target));
                }
            }
        }
    }

    edges
}

/// Resolves calls strictly within the same file OR to files explicitly referenced by imports.
fn collect_scoped_call_edges(
    parsed: &HashMap<String, ParsedFile>,
    sym_by_name: &HashMap<String, Vec<(String, String)>>,
    renamed_files: &HashMap<String, String>,
) -> BTreeSet<(String, String)> {
    let mut edges = BTreeSet::new();

    for (file, pf) in parsed {
        let import_strings: Vec<&str> = pf.imports.iter().map(|i| i.source.as_str()).collect();
        for call in &pf.calls {
            let Some(caller_id) = &call.enclosing_symbol else {
                continue;
            };
            let Some(targets) = sym_by_name.get(&call.callee) else {
                continue;
            };

            // Normalize caller_id if file was renamed
            let caller_id = if let Some(new_file) = renamed_files.get(file) {
                caller_id.replacen(file, new_file, 1)
            } else {
                caller_id.clone()
            };

            for (target_file, target_id) in targets {
                if *target_id == caller_id {
                    continue;
                }
                let same_file = target_file == file;
                let imported = !same_file && file_matches_imports(target_file, &call.callee, &import_strings);
                if same_file || imported {
                    let norm_target = if let Some(new_file) = renamed_files.get(target_file) {
                        target_id.replacen(target_file, new_file, 1)
                    } else {
                        target_id.clone()
                    };
                    edges.insert((caller_id.clone(), norm_target));
                }
            }
        }
    }

    edges
}

fn build_clusters(nodes: &[NodeDelta], edges: &[EdgeDelta]) -> Vec<Cluster> {
    let changed: Vec<&NodeDelta> = nodes
        .iter()
        .filter(|n| n.role == NodeRole::Changed)
        .collect();
    if changed.is_empty() {
        return Vec::new();
    }

    let mut mechanical_ids = Vec::new();
    let mut substantive_ids = Vec::new();
    let node_map: HashMap<&str, &NodeDelta> = changed.iter().map(|n| (n.id.as_str(), *n)).collect();

    for n in &changed {
        let is_mech = n.ops.iter().all(|op| {
            matches!(op, EditOp::Moved | EditOp::Renamed | EditOp::CosmeticOnly)
        });
        if is_mech {
            mechanical_ids.push(n.id.clone());
        } else {
            substantive_ids.push(n.id.clone());
        }
    }

    // Build undirected adjacency among substantive changed nodes (from edges AND related_ids).
    // Guardrail: high fan-in hubs (called by >= 4 substantive changed nodes) don't bridge
    // unrelated flows into one mega-cluster; they remain focused core clusters while callers
    // still retain directed edges to them.
    let subst_set: HashSet<&str> = substantive_ids.iter().map(|s| s.as_str()).collect();
    let mut in_degree: HashMap<&str, usize> = HashMap::new();
    for edge in edges {
        if subst_set.contains(edge.from.as_str())
            && subst_set.contains(edge.to.as_str())
            && edge.from != edge.to
            && matches!(edge.kind, EdgeKind::Calls | EdgeKind::ReferencesType)
        {
            *in_degree.entry(edge.to.as_str()).or_insert(0) += 1;
        }
    }
    let hub_nodes: HashSet<&str> = in_degree
        .into_iter()
        .filter(|(_, deg)| *deg >= 4)
        .map(|(id, _)| id)
        .collect();

    let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
    for edge in edges {
        if subst_set.contains(edge.from.as_str()) && subst_set.contains(edge.to.as_str()) {
            if hub_nodes.contains(edge.to.as_str())
                && matches!(edge.kind, EdgeKind::Calls | EdgeKind::ReferencesType)
            {
                continue;
            }
            adj.entry(edge.from.as_str()).or_default().push(edge.to.as_str());
            adj.entry(edge.to.as_str()).or_default().push(edge.from.as_str());
        }
    }
    for n in &changed {
        if !subst_set.contains(n.id.as_str()) {
            continue;
        }
        for rel_id in n.related_ids.values() {
            if subst_set.contains(rel_id.as_str()) {
                adj.entry(n.id.as_str()).or_default().push(rel_id.as_str());
                adj.entry(rel_id.as_str()).or_default().push(n.id.as_str());
            }
        }
    }

    // Index added import edges per file so each cluster reports new cross-module dependencies.
    let mut added_imports_by_file: HashMap<&str, usize> = HashMap::new();
    for edge in edges {
        if edge.kind == EdgeKind::Imports && edge.change == EdgeChange::Added {
            let file = edge.from.strip_prefix("mod:").unwrap_or(&edge.from);
            *added_imports_by_file.entry(file).or_insert(0) += 1;
        }
    }

    // BFS connected components (initially excluding incoming edges to high fan-in hubs)
    let mut visited: HashSet<&str> = HashSet::new();
    let mut raw_comps: Vec<Vec<String>> = Vec::new();

    for id in &substantive_ids {
        if visited.contains(id.as_str()) {
            continue;
        }
        let mut comp = Vec::new();
        let mut queue = VecDeque::new();
        queue.push_back(id.as_str());
        visited.insert(id.as_str());

        while let Some(cur) = queue.pop_front() {
            comp.push(cur.to_string());
            if let Some(neighbors) = adj.get(cur) {
                for &nxt in neighbors {
                    if visited.insert(nxt) {
                        queue.push_back(nxt);
                    }
                }
            }
        }
        raw_comps.push(comp);
    }

    // Re-attach single-node hubs whose consumers all live inside ONE multi-node flow
    // (they don't bridge unrelated flows, so they belong in that flow's Shared Foundations).
    let mut comp_of: HashMap<String, usize> = HashMap::new();
    for (idx, comp) in raw_comps.iter().enumerate() {
        for nid in comp {
            comp_of.insert(nid.clone(), idx);
        }
    }

    for &hub_id in &hub_nodes {
        let Some(&hub_comp_idx) = comp_of.get(hub_id) else {
            continue;
        };
        if raw_comps[hub_comp_idx].len() != 1 {
            continue;
        }
        let mut consumer_comps: HashSet<usize> = HashSet::new();
        for edge in edges {
            if edge.to == hub_id
                && edge.from != hub_id
                && subst_set.contains(edge.from.as_str())
                && matches!(edge.kind, EdgeKind::Calls | EdgeKind::ReferencesType)
            {
                if let Some(&c_idx) = comp_of.get(edge.from.as_str()) {
                    if c_idx != hub_comp_idx {
                        consumer_comps.insert(c_idx);
                    }
                }
            }
        }
        if consumer_comps.len() == 1 {
            let target_idx = *consumer_comps.iter().next().unwrap();
            if raw_comps[target_idx].len() >= 2 {
                raw_comps[hub_comp_idx].clear();
                raw_comps[target_idx].push(hub_id.to_string());
                comp_of.insert(hub_id.to_string(), target_idx);
            }
        }
    }

    let mut clusters: Vec<Cluster> = Vec::new();
    for mut comp in raw_comps {
        if comp.is_empty() {
            continue;
        }
        comp.sort();

        let boundary_changes = comp
            .iter()
            .filter(|nid| {
                node_map.get(nid.as_str()).is_some_and(|n| {
                    n.visibility == Visibility::Public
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
            })
            .count();

        let category = if boundary_changes > 0 {
            ClusterCategory::Boundary
        } else {
            ClusterCategory::Logic
        };

        let cluster_files: HashSet<&str> = comp
            .iter()
            .filter_map(|nid| node_map.get(nid.as_str()))
            .filter_map(|n| n.after_span.as_ref().or(n.before_span.as_ref()))
            .map(|sp| sp.file.as_str())
            .collect();
        let added_cross_module_edges: usize = cluster_files
            .iter()
            .filter_map(|f| added_imports_by_file.get(f))
            .sum();

        let title = derive_cluster_title(&comp, &node_map, edges);

        clusters.push(Cluster {
            id: String::new(),
            title,
            category,
            stats: ClusterStats {
                changed_nodes: comp.len(),
                boundary_changes,
                impacted_unchanged_callers: 0,
                added_cross_module_edges,
            },
            node_ids: comp,
        });
    }

    // Sort clusters: Boundary first, then Logic (largest first)
    clusters.sort_by(|a, b| {
        a.category
            .cmp(&b.category)
            .then_with(|| b.stats.changed_nodes.cmp(&a.stats.changed_nodes))
    });

    if !mechanical_ids.is_empty() {
        mechanical_ids.sort();
        clusters.push(Cluster {
            id: String::new(),
            title: "Mechanical & Cosmetic".to_string(),
            category: ClusterCategory::Mechanical,
            stats: ClusterStats {
                changed_nodes: mechanical_ids.len(),
                ..Default::default()
            },
            node_ids: mechanical_ids,
        });
    }

    for (i, c) in clusters.iter_mut().enumerate() {
        c.id = format!("c{}", i + 1);
    }

    clusters
}

fn derive_cluster_title(
    comp: &[String],
    node_map: &HashMap<&str, &NodeDelta>,
    edges: &[EdgeDelta],
) -> String {
    if comp.is_empty() {
        return "Changed group".to_string();
    }
    if comp.len() == 1 {
        return node_map
            .get(comp[0].as_str())
            .map(|n| n.qualified_name.clone())
            .unwrap_or_else(|| "Changed group".to_string());
    }

    let comp_set: HashSet<&str> = comp.iter().map(|s| s.as_str()).collect();
    let mut in_deg: HashMap<&str, usize> = HashMap::new();
    let mut out_deg: HashMap<&str, usize> = HashMap::new();
    let mut directed_edges: Vec<(&str, &str)> = Vec::new();

    for e in edges {
        if !comp_set.contains(e.from.as_str()) || !comp_set.contains(e.to.as_str()) || e.from == e.to {
            continue;
        }
        if matches!(e.kind, EdgeKind::Calls | EdgeKind::ReferencesType) {
            *out_deg.entry(e.from.as_str()).or_insert(0) += 1;
            *in_deg.entry(e.to.as_str()).or_insert(0) += 1;
            directed_edges.push((e.from.as_str(), e.to.as_str()));
        } else if e.kind == EdgeKind::MemberOf {
            *out_deg.entry(e.to.as_str()).or_insert(0) += 1;
            *in_deg.entry(e.from.as_str()).or_insert(0) += 1;
            directed_edges.push((e.to.as_str(), e.from.as_str()));
        }
    }

    // Shape 1: Tiny 2-symbol flow -> `caller → callee`
    if comp.len() == 2 {
        if let Some(&(from, to)) = directed_edges.first() {
            if let (Some(a), Some(b)) = (node_map.get(from), node_map.get(to)) {
                return format!("{} → {}", a.qualified_name, b.qualified_name);
            }
        }
        let names: Vec<&str> = comp
            .iter()
            .filter_map(|id| node_map.get(id.as_str()).map(|n| n.qualified_name.as_str()))
            .collect();
        return names.join(", ");
    }

    let node_churn = |n: &NodeDelta| -> usize {
        if let Some(diff) = &n.text_diff {
            diff.lines()
                .filter(|l| {
                    (l.starts_with('+') && !l.starts_with("+++"))
                        || (l.starts_with('-') && !l.starts_with("---"))
                })
                .count()
        } else {
            n.after_span
                .as_ref()
                .map(|s| s.end_line.saturating_sub(s.start_line) + 1)
                .unwrap_or(1)
        }
    };

    let nodes: Vec<&NodeDelta> = comp
        .iter()
        .filter_map(|id| node_map.get(id.as_str()).copied())
        .collect();

    let mut roots: Vec<&NodeDelta> = nodes
        .iter()
        .copied()
        .filter(|n| in_deg.get(n.id.as_str()).copied().unwrap_or(0) == 0)
        .collect();
    roots.sort_by(|a, b| {
        let score = |n: &NodeDelta| {
            let out = out_deg.get(n.id.as_str()).copied().unwrap_or(0);
            let pub_bonus = if n.visibility == Visibility::Public { 3 } else { 0 };
            (out * 4 + pub_bonus, node_churn(n))
        };
        score(b)
            .cmp(&score(a))
            .then_with(|| a.qualified_name.cmp(&b.qualified_name))
    });

    let mut outgoing: HashMap<&str, Vec<&str>> = HashMap::new();
    for &(from, to) in &directed_edges {
        outgoing.entry(from).or_default().push(to);
    }

    fn reachable_from<'a>(
        start: &'a str,
        outgoing: &HashMap<&'a str, Vec<&'a str>>,
    ) -> HashSet<&'a str> {
        let mut seen = HashSet::new();
        let mut q = VecDeque::new();
        seen.insert(start);
        q.push_back(start);
        while let Some(cur) = q.pop_front() {
            if let Some(nexts) = outgoing.get(cur) {
                for &nxt in nexts {
                    if seen.insert(nxt) {
                        q.push_back(nxt);
                    }
                }
            }
        }
        seen
    }

    // Shape 2: Fan-in flow (2+ independent roots converging on a shared hub) -> `hub ← root1, root2 (+N)`
    let top_hub = nodes
        .iter()
        .copied()
        .filter(|n| in_deg.get(n.id.as_str()).copied().unwrap_or(0) >= 2)
        .max_by_key(|n| {
            let deg = in_deg.get(n.id.as_str()).copied().unwrap_or(0);
            (deg, node_churn(n), n.qualified_name.as_str())
        });

    let primary_root_reach = roots
        .first()
        .map(|r| reachable_from(r.id.as_str(), &outgoing).len())
        .unwrap_or(0);
    let is_convergent_fan_in = roots.len() >= 2
        && top_hub.is_some_and(|hub| {
            let hub_deg = in_deg.get(hub.id.as_str()).copied().unwrap_or(0);
            // Trigger for 3+ roots on a 3+ fan-in hub, OR 2+ roots when the top root doesn't dominate the cluster
            (roots.len() >= 3 && hub_deg >= 3)
                || (hub_deg >= 2 && primary_root_reach * 2 <= nodes.len())
        });

    if is_convergent_fan_in {
        if let Some(hub) = top_hub {
            let shown: Vec<&str> = roots
                .iter()
                .take(2)
                .map(|n| n.qualified_name.as_str())
                .collect();
            let extra = roots.len().saturating_sub(shown.len());
            return if extra > 0 {
                format!("{} ← {} (+{})", hub.qualified_name, shown.join(", "), extra)
            } else {
                format!("{} ← {}", hub.qualified_name, shown.join(", "))
            };
        }
    }

    // Shape 3: Top-down flow -> `entry → center1, center2` (only actual descendants of `entry`)
    let entry = roots.first().copied().or_else(|| {
        nodes.iter().copied().max_by_key(|n| {
            let out = out_deg.get(n.id.as_str()).copied().unwrap_or(0);
            let pub_bonus = if n.visibility == Visibility::Public { 3 } else { 0 };
            (out * 4 + pub_bonus, node_churn(n))
        })
    });

    let Some(entry) = entry else {
        return "Changed group".to_string();
    };

    let reachable = reachable_from(entry.id.as_str(), &outgoing);
    let mut centers: Vec<&NodeDelta> = nodes
        .iter()
        .copied()
        .filter(|n| n.id != entry.id && reachable.contains(n.id.as_str()))
        .collect();
    if centers.is_empty() {
        centers = nodes
            .iter()
            .copied()
            .filter(|n| n.id != entry.id)
            .collect();
    }
    centers.sort_by(|a, b| {
        let gravity = |n: &NodeDelta| -> usize {
            let out = out_deg.get(n.id.as_str()).copied().unwrap_or(0);
            let churn = node_churn(n).min(120);
            let pub_bonus = if n.visibility == Visibility::Public { 15 } else { 0 };
            let op_bonus = if n.ops.contains(&EditOp::Created)
                || n.ops.contains(&EditOp::BodyRewritten)
            {
                20
            } else {
                0
            };
            churn + out * 18 + pub_bonus + op_bonus
        };
        gravity(b)
            .cmp(&gravity(a))
            .then_with(|| a.qualified_name.cmp(&b.qualified_name))
    });

    let top_centers: Vec<&str> = centers
        .iter()
        .take(2)
        .map(|n| n.qualified_name.as_str())
        .collect();

    if top_centers.is_empty() {
        entry.qualified_name.clone()
    } else {
        format!("{} → {}", entry.qualified_name, top_centers.join(", "))
    }
}

fn make_raw_file_diff(cf: &ChangedFile, reason: &str) -> RawFileDiff {
    let before = cf.before_content.as_deref().unwrap_or("");
    let after = cf.after_content.as_deref().unwrap_or("");
    let b_path = cf.before_path.as_deref().unwrap_or(&cf.path);
    let diff = TextDiff::from_lines(before, after);
    let mut added = 0;
    let mut removed = 0;
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => added += 1,
            ChangeTag::Delete => removed += 1,
            ChangeTag::Equal => {}
        }
    }
    let unified = diff
        .unified_diff()
        .header(&format!("a/{b_path}"), &format!("b/{}", cf.path))
        .to_string();

    RawFileDiff {
        file: cf.path.clone(),
        reason: reason.to_string(),
        added_lines: added,
        removed_lines: removed,
        unified_diff: unified,
    }
}

fn find_uncovered_hunk(
    cf: &ChangedFile,
    covered_before: &[(usize, usize)],
    covered_after: &[(usize, usize)],
) -> Option<RawFileDiff> {
    let before = cf.before_content.as_deref().unwrap_or("");
    let after = cf.after_content.as_deref().unwrap_or("");
    let diff = TextDiff::from_lines(before, after);

    let mut uncovered_added = 0usize;
    let mut uncovered_removed = 0usize;
    let mut has_uncovered = false;

    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => {
                let line = change.new_index().unwrap_or(0) + 1;
                if !in_any_range(covered_after, line) && !is_ignorable_top_level_line(change.value())
                {
                    uncovered_added += 1;
                    has_uncovered = true;
                }
            }
            ChangeTag::Delete => {
                let line = change.old_index().unwrap_or(0) + 1;
                if !in_any_range(covered_before, line)
                    && !is_ignorable_top_level_line(change.value())
                {
                    uncovered_removed += 1;
                    has_uncovered = true;
                }
            }
            ChangeTag::Equal => {}
        }
    }

    if !has_uncovered {
        return None;
    }

    let b_path = cf.before_path.as_deref().unwrap_or(&cf.path);
    let unified = diff
        .unified_diff()
        .header(&format!("a/{b_path}"), &format!("b/{}", cf.path))
        .to_string();

    Some(RawFileDiff {
        file: cf.path.clone(),
        reason: "top_level_unmapped".to_string(),
        added_lines: uncovered_added,
        removed_lines: uncovered_removed,
        unified_diff: unified,
    })
}

fn in_any_range(ranges: &[(usize, usize)], line: usize) -> bool {
    ranges.iter().any(|&(s, e)| line >= s && line <= e)
}

fn is_ignorable_top_level_line(line: &str) -> bool {
    let t = line.trim();
    t.is_empty()
        || t == "{"
        || t == "}"
        || t.starts_with("//")
        || t.starts_with("/*")
        || t.starts_with('*')
        || t.starts_with("impl ")
}
