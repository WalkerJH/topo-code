use crate::semantic::{SemanticEnricher, SemanticResolution, apply_semantic_resolution};
use change_model::{
    EdgeChange, EdgeDelta, EdgeKind, EditOp, NodeKind, RecommendedView, Resolution, SymbolDelta,
    SymbolRole, SystemDelta,
};
use code_analysis::index::RepoIndex;
use code_analysis::lang::{
    ExtractedSymbol, call_matches_symbol, canonical_owner_name, type_ref_matches_symbol,
};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Maximum unchanged callers materialized as context nodes/edges per changed target.
/// Full impacted-caller counts remain in node, group, and file signals.
const MAX_UNCHANGED_CALLERS_PER_TARGET: usize = 512;
/// Maximum total unchanged-caller context edges materialized for one delta.
const MAX_UNCHANGED_CALLER_EDGES: usize = 2048;

/// Cached unchanged-caller enrichment contributions keyed by changed target node.
///
/// Contributions store only lightweight caller references; context nodes are materialized
/// from the index when applying, and only for callers that fit within the delta limits.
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
    /// Unique `(caller_id, kind)` contributions sorted by materialization order.
    contributions: Vec<EnrichmentContribution>,
}

#[derive(Clone)]
struct EnrichmentContribution {
    source_file: String,
    caller_id: String,
    kind: EdgeKind,
}

#[derive(Clone, Copy)]
struct ContributionRef<'a> {
    source_file: &'a str,
    caller_id: &'a str,
    target_id: &'a str,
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
            self.invalidate_all();
            return 0;
        }
        let changed_ids: HashSet<String> = delta
            .symbols
            .iter()
            .filter(|node| node.role == SymbolRole::Changed)
            .map(|node| node.id.clone())
            .collect();
        let semantic_resolution = semantic;

        let spec_by_id: HashMap<&str, &TargetSpec> = specs
            .iter()
            .map(|spec| (spec.target_id.as_str(), spec))
            .collect();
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

        let mut contributions: Vec<ContributionRef<'_>> = Vec::new();
        for cached in self.targets.values() {
            let target_id = cached.spec.target_id.as_str();
            for contribution in &cached.contributions {
                if !exclude_paths.contains(&contribution.source_file) {
                    contributions.push(ContributionRef {
                        source_file: &contribution.source_file,
                        caller_id: &contribution.caller_id,
                        target_id,
                        kind: contribution.kind,
                    });
                }
            }
        }
        contributions.sort_by(|a, b| {
            a.source_file
                .cmp(b.source_file)
                .then_with(|| edge_kind_rank(a.kind).cmp(&edge_kind_rank(b.kind)))
                .then_with(|| a.caller_id.cmp(b.caller_id))
                .then_with(|| a.target_id.cmp(b.target_id))
        });

        // Track full impacted-caller counts separately from the capped materialized edges so
        // signals and group stats stay accurate even when context expansion is truncated.
        let mut callers_per_changed: HashMap<String, HashSet<String>> = HashMap::new();
        for contribution in &contributions {
            callers_per_changed
                .entry(contribution.target_id.to_string())
                .or_default()
                .insert(contribution.caller_id.to_string());
        }

        let mut existing_symbol_ids: HashSet<String> =
            delta.symbols.iter().map(|n| n.id.clone()).collect();
        let mut existing_edges: HashSet<(String, String, EdgeKind, EdgeChange)> = delta
            .edges
            .iter()
            .map(|e| (e.from.clone(), e.to.clone(), e.kind, e.change))
            .collect();
        let mut context_nodes_by_id: BTreeMap<String, SymbolDelta> = BTreeMap::new();
        let mut new_edges: Vec<EdgeDelta> = Vec::new();
        let mut emitted_per_target: HashMap<&str, usize> = HashMap::new();
        let mut emitted_edges = 0usize;
        let mut truncated_targets: HashSet<String> = HashSet::new();

        for contribution in contributions {
            let edge_key = (
                contribution.caller_id.to_string(),
                contribution.target_id.to_string(),
                contribution.kind,
                EdgeChange::UnchangedImpacted,
            );
            let edge_exists = existing_edges.contains(&edge_key);
            if !edge_exists {
                let target_emitted = emitted_per_target
                    .get(contribution.target_id)
                    .copied()
                    .unwrap_or(0);
                if target_emitted >= MAX_UNCHANGED_CALLERS_PER_TARGET
                    || emitted_edges >= MAX_UNCHANGED_CALLER_EDGES
                {
                    truncated_targets.insert(contribution.target_id.to_string());
                    continue;
                }
            }
            if !existing_symbol_ids.contains(contribution.caller_id) {
                let Some(symbol) = index.symbol_by_canonical_id_in_file(
                    contribution.source_file,
                    contribution.caller_id,
                ) else {
                    continue;
                };
                existing_symbol_ids.insert(contribution.caller_id.to_string());
                context_nodes_by_id.insert(
                    contribution.caller_id.to_string(),
                    context_symbol_from_symbol(contribution.caller_id, symbol),
                );
            }
            if !edge_exists {
                existing_edges.insert(edge_key);
                new_edges.push(EdgeDelta {
                    from: contribution.caller_id.to_string(),
                    to: contribution.target_id.to_string(),
                    kind: contribution.kind,
                    change: EdgeChange::UnchangedImpacted,
                    resolution: Resolution::Approximate,
                });
                *emitted_per_target
                    .entry(contribution.target_id)
                    .or_insert(0) += 1;
                emitted_edges += 1;
            }
        }

        // Semantic edges may reference unchanged callers not found by the approximate
        // resolver. Materialize their context nodes so exact edges have valid endpoints.
        if let Some(resolution) = semantic_resolution {
            for edge in &resolution.edges {
                for endpoint in [&edge.from, &edge.to] {
                    if existing_symbol_ids.contains(endpoint) {
                        continue;
                    }
                    let Some((file, symbol)) = index.symbol_by_canonical_id(endpoint) else {
                        continue;
                    };
                    if exclude_paths.contains(&file.path) {
                        continue;
                    }
                    if existing_symbol_ids.insert(endpoint.clone()) {
                        context_nodes_by_id.insert(
                            endpoint.clone(),
                            context_symbol_from_symbol(endpoint, symbol),
                        );
                    }
                }
                if changed_ids.contains(&edge.to)
                    && edge.from != edge.to
                    && existing_symbol_ids.contains(&edge.from)
                {
                    callers_per_changed
                        .entry(edge.to.clone())
                        .or_default()
                        .insert(edge.from.clone());
                }
            }
        }

        let mut context_nodes: Vec<SymbolDelta> = context_nodes_by_id.into_values().collect();
        for (idx, node) in context_nodes.iter_mut().enumerate() {
            node.handle = format!("ctx{}", idx + 1);
        }

        delta.symbols.extend(context_nodes);
        delta.edges.extend(new_edges);

        if let Some(resolution) = semantic_resolution {
            apply_semantic_resolution(resolution, delta);
        }

        for group in &mut delta.groups {
            let mut unique_callers = HashSet::new();
            for symbol_id in &group.symbol_ids {
                if let Some(callers) = callers_per_changed.get(symbol_id) {
                    unique_callers.extend(callers.iter().cloned());
                }
            }
            group.stats.impacted_unchanged_callers = unique_callers.len();
        }
        if truncated_targets.is_empty() {
            crate::engine::finalize_delta_facts(delta);
        } else {
            callers_per_changed.retain(|target, _| truncated_targets.contains(target));
            crate::engine::finalize_delta_facts_with_caller_overrides(
                delta,
                Some(&callers_per_changed),
            );
        }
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
    for node in &delta.symbols {
        if node.role != SymbolRole::Changed {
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

fn context_symbol_from_symbol(caller_id: &str, symbol: &ExtractedSymbol) -> SymbolDelta {
    SymbolDelta {
        handle: String::new(),
        id: caller_id.to_string(),
        kind: symbol.kind,
        subkind: symbol.subkind.clone(),
        name: symbol.name.clone(),
        qualified_name: symbol.qualified_name.clone(),
        visibility: symbol.visibility,
        role: SymbolRole::Context,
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
    let mut seen: HashSet<(String, EdgeKind)> = HashSet::new();
    let call_candidates = index.candidate_files_for_names([spec.name.as_str()], []);
    for file in call_candidates {
        let import_strings: Vec<&str> = file.imports.iter().map(|i| i.source.as_str()).collect();
        let sym_by_id: HashMap<String, &ExtractedSymbol> =
            file.symbols.iter().map(|s| (s.canonical_id(), s)).collect();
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
            if !seen.insert((caller_id.clone(), EdgeKind::Calls)) {
                continue;
            }
            contributions.push(EnrichmentContribution {
                source_file: file.path.clone(),
                caller_id: caller_id.clone(),
                kind: EdgeKind::Calls,
            });
        }
    }
    if spec.is_type {
        let type_candidates = index.candidate_files_for_names([], [spec.name.as_str()]);
        for file in type_candidates {
            let import_strings: Vec<&str> =
                file.imports.iter().map(|i| i.source.as_str()).collect();
            let sym_by_id: HashMap<String, &ExtractedSymbol> =
                file.symbols.iter().map(|s| (s.canonical_id(), s)).collect();
            for tref in &file.type_refs {
                if tref.type_name != spec.name {
                    continue;
                }
                let Some(consumer_id) = &tref.enclosing_symbol else {
                    continue;
                };
                if !sym_by_id.contains_key(consumer_id) {
                    continue;
                }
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
                if !seen.insert((consumer_id.clone(), EdgeKind::ReferencesType)) {
                    continue;
                }
                contributions.push(EnrichmentContribution {
                    source_file: file.path.clone(),
                    caller_id: consumer_id.clone(),
                    kind: EdgeKind::ReferencesType,
                });
            }
        }
    }
    contributions.sort_by(|a, b| {
        a.source_file
            .cmp(&b.source_file)
            .then_with(|| edge_kind_rank(a.kind).cmp(&edge_kind_rank(b.kind)))
            .then_with(|| a.caller_id.cmp(&b.caller_id))
    });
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
    if !delta.symbols.iter().any(|n| n.role == SymbolRole::Changed) {
        return;
    }
    let mut exclude: HashSet<String> = HashSet::new();
    for n in &delta.symbols {
        if n.role == SymbolRole::Changed {
            if let Some(sp) = &n.after_span {
                exclude.insert(sp.file.clone());
            }
            if let Some(sp) = &n.before_span {
                exclude.insert(sp.file.clone());
            }
        }
    }
    for h in &delta.files {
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
            .symbols
            .iter()
            .filter(|node| node.role == SymbolRole::Changed)
            .map(|node| node.id.clone())
            .collect(),
    );
    let mut cache = EnrichmentCache::default();
    cache.apply(index, delta, exclude_paths, Some(&resolution));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::compute_delta_from_files;
    use change_model::SymbolSignal;
    use repo_git::{ChangedFile, FileStatus};
    use std::fs;
    use std::path::PathBuf;

    fn temp_repo(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "topo_code_enrich_test_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(dir.join("src")).unwrap();
        dir
    }

    fn changed_file(path: &str, before: &str, after: &str) -> ChangedFile {
        ChangedFile {
            path: path.to_string(),
            before_path: None,
            status: FileStatus::Modified,
            before_content: Some(before.to_string()),
            after_content: Some(after.to_string()),
        }
    }

    fn changed_symbol_signal(delta: &SystemDelta, name: &str) -> Option<usize> {
        delta
            .symbols
            .iter()
            .find(|n| n.role == SymbolRole::Changed && n.name == name)
            .and_then(|node| {
                node.signals.iter().find_map(|signal| match signal {
                    SymbolSignal::UnchangedCallerImpact { count } => Some(*count),
                    _ => None,
                })
            })
    }

    #[test]
    fn enrichment_deduplicates_call_sites_and_shared_callers_without_recomputing() {
        let repo = temp_repo("dedup");
        let api_before = "export function alpha(x: number) { return x + 1; }\n\
export function beta(x: number) { return x + 2; }\n";
        let api_after = "export function alpha(x: number) { return x + 10; }\n\
export function beta(x: number) { return x + 20; }\n";
        fs::write(repo.join("src/api.ts"), api_after).unwrap();
        fs::write(
            repo.join("src/callers.ts"),
            "import { alpha, beta } from './api';\n\
export function callerA() { return alpha(1) + alpha(2) + beta(1); }\n\
export function callerB() { return alpha(3) + beta(2); }\n",
        )
        .unwrap();
        let excluded: HashSet<String> = ["src/api.ts".to_string()].into_iter().collect();
        let index = RepoIndex::build(&repo, &excluded).unwrap();
        let files = [changed_file("src/api.ts", api_before, api_after)];

        let mut delta = compute_delta_from_files("HEAD", "working-tree", &files).unwrap();
        let mut cache = EnrichmentCache::default();
        assert_eq!(cache.apply(&index, &mut delta, &excluded, None), 2);

        // Two unique callers and two targets, regardless of repeated call sites.
        assert_eq!(
            delta
                .symbols
                .iter()
                .filter(|n| n.role == SymbolRole::Context)
                .count(),
            2
        );
        let unchanged_edges: Vec<_> = delta
            .edges
            .iter()
            .filter(|e| e.change == EdgeChange::UnchangedImpacted)
            .collect();
        assert_eq!(unchanged_edges.len(), 4);

        let cached_contributions: usize = cache
            .targets
            .values()
            .map(|target| target.contributions.len())
            .sum();
        assert_eq!(cached_contributions, 4);
        for target in cache.targets.values() {
            let mut keys: Vec<_> = target
                .contributions
                .iter()
                .map(|c| (c.caller_id.as_str(), c.kind))
                .collect();
            let total = keys.len();
            keys.sort_unstable();
            keys.dedup();
            assert_eq!(keys.len(), total, "duplicate cached contributions");
        }

        // Reapplying unchanged targets reuses the lightweight cache and does not grow it.
        let mut delta2 = compute_delta_from_files("HEAD", "working-tree", &files).unwrap();
        assert_eq!(cache.apply(&index, &mut delta2, &excluded, None), 0);
        let cached_after: usize = cache
            .targets
            .values()
            .map(|target| target.contributions.len())
            .sum();
        assert_eq!(cached_after, 4);

        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn enrichment_caps_materialized_callers_but_keeps_exact_counts() {
        let repo = temp_repo("cap");
        let api_before = "export function helper(x: number) { return x + 1; }\n";
        let api_after = "export function helper(x: number) { return x + 2; }\n";
        fs::write(repo.join("src/api.ts"), api_after).unwrap();
        let mut callers = String::from("import { helper } from './api';\n");
        for i in 0..(MAX_UNCHANGED_CALLERS_PER_TARGET + 40) {
            callers.push_str(&format!(
                "export function caller{i}() {{ return helper({i}); }}\n"
            ));
        }
        fs::write(repo.join("src/callers.ts"), callers).unwrap();
        let excluded: HashSet<String> = ["src/api.ts".to_string()].into_iter().collect();
        let index = RepoIndex::build(&repo, &excluded).unwrap();
        let files = [changed_file("src/api.ts", api_before, api_after)];

        let mut delta = compute_delta_from_files("HEAD", "working-tree", &files).unwrap();
        let mut cache = EnrichmentCache::default();
        cache.apply(&index, &mut delta, &excluded, None);

        let total_callers = MAX_UNCHANGED_CALLERS_PER_TARGET + 40;
        assert_eq!(
            delta
                .symbols
                .iter()
                .filter(|n| n.role == SymbolRole::Context)
                .count(),
            MAX_UNCHANGED_CALLERS_PER_TARGET
        );
        assert_eq!(
            delta
                .edges
                .iter()
                .filter(|e| e.change == EdgeChange::UnchangedImpacted)
                .count(),
            MAX_UNCHANGED_CALLERS_PER_TARGET
        );
        assert_eq!(changed_symbol_signal(&delta, "helper"), Some(total_callers));
        assert_eq!(
            delta.groups[0].stats.impacted_unchanged_callers,
            total_callers
        );
        assert!(delta.file_summaries.iter().any(|f| {
            f.signals
                .contains(&change_model::AggregateSignal::UnchangedCallerImpact {
                    count: total_callers,
                })
        }));

        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn enrichment_global_edge_cap_preserves_all_target_counts() {
        let repo = temp_repo("global_cap");
        let api_before = "export function a(x: number) { return x + 1; }\n\
export function b(x: number) { return x + 2; }\n\
export function c(x: number) { return x + 3; }\n\
export function d(x: number) { return x + 4; }\n\
export function e(x: number) { return x + 5; }\n";
        let api_after = "export function a(x: number) { return x + 11; }\n\
export function b(x: number) { return x + 12; }\n\
export function c(x: number) { return x + 13; }\n\
export function d(x: number) { return x + 14; }\n\
export function e(x: number) { return x + 15; }\n";
        fs::write(repo.join("src/api.ts"), api_after).unwrap();
        let callers_count = 500;
        let mut callers = String::from("import { a, b, c, d, e } from './api';\n");
        for i in 0..callers_count {
            callers.push_str(&format!(
                "export function caller{i}() {{ return a({i}) + b({i}) + c({i}) + d({i}) + e({i}); }}\n"
            ));
        }
        fs::write(repo.join("src/callers.ts"), callers).unwrap();
        let excluded: HashSet<String> = ["src/api.ts".to_string()].into_iter().collect();
        let index = RepoIndex::build(&repo, &excluded).unwrap();
        let files = [changed_file("src/api.ts", api_before, api_after)];

        let mut delta = compute_delta_from_files("HEAD", "working-tree", &files).unwrap();
        let mut cache = EnrichmentCache::default();
        cache.apply(&index, &mut delta, &excluded, None);

        assert_eq!(
            delta
                .edges
                .iter()
                .filter(|e| e.change == EdgeChange::UnchangedImpacted)
                .count(),
            MAX_UNCHANGED_CALLER_EDGES
        );
        for name in ["a", "b", "c", "d", "e"] {
            assert_eq!(
                changed_symbol_signal(&delta, name),
                Some(callers_count),
                "{name}"
            );
        }
        assert_eq!(
            delta.groups[0].stats.impacted_unchanged_callers,
            callers_count
        );

        let _ = fs::remove_dir_all(&repo);
    }
}
