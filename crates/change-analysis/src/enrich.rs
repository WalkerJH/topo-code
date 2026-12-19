use change_model::{
    EdgeChange, EdgeDelta, EdgeKind, EditOp, NodeDelta, NodeKind, NodeRole, RecommendedView,
    RelatedKind, Resolution, SystemDelta,
};
use code_analysis::index::RepoIndex;
use crate::semantic::{SemanticEnricher, SemanticResolution, apply_semantic_resolution};
use code_analysis::lang::{
    ExtractedSymbol, call_matches_symbol, canonical_owner_name, type_ref_matches_symbol,
};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Cached unchanged-caller enrichment contributions keyed by changed target node.
#[derive(Default)]
pub(crate) struct EnrichmentCache {
    targets: BTreeMap<String, CachedTarget>,
}

#[derive(Clone, PartialEq, Eq)]
struct TargetSpec {
    target_id: String,
    name: String,
    file: String,
    is_type: bool,
}

struct CachedTarget {
    spec: TargetSpec,
    contributions: Vec<EnrichmentContribution>,
}

#[derive(Clone)]
struct EnrichmentContribution {
    source_file: String,
    caller_id: String,
    caller_node: NodeDelta,
    target_id: String,
    kind: EdgeKind,
}

impl EnrichmentCache {
    pub(crate) fn invalidate_all(&mut self) {
        self.targets.clear();
    }

    pub(crate) fn invalidate_source_paths(&mut self, _paths: &[String]) {
        // A clean file that was previously silent can gain references to any target, so
        // source-path invalidation conservatively refreshes all target contributions.
        self.targets.clear();
    }

    /// Reconciles cached target contributions with the current changed nodes and applies
    /// unchanged-caller enrichment to `delta`. Returns the number of targets recomputed.
    pub(crate) fn apply(
        &mut self,
        index: &RepoIndex,
        delta: &mut SystemDelta,
        exclude_paths: &HashSet<String>,
        semantic: Option<&SemanticResolution>,
    ) -> usize {
        let specs = target_specs(delta);
        if specs.is_empty() {
            self.targets.clear();
            return 0;
        }
        let changed_ids: HashSet<String> = delta
            .nodes
            .iter()
            .filter(|node| node.role == NodeRole::Changed)
            .map(|node| node.id.clone())
            .collect();
        let semantic_resolution = semantic;

        let spec_by_id: HashMap<&str, &TargetSpec> =
            specs.iter().map(|spec| (spec.target_id.as_str(), spec)).collect();
        let removed_ids: Vec<String> = self
            .targets
            .keys()
            .filter(|id| !spec_by_id.contains_key(id.as_str()))
            .cloned()
            .collect();
        for id in removed_ids {
            self.targets.remove(&id);
        }

        let mut recomputed = 0usize;
        for spec in specs {
            let up_to_date = self
                .targets
                .get(&spec.target_id)
                .is_some_and(|cached| cached.spec == spec);
            if up_to_date {
                continue;
            }
            let contributions = compute_target_contributions(index, &spec);
            self.targets.insert(
                spec.target_id.clone(),
                CachedTarget {
                    spec,
                    contributions,
                },
            );
            recomputed += 1;
        }

        let mut contributions: Vec<&EnrichmentContribution> = Vec::new();
        for cached in self.targets.values() {
            for contribution in &cached.contributions {
                if !exclude_paths.contains(&contribution.source_file) {
                    contributions.push(contribution);
                }
            }
        }
        contributions.sort_by(|a, b| {
            a.source_file
                .cmp(&b.source_file)
                .then_with(|| edge_kind_rank(a.kind).cmp(&edge_kind_rank(b.kind)))
                .then_with(|| a.caller_id.cmp(&b.caller_id))
                .then_with(|| a.target_id.cmp(&b.target_id))
        });

        let mut existing_node_ids: HashSet<String> =
            delta.nodes.iter().map(|n| n.id.clone()).collect();
        let mut existing_edges: HashSet<(String, String, EdgeKind, EdgeChange)> = delta
            .edges
            .iter()
            .map(|e| (e.from.clone(), e.to.clone(), e.kind, e.change))
            .collect();
        let mut context_nodes_by_id: BTreeMap<String, NodeDelta> = BTreeMap::new();
        let mut new_edges: Vec<EdgeDelta> = Vec::new();
        let mut callers_per_changed: HashMap<String, HashSet<String>> = HashMap::new();

        for contribution in contributions {
            if existing_node_ids.insert(contribution.caller_id.clone()) {
                context_nodes_by_id
                    .insert(contribution.caller_id.clone(), contribution.caller_node.clone());
            }
            let edge_key = (
                contribution.caller_id.clone(),
                contribution.target_id.clone(),
                contribution.kind,
                EdgeChange::UnchangedImpacted,
            );
            if existing_edges.insert(edge_key) {
                new_edges.push(EdgeDelta {
                    from: contribution.caller_id.clone(),
                    to: contribution.target_id.clone(),
                    kind: contribution.kind,
                    change: EdgeChange::UnchangedImpacted,
                    resolution: Resolution::Approximate,
                });
            }
            callers_per_changed
                .entry(contribution.target_id.clone())
                .or_default()
                .insert(contribution.caller_id.clone());
        }

        // Semantic edges may reference unchanged callers not found by the approximate
        // resolver. Materialize their context nodes so exact edges have valid endpoints.
        if let Some(resolution) = semantic_resolution {
            for edge in &resolution.edges {
                for endpoint in [&edge.from, &edge.to] {
                    if existing_node_ids.contains(endpoint) {
                        continue;
                    }
                    let Some((file, symbol)) = index.symbol_by_canonical_id(endpoint) else {
                        continue;
                    };
                    if exclude_paths.contains(&file.path) {
                        continue;
                    }
                    if existing_node_ids.insert(endpoint.clone()) {
                        context_nodes_by_id.insert(
                            endpoint.clone(),
                            context_node_from_symbol(endpoint, symbol),
                        );
                    }
                }
                if changed_ids.contains(&edge.to) && edge.from != edge.to
                    && existing_node_ids.contains(&edge.from)
                {
                    callers_per_changed
                        .entry(edge.to.clone())
                        .or_default()
                        .insert(edge.from.clone());
                }
            }
        }

        let mut context_nodes: Vec<NodeDelta> =
            context_nodes_by_id.into_values().collect();
        for (idx, node) in context_nodes.iter_mut().enumerate() {
            node.handle = format!("ctx{}", idx + 1);
        }

        delta.nodes.extend(context_nodes);
        delta.edges.extend(new_edges);

        if let Some(resolution) = semantic_resolution {
            apply_semantic_resolution(resolution, delta);
        }

        for cluster in &mut delta.clusters {
            let mut unique_callers = HashSet::new();
            for node_id in &cluster.node_ids {
                if let Some(callers) = callers_per_changed.get(node_id) {
                    unique_callers.extend(callers.iter().cloned());
                }
            }
            cluster.stats.impacted_unchanged_callers = unique_callers.len();
        }
        crate::engine::finalize_delta_facts(delta);
        recomputed
    }
}

fn edge_kind_rank(kind: EdgeKind) -> u8 {
    match kind {
        EdgeKind::Calls => 0,
        EdgeKind::ReferencesType => 1,
        _ => 2,
    }
}

fn target_specs(delta: &SystemDelta) -> Vec<TargetSpec> {
    let mut specs = Vec::new();
    for node in &delta.nodes {
        if node.role != NodeRole::Changed {
            continue;
        }
        // Newly created symbols didn't exist before the diff and cannot have
        // pre-existing unchanged callers impacted by a breaking change.
        if node.before_span.is_none() || node.ops.contains(&EditOp::Created) {
            continue;
        }
        let file = node
            .after_span
            .as_ref()
            .or(node.before_span.as_ref())
            .map(|span| span.file.clone())
            .unwrap_or_default();
        if file.is_empty() {
            continue;
        }
        specs.push(TargetSpec {
            target_id: node.id.clone(),
            name: node.name.clone(),
            file,
            is_type: matches!(node.kind, NodeKind::Type | NodeKind::Class),
        });
    }
    specs
}

/// Returns unchanged candidate caller files that mention any changed target's name. These
/// candidates are used to pull diagnostics from open-file-only language servers (e.g.
/// `typescript-language-server`) after rename/delete operations.
pub fn unchanged_candidate_files(
    index: &RepoIndex,
    delta: &SystemDelta,
) -> std::collections::BTreeSet<String> {
    let mut files = std::collections::BTreeSet::new();
    for node in &delta.nodes {
        if node.role != NodeRole::Changed || node.ops.contains(&EditOp::Created) {
            continue;
        }
        let mut names: Vec<String> = vec![node.name.clone()];
        for rel in &node.related_symbols {
            if rel.kind == RelatedKind::BeforeId {
                if let Some((_, qualified)) = rel.id.rsplit_once(':') {
                    names.push(qualified.rsplit('.').next().unwrap_or(qualified).to_string());
                }
            }
        }
        let is_type = matches!(node.kind, NodeKind::Type | NodeKind::Class);
        for name in &names {
            for file in index.candidate_files_for_names([name.as_str()], []) {
                files.insert(file.path.clone());
            }
            if is_type {
                for file in index.candidate_files_for_names([], [name.as_str()]) {
                    files.insert(file.path.clone());
                }
            }
        }
    }
    files
}


fn context_node_from_symbol(caller_id: &str, symbol: &ExtractedSymbol) -> NodeDelta {
    NodeDelta {
        handle: String::new(),
        id: caller_id.to_string(),
        kind: symbol.kind,
        subkind: symbol.subkind.clone(),
        name: symbol.name.clone(),
        qualified_name: symbol.qualified_name.clone(),
        visibility: symbol.visibility,
        role: NodeRole::Context,
        ops: Vec::new(),
        signals: Vec::new(),
        related_symbols: Vec::new(),
        cross_refs: Vec::new(),
        preservation_ratio: None,
        fragmentation: None,
        recommended_view: RecommendedView::Collapsed,
        before_span: Some(symbol.span.clone()),
        after_span: Some(symbol.span.clone()),
        structural_hunks: None,
        text_diff: None,
    }
}

fn compute_target_contributions(
    index: &RepoIndex,
    spec: &TargetSpec,
) -> Vec<EnrichmentContribution> {
    let mut contributions = Vec::new();
    let call_candidates = index.candidate_files_for_names([spec.name.as_str()], []);
    for file in call_candidates {
        let import_strings: Vec<&str> = file.imports.iter().map(|i| i.source.as_str()).collect();
        let sym_by_id: HashMap<String, &ExtractedSymbol> = file
            .symbols
            .iter()
            .map(|s| (s.canonical_id(), s))
            .collect();
        for call in &file.calls {
            if call.callee != spec.name {
                continue;
            }
            let Some(caller_id) = &call.enclosing_symbol else {
                continue;
            };
            let Some(caller_sym) = sym_by_id.get(caller_id) else {
                continue;
            };
            if *caller_id == spec.target_id {
                continue;
            }
            let target_owner = canonical_owner_name(&spec.target_id);
            if !call_matches_symbol(
                &file.path,
                &spec.file,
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
            contributions.push(EnrichmentContribution {
                source_file: file.path.clone(),
                caller_id: caller_id.clone(),
                caller_node: context_node_from_symbol(caller_id, caller_sym),
                target_id: spec.target_id.clone(),
                kind: EdgeKind::Calls,
            });
        }
    }
    if spec.is_type {
        let type_candidates = index.candidate_files_for_names([], [spec.name.as_str()]);
        for file in type_candidates {
            let import_strings: Vec<&str> =
                file.imports.iter().map(|i| i.source.as_str()).collect();
            let sym_by_id: HashMap<String, &ExtractedSymbol> = file
                .symbols
                .iter()
                .map(|s| (s.canonical_id(), s))
                .collect();
            for tref in &file.type_refs {
                if tref.type_name != spec.name {
                    continue;
                }
                let Some(consumer_id) = &tref.enclosing_symbol else {
                    continue;
                };
                let Some(consumer_sym) = sym_by_id.get(consumer_id) else {
                    continue;
                };
                if *consumer_id == spec.target_id {
                    continue;
                }
                if !type_ref_matches_symbol(
                    &file.path,
                    &spec.file,
                    &tref.type_name,
                    &import_strings,
                    &index.package_roots,
                    file.lang,
                ) {
                    continue;
                }
                contributions.push(EnrichmentContribution {
                    source_file: file.path.clone(),
                    caller_id: consumer_id.clone(),
                    caller_node: context_node_from_symbol(consumer_id, consumer_sym),
                    target_id: spec.target_id.clone(),
                    kind: EdgeKind::ReferencesType,
                });
            }
        }
    }
    contributions
}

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
    let mut cache = EnrichmentCache::default();
    cache.apply(index, delta, exclude_paths, None);
}

/// Public helper for callers that have a prebuilt semantic enricher.
pub fn enrich_delta_with_enricher(
    index: &RepoIndex,
    delta: &mut SystemDelta,
    exclude_paths: &HashSet<String>,
    semantic: &dyn SemanticEnricher,
) {
    let resolution = semantic.resolve(
        &delta
            .nodes
            .iter()
            .filter(|node| node.role == NodeRole::Changed)
            .map(|node| node.id.clone())
            .collect(),
    );
    let mut cache = EnrichmentCache::default();
    cache.apply(index, delta, exclude_paths, Some(&resolution));
}
