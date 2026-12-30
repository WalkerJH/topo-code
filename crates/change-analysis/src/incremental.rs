use crate::ast_diff::{
    DeletedCallerData, compute_deleted_caller_data, score_extracted_body, slice_span,
};
use crate::engine::{
    PreparedInputs, assemble_delta, build_created_node, build_deleted_node_with_target_id,
    build_matched_node, collect_scoped_call_edges_for_file, collect_scoped_type_ref_edges_for_file,
    compute_import_edges, compute_member_of_edges, edge_deltas_from_sets, find_uncovered_hunk,
    make_related_symbol, prepare_inputs,
};
use crate::enrich::EnrichmentCache;
use crate::matcher::{match_cross_file_symbols, match_local_symbols};
use crate::semantic::{SemanticResolution, apply_semantic_resolution_to_edges};
use change_model::{
    EdgeKind, EditOp, Fidelity, FileDiff, NodeKind, RelatedKind, SymbolDelta, SymbolRole,
    SystemDelta,
};
use code_analysis::boundary::ContentHash;
use code_analysis::index::RepoIndex;
use code_analysis::lang::{ExtractedSymbol, ParsedFile, ensure_symbol_fingerprints};
use code_analysis::parsed::ParsedStateCache;
use repo_git::ChangedFile;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// Instrumentation for incremental updates, useful for verifying that untouched dirty files
/// and unaffected global stages are not recomputed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct IncrementalDeltaStats {
    pub files_reanalyzed_local: usize,
    pub cross_plan_recomputed: bool,
    pub cross_nodes_rebuilt: bool,
    pub edge_files_recomputed: usize,
    pub enrichment_targets_recomputed: usize,
}

#[derive(Clone)]
struct FileLocalAnalysis {
    before_symbols: Vec<ExtractedSymbol>,
    after_symbols: Vec<ExtractedSymbol>,
    local_nodes: Vec<SymbolDelta>,
    modified_local_pairs: Vec<(usize, usize)>,
    unmatched_before: Vec<usize>,
    unmatched_after: Vec<usize>,
    consolidation_eligible_after: Vec<usize>,
    cross_signature: u64,
}

struct FileState {
    changed: ChangedFile,
    before_parsed: Option<Arc<ParsedFile>>,
    after_parsed: Option<Arc<ParsedFile>>,
    before_hash: Option<String>,
    after_hash: Option<String>,
    fidelity_key: Option<String>,
    initial_files: Option<FileDiff>,
    local: FileLocalAnalysis,
}

impl FileState {
    fn before_path(&self) -> String {
        self.changed
            .before_path
            .clone()
            .unwrap_or_else(|| self.changed.path.clone())
    }
}

#[derive(Debug, Clone)]
struct SymbolRef {
    path: String,
    canonical_id: String,
    start_byte: usize,
    end_byte: usize,
}

impl SymbolRef {
    fn from_symbol(path: &str, symbol: &ExtractedSymbol) -> Self {
        Self {
            path: path.to_string(),
            canonical_id: symbol.canonical_id(),
            start_byte: symbol.span.start_byte,
            end_byte: symbol.span.end_byte,
        }
    }
}

#[derive(Debug, Clone)]
struct CrossMatchPlan {
    before: SymbolRef,
    after: SymbolRef,
    moved: bool,
    renamed: bool,
}

#[derive(Debug, Clone, Default)]
struct CrossPlan {
    matched: Vec<CrossMatchPlan>,
    deleted: Vec<(SymbolRef, Option<String>)>,
    created: Vec<SymbolRef>,
    involved_files: BTreeSet<String>,
    signature: u64,
}

struct CrossOutput {
    signature: u64,
    nodes: Vec<SymbolDelta>,
}

struct CrossCache {
    plan: CrossPlan,
    output: CrossOutput,
}

#[derive(Clone, Default)]
struct EdgeFileMeta {
    before_symbol_names: Vec<(String, String, String)>,
    after_symbol_names: Vec<(String, String, String)>,
    before_type_names: Vec<(String, String, String)>,
    after_type_names: Vec<(String, String, String)>,
    before_callees: BTreeSet<String>,
    after_callees: BTreeSet<String>,
    before_type_refs: BTreeSet<String>,
    after_type_refs: BTreeSet<String>,
}

#[derive(Clone, Default)]
struct EdgeFileEntry {
    meta: EdgeFileMeta,
    before_call_edges: BTreeSet<(String, String)>,
    after_call_edges: BTreeSet<(String, String)>,
    before_type_edges: BTreeSet<(String, String)>,
    after_type_edges: BTreeSet<(String, String)>,
}

#[derive(Default)]
struct EdgeSetTracker {
    counts: HashMap<(String, String), usize>,
    set: BTreeSet<(String, String)>,
}

impl EdgeSetTracker {
    fn add(&mut self, edges: &BTreeSet<(String, String)>) {
        for edge in edges {
            let count = self.counts.entry(edge.clone()).or_insert(0);
            if *count == 0 {
                self.set.insert(edge.clone());
            }
            *count += 1;
        }
    }

    fn remove(&mut self, edges: &BTreeSet<(String, String)>) {
        for edge in edges {
            let Some(count) = self.counts.get_mut(edge) else {
                continue;
            };
            *count -= 1;
            if *count == 0 {
                self.counts.remove(edge);
                self.set.remove(edge);
            }
        }
    }
}

#[derive(Default)]
struct EdgeCache {
    files: BTreeMap<String, EdgeFileEntry>,
    before_sym_by_name: HashMap<String, Vec<(String, String)>>,
    after_sym_by_name: HashMap<String, Vec<(String, String)>>,
    before_types_by_name: HashMap<String, Vec<(String, String)>>,
    after_types_by_name: HashMap<String, Vec<(String, String)>>,
    before_callees_rev: HashMap<String, BTreeSet<String>>,
    after_callees_rev: HashMap<String, BTreeSet<String>>,
    before_type_refs_rev: HashMap<String, BTreeSet<String>>,
    after_type_refs_rev: HashMap<String, BTreeSet<String>>,
    before_call_edges: EdgeSetTracker,
    after_call_edges: EdgeSetTracker,
    before_type_edges: EdgeSetTracker,
    after_type_edges: EdgeSetTracker,
}

#[derive(Default)]
struct EdgeState {
    cache: EdgeCache,
    pending_updated: BTreeSet<String>,
    pending_removed: BTreeSet<String>,
    context_signature: u64,
    initialized: bool,
}

/// Incremental working-tree delta session.
///
/// The session owns the current set of changed files and caches per-file local analysis,
/// crossing/edge metadata, and enrichment contributions. Callers upsert/remove changed files
/// and ask for a delta; only affected local and global stages are recomputed.
pub struct IncrementalDelta {
    base_ref: String,
    head_ref: String,
    package_roots: Vec<String>,
    files: BTreeMap<String, FileState>,
    edge_state: EdgeState,
    cross_cache: Option<CrossCache>,
    file_diff_cache: BTreeMap<String, (u64, Option<FileDiff>)>,
    enrichment: EnrichmentCache,
    pending_local_analyzed: usize,
    last_stats: IncrementalDeltaStats,
}

impl IncrementalDelta {
    pub fn new(
        base_ref: impl Into<String>,
        head_ref: impl Into<String>,
        package_roots: Vec<String>,
    ) -> Self {
        Self {
            base_ref: base_ref.into(),
            head_ref: head_ref.into(),
            package_roots,
            files: BTreeMap::new(),
            edge_state: EdgeState::default(),
            cross_cache: None,
            file_diff_cache: BTreeMap::new(),
            enrichment: EnrichmentCache::default(),
            pending_local_analyzed: 0,
            last_stats: IncrementalDeltaStats::default(),
        }
    }

    pub fn set_package_roots(&mut self, package_roots: Vec<String>) {
        if self.package_roots != package_roots {
            self.package_roots = package_roots;
            // Context signature check during edge sync invalidates all edge entries.
            self.enrichment.invalidate_all();
        }
    }

    pub fn upsert_file(&mut self, changed_file: ChangedFile, parse_cache: &mut ParsedStateCache) {
        let path = changed_file.path.clone();
        self.files.remove(&path);
        let state = analyze_file_state(changed_file, parse_cache);
        self.files.insert(path.clone(), state);
        self.edge_state.pending_removed.remove(&path);
        self.edge_state.pending_updated.insert(path);
        self.pending_local_analyzed += 1;
    }

    pub fn remove_file(&mut self, path: &str) {
        if self.files.remove(path).is_some() {
            self.edge_state.pending_updated.remove(path);
            self.edge_state.pending_removed.insert(path.to_string());
            self.file_diff_cache.remove(path);
        }
    }

    pub fn replace_files(
        &mut self,
        changed_files: &[ChangedFile],
        removed_paths: &[String],
        parse_cache: &mut ParsedStateCache,
    ) {
        for path in removed_paths {
            self.remove_file(path);
        }
        for cf in changed_files {
            self.upsert_file(cf.clone(), parse_cache);
        }
    }

    pub fn changed_files(&self) -> impl Iterator<Item = &ChangedFile> {
        self.files.values().map(|state| &state.changed)
    }

    pub fn contains_file(&self, path: &str) -> bool {
        self.files.contains_key(path)
    }

    /// Parsed-file cache entries referenced by the current changed-file states, grouped by path.
    pub fn live_parsed_hashes(&self) -> HashMap<String, HashSet<ContentHash>> {
        let mut live: HashMap<String, HashSet<ContentHash>> = HashMap::new();
        for state in self.files.values() {
            if let Some(hash) = state.before_hash.as_deref().and_then(ContentHash::from_hex) {
                live.entry(state.before_path()).or_default().insert(hash);
            }
            if let Some(hash) = state.after_hash.as_deref().and_then(ContentHash::from_hex) {
                live.entry(state.changed.path.clone())
                    .or_default()
                    .insert(hash);
            }
        }
        live
    }

    pub fn stats(&self) -> IncrementalDeltaStats {
        self.last_stats
    }

    /// Invalidates all cached unchanged-caller enrichment, e.g. after the repo index changed
    /// for a clean file.
    pub fn invalidate_enrichment(&mut self) {
        self.enrichment.invalidate_all();
    }

    /// Invalidates cached enrichment after source-path index updates. This conservatively
    /// refreshes all target contributions because a newly indexed file can reference any target.
    pub fn invalidate_enrichment_paths(&mut self, paths: &[String]) {
        self.enrichment.invalidate_source_paths(paths);
    }

    /// Computes the current unenriched `SystemDelta` plus lazy projection keys.
    pub fn compute_delta(&mut self) -> (SystemDelta, crate::projection::ProjectionKeys) {
        self.compute_delta_internal(None)
    }

    fn compute_delta_internal(
        &mut self,
        semantic: Option<&SemanticResolution>,
    ) -> (SystemDelta, crate::projection::ProjectionKeys) {
        let mut stats = IncrementalDeltaStats {
            files_reanalyzed_local: std::mem::take(&mut self.pending_local_analyzed),
            ..Default::default()
        };

        // 1. Synchronize per-source-file call/type edge caches.
        {
            let files = &self.files;
            let package_roots = &self.package_roots;
            let edge_state = &mut self.edge_state;
            let recomputed = sync_edge_cache(files, package_roots, edge_state);
            stats.edge_files_recomputed = recomputed;
        }

        // 2. Build/reuse cross-file matching plan and cross-file nodes.
        let global_cross_sig = cross_signature(&self.files);
        let cross_cache = match self.cross_cache.take() {
            Some(mut cache) if cache.plan.signature == global_cross_sig => {
                let out_sig = cross_output_signature(&cache.plan, &self.files);
                if cache.output.signature != out_sig {
                    cache.output = CrossOutput {
                        signature: out_sig,
                        nodes: build_cross_output(&self.files, &cache.plan),
                    };
                    stats.cross_nodes_rebuilt = true;
                }
                cache
            }
            _ => {
                stats.cross_plan_recomputed = true;
                stats.cross_nodes_rebuilt = true;
                let plan = build_cross_plan(&self.files);
                let out_sig = cross_output_signature(&plan, &self.files);
                let nodes = build_cross_output(&self.files, &plan);
                CrossCache {
                    plan,
                    output: CrossOutput {
                        signature: out_sig,
                        nodes,
                    },
                }
            }
        };
        self.cross_cache = Some(cross_cache);
        let cross_plan = &self.cross_cache.as_ref().unwrap().plan;
        let cross_nodes = &self.cross_cache.as_ref().unwrap().output.nodes;

        // 3. Combine cached local nodes with cross-file nodes, then apply extraction links.
        let mut nodes: Vec<SymbolDelta> = Vec::new();
        for state in self.files.values() {
            nodes.extend(state.local.local_nodes.iter().cloned());
        }
        nodes.extend(cross_nodes.iter().cloned());
        let extracted_from = compute_extracted_from(
            &self.files,
            cross_plan,
            &self.edge_state.cache.after_call_edges.set,
        );
        if !extracted_from.is_empty() {
            for node in &mut nodes {
                if node.ops.contains(&EditOp::Created) {
                    if let Some(caller_id) = extracted_from.get(&node.id) {
                        node.ops.push(EditOp::ExtractedFrom);
                        node.related_symbols.push(make_related_symbol(
                            RelatedKind::ExtractedFrom,
                            caller_id.clone(),
                        ));
                    }
                }
            }
        }

        // 4. Compute edges using cached per-file edge sets.
        let before_parsed_all: HashMap<String, Arc<ParsedFile>> = self
            .files
            .values()
            .filter_map(|state| {
                state
                    .before_parsed
                    .as_ref()
                    .map(|pf| (state.before_path(), Arc::clone(pf)))
            })
            .collect();
        let after_parsed_all: HashMap<String, Arc<ParsedFile>> = self
            .files
            .values()
            .filter_map(|state| {
                state
                    .after_parsed
                    .as_ref()
                    .map(|pf| (state.changed.path.clone(), Arc::clone(pf)))
            })
            .collect();
        let renamed_files = renamed_files_map(&self.files);
        let changed_ids: HashSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
        let mut edges = compute_import_edges(&before_parsed_all, &after_parsed_all, &renamed_files);
        edges.extend(edge_deltas_from_sets(
            &self.edge_state.cache.before_call_edges.set,
            &self.edge_state.cache.after_call_edges.set,
            &changed_ids,
            EdgeKind::Calls,
        ));
        edges.extend(edge_deltas_from_sets(
            &self.edge_state.cache.before_type_edges.set,
            &self.edge_state.cache.after_type_edges.set,
            &changed_ids,
            EdgeKind::ReferencesType,
        ));
        edges.extend(compute_member_of_edges(&after_parsed_all, &changed_ids));
        {
            let mut seen = HashSet::new();
            edges.retain(|e| seen.insert((e.from.clone(), e.to.clone(), e.kind, e.change)));
        }

        // 5. Conservation-of-diff hunks, caching per file by content + coverage signature.
        let mut covered_before: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
        let mut covered_after: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
        for node in &nodes {
            if let Some(span) = &node.before_span {
                covered_before
                    .entry(span.file.clone())
                    .or_default()
                    .push((span.start_line, span.end_line));
            }
            if let Some(span) = &node.after_span {
                covered_after
                    .entry(span.file.clone())
                    .or_default()
                    .push((span.start_line, span.end_line));
            }
        }

        let mut files = Vec::new();
        for state in self.files.values() {
            if let Some(raw) = &state.initial_files {
                files.push(raw.clone());
            }
        }
        let mut files_sorted: Vec<(&String, &FileState)> = self.files.iter().collect();
        files_sorted.sort_by(|a, b| a.0.cmp(b.0));
        for (path, state) in files_sorted {
            let b_path = state.before_path();
            let has_parsed = state.before_parsed.is_some() || state.after_parsed.is_some();
            if !has_parsed {
                continue;
            }
            let mut cov_a = covered_after.get(path).cloned().unwrap_or_default();
            if let Some(apf) = &state.after_parsed {
                for imp in &apf.imports {
                    cov_a.push((imp.span.start_line, imp.span.end_line));
                }
            }
            let mut cov_b = covered_before.get(&b_path).cloned().unwrap_or_default();
            if let Some(bpf) = &state.before_parsed {
                for imp in &bpf.imports {
                    cov_b.push((imp.span.start_line, imp.span.end_line));
                }
            }
            cov_a.sort_unstable();
            cov_b.sort_unstable();
            let sig = file_diff_signature(state, &cov_b, &cov_a);
            let cached = self
                .file_diff_cache
                .get(path)
                .filter(|(cached_sig, _)| *cached_sig == sig)
                .map(|(_, value)| value.clone());
            let hunk = match cached {
                Some(value) => value,
                None => {
                    let value = find_uncovered_hunk(&state.changed, &cov_b, &cov_a);
                    self.file_diff_cache
                        .insert(path.clone(), (sig, value.clone()));
                    value
                }
            };
            if let Some(raw) = hunk {
                files.push(raw);
            }
        }
        // Keep only cache entries for currently dirty paths.
        self.file_diff_cache
            .retain(|path, _| self.files.contains_key(path));

        // 6. Apply shared semantic resolution before assembly so exact edges participate in
        // grouping and finalization identically to changed-file edge construction. The
        // resolution is pre-computed by the caller outside this (locked) computation.
        let mut fidelity = fidelity_map(&self.files);
        if let Some(resolution) = semantic {
            let changed_id_refs: HashSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
            apply_semantic_resolution_to_edges(resolution, &mut edges, &changed_id_refs);
            for key in &resolution.language_keys {
                if fidelity.contains_key(key) {
                    fidelity.insert(key.clone(), Fidelity::Semantic);
                }
            }
        }

        // 7. Assemble and derive projection keys from current content hashes.
        let delta = assemble_delta(
            &self.base_ref,
            &self.head_ref,
            fidelity,
            nodes,
            edges,
            files,
            &self.package_roots,
        );
        let projection_keys = projection_keys_for_delta(&delta, &self.files);
        self.last_stats = stats;
        (delta, projection_keys)
    }

    /// Computes the current delta enriched with unchanged context callers from `index`.
    /// Incremental enrichment reuses per-target contributions and only recomputes changed
    /// targets; source-path exclusion changes are applied at assembly time.
    pub fn compute_delta_with_index(
        &mut self,
        index: &RepoIndex,
    ) -> (SystemDelta, crate::projection::ProjectionKeys) {
        let (mut delta, projection_keys) = self.compute_delta();
        let exclude = enrichment_exclude_paths(&delta);
        let targets = self.enrichment.apply(index, &mut delta, &exclude, None);
        self.last_stats.enrichment_targets_recomputed = targets;
        (delta, projection_keys)
    }

    /// Computes a snapshot delta with changed-file edge construction and unchanged-caller
    /// enrichment consuming a pre-resolved semantic resolution computed outside the cache lock.
    pub fn compute_delta_with_index_and_semantic(
        &mut self,
        index: &RepoIndex,
        semantic: Option<&SemanticResolution>,
    ) -> (SystemDelta, crate::projection::ProjectionKeys) {
        let (mut delta, projection_keys) = self.compute_delta_internal(semantic);
        let exclude = enrichment_exclude_paths(&delta);
        let targets = self.enrichment.apply(index, &mut delta, &exclude, semantic);
        self.last_stats.enrichment_targets_recomputed = targets;
        (delta, projection_keys)
    }
}

fn analyze_file_state(cf: ChangedFile, parse_cache: &mut ParsedStateCache) -> FileState {
    let prepared = prepare_inputs(std::slice::from_ref(&cf), parse_cache);
    let PreparedInputs {
        before_parsed,
        after_parsed,
        renamed_files: _,
        fidelity,
        files,
    } = prepared;
    let b_path = cf.before_path.clone().unwrap_or_else(|| cf.path.clone());
    let before_pf = before_parsed.get(&b_path).cloned();
    let after_pf = after_parsed.get(&cf.path).cloned();
    let fidelity_key = fidelity.keys().next().cloned();
    let initial_files = files.into_iter().next();
    let before_hash = before_pf
        .as_ref()
        .map(|pf| ContentHash::hash_bytes(pf.source.as_bytes()).to_hex());
    let after_hash = after_pf
        .as_ref()
        .map(|pf| ContentHash::hash_bytes(pf.source.as_bytes()).to_hex());
    let renamed = cf.before_path.as_deref().is_some_and(|old| old != cf.path);

    let mut before_symbols: Vec<ExtractedSymbol> = before_pf
        .as_ref()
        .map(|pf| pf.symbols.clone())
        .unwrap_or_default();
    let mut after_symbols: Vec<ExtractedSymbol> = after_pf
        .as_ref()
        .map(|pf| pf.symbols.clone())
        .unwrap_or_default();

    let local_matches = match_local_symbols(
        &mut before_symbols,
        &mut after_symbols,
        renamed,
        &cf.path,
        before_pf.as_deref(),
        after_pf.as_deref(),
    );
    let pass1_after: HashSet<usize> = local_matches
        .iter()
        .filter(|m| m.pass1)
        .map(|m| m.after_idx)
        .collect();
    let consolidation_eligible_after: Vec<usize> = after_symbols
        .iter()
        .enumerate()
        .filter(|(idx, sym)| {
            !pass1_after.contains(idx)
                && (sym.body_tokens.len() >= 4 || sym.body_ast_hash.is_some())
        })
        .map(|(idx, _)| idx)
        .collect();

    let matched_before: HashSet<usize> = local_matches.iter().map(|m| m.before_idx).collect();
    let matched_after: HashSet<usize> = local_matches.iter().map(|m| m.after_idx).collect();
    let unmatched_before: Vec<usize> = (0..before_symbols.len())
        .filter(|idx| !matched_before.contains(idx))
        .collect();
    let unmatched_after: Vec<usize> = (0..after_symbols.len())
        .filter(|idx| !matched_after.contains(idx))
        .collect();

    let mut local_nodes = Vec::new();
    let mut modified_local_pairs = Vec::new();
    for m in &local_matches {
        let (Some(b_pf), Some(a_pf)) = (before_pf.as_deref(), after_pf.as_deref()) else {
            continue;
        };
        if let Some(node) = build_matched_node(
            b_pf,
            a_pf,
            &mut before_symbols[m.before_idx],
            &mut after_symbols[m.after_idx],
            m.moved,
            m.renamed,
            false,
        ) {
            local_nodes.push(node);
        }
        let b = &before_symbols[m.before_idx];
        let a = &after_symbols[m.after_idx];
        if b.body_span.is_some()
            && a.body_span.is_some()
            && slice_span(&b_pf.source, &b.span) != slice_span(&a_pf.source, &a.span)
        {
            ensure_symbol_fingerprints(b_pf, &mut before_symbols[m.before_idx]);
            ensure_symbol_fingerprints(a_pf, &mut after_symbols[m.after_idx]);
            let b = &before_symbols[m.before_idx];
            let a = &after_symbols[m.after_idx];
            let same_normalized = b.normalized_ast_hash == a.normalized_ast_hash;
            let same_body = match (b.body_ast_hash, a.body_ast_hash) {
                (Some(bh), Some(ah)) => bh == ah,
                _ => false,
            };
            if !same_normalized && !same_body {
                modified_local_pairs.push((m.before_idx, m.after_idx));
            }
        }
    }

    let cross_signature = local_cross_signature(
        &before_symbols,
        &after_symbols,
        &unmatched_before,
        &unmatched_after,
        &consolidation_eligible_after,
    );

    FileState {
        changed: cf,
        before_parsed: before_pf,
        after_parsed: after_pf,
        before_hash,
        after_hash,
        fidelity_key,
        initial_files,
        local: FileLocalAnalysis {
            before_symbols,
            after_symbols,
            local_nodes,
            modified_local_pairs,
            unmatched_before,
            unmatched_after,
            consolidation_eligible_after,
            cross_signature,
        },
    }
}

fn hash_symbol(hasher: &mut DefaultHasher, symbol: &ExtractedSymbol) {
    symbol.file.hash(hasher);
    symbol.kind.hash(hasher);
    symbol.name.hash(hasher);
    symbol.qualified_name.hash(hasher);
    symbol.normalized_ast_hash.hash(hasher);
    symbol.body_ast_hash.hash(hasher);
    symbol.body_tokens.hash(hasher);
    symbol.span.start_byte.hash(hasher);
    symbol.span.end_byte.hash(hasher);
}

fn local_cross_signature(
    before_symbols: &[ExtractedSymbol],
    after_symbols: &[ExtractedSymbol],
    unmatched_before: &[usize],
    unmatched_after: &[usize],
    consolidation_eligible_after: &[usize],
) -> u64 {
    let mut hasher = DefaultHasher::new();
    for &idx in unmatched_before {
        hash_symbol(&mut hasher, &before_symbols[idx]);
    }
    hasher.write_u8(1);
    for &idx in unmatched_after {
        hash_symbol(&mut hasher, &after_symbols[idx]);
    }
    hasher.write_u8(2);
    for &idx in consolidation_eligible_after {
        hash_symbol(&mut hasher, &after_symbols[idx]);
    }
    hasher.finish()
}

fn cross_signature(files: &BTreeMap<String, FileState>) -> u64 {
    let mut hasher = DefaultHasher::new();
    for (path, state) in files {
        path.hash(&mut hasher);
        state.local.cross_signature.hash(&mut hasher);
    }
    hasher.finish()
}

fn build_cross_plan(files: &BTreeMap<String, FileState>) -> CrossPlan {
    let mut before_left_symbols: Vec<ExtractedSymbol> = Vec::new();
    let mut before_origins: Vec<(String, usize)> = Vec::new();
    let mut after_left_symbols: Vec<ExtractedSymbol> = Vec::new();
    let mut after_origins: Vec<(String, usize)> = Vec::new();
    let mut consolidation_candidates: Vec<&ExtractedSymbol> = Vec::new();

    for (path, state) in files {
        for &idx in &state.local.unmatched_before {
            before_left_symbols.push(state.local.before_symbols[idx].clone());
            before_origins.push((path.clone(), idx));
        }
        for &idx in &state.local.unmatched_after {
            after_left_symbols.push(state.local.after_symbols[idx].clone());
            after_origins.push((path.clone(), idx));
        }
        for &idx in &state.local.consolidation_eligible_after {
            consolidation_candidates.push(&state.local.after_symbols[idx]);
        }
    }

    let matches = match_cross_file_symbols(
        &before_left_symbols,
        &after_left_symbols,
        &consolidation_candidates,
    );
    let mut plan = CrossPlan {
        signature: cross_signature(files),
        ..Default::default()
    };

    for m in &matches.matched {
        let b_sym = &before_left_symbols[m.before_idx];
        let a_sym = &after_left_symbols[m.after_idx];
        let before = SymbolRef::from_symbol(&before_origins[m.before_idx].0, b_sym);
        let after = SymbolRef::from_symbol(&after_origins[m.after_idx].0, a_sym);
        plan.involved_files.insert(before.path.clone());
        plan.involved_files.insert(after.path.clone());
        plan.matched.push(CrossMatchPlan {
            before,
            after,
            moved: m.moved,
            renamed: m.renamed,
        });
    }
    for (b_idx, target_id) in &matches.deleted {
        let b_sym = &before_left_symbols[*b_idx];
        let before = SymbolRef::from_symbol(&before_origins[*b_idx].0, b_sym);
        plan.involved_files.insert(before.path.clone());
        plan.deleted.push((before, target_id.clone()));
    }
    for a_idx in &matches.created {
        let a_sym = &after_left_symbols[*a_idx];
        let after = SymbolRef::from_symbol(&after_origins[*a_idx].0, a_sym);
        plan.involved_files.insert(after.path.clone());
        plan.created.push(after);
    }
    plan
}

fn resolve_symbol<'a>(
    symbols: &'a [ExtractedSymbol],
    reference: &SymbolRef,
) -> Option<&'a ExtractedSymbol> {
    symbols.iter().find(|symbol| {
        symbol.canonical_id() == reference.canonical_id
            && symbol.span.start_byte == reference.start_byte
            && symbol.span.end_byte == reference.end_byte
    })
}

fn cross_output_signature(plan: &CrossPlan, files: &BTreeMap<String, FileState>) -> u64 {
    let mut hasher = DefaultHasher::new();
    plan.signature.hash(&mut hasher);
    for path in &plan.involved_files {
        path.hash(&mut hasher);
        if let Some(state) = files.get(path) {
            state.before_hash.hash(&mut hasher);
            state.after_hash.hash(&mut hasher);
            state.changed.status.hash_for_signature(&mut hasher);
        }
    }
    hasher.finish()
}

trait FileStatusHash {
    fn hash_for_signature(&self, hasher: &mut DefaultHasher);
}

impl FileStatusHash for repo_git::FileStatus {
    fn hash_for_signature(&self, hasher: &mut DefaultHasher) {
        (*self as u8).hash(hasher);
    }
}

fn build_cross_output(files: &BTreeMap<String, FileState>, plan: &CrossPlan) -> Vec<SymbolDelta> {
    let mut nodes = Vec::new();
    for matched in &plan.matched {
        let (Some(before_state), Some(after_state)) = (
            files.get(&matched.before.path),
            files.get(&matched.after.path),
        ) else {
            continue;
        };
        let (Some(b_pf), Some(a_pf)) = (
            before_state.before_parsed.as_ref(),
            after_state.after_parsed.as_ref(),
        ) else {
            continue;
        };
        let (Some(b_sym), Some(a_sym)) = (
            resolve_symbol(&before_state.local.before_symbols, &matched.before),
            resolve_symbol(&after_state.local.after_symbols, &matched.after),
        ) else {
            continue;
        };
        let mut b_clone = b_sym.clone();
        let mut a_clone = a_sym.clone();
        if let Some(node) = build_matched_node(
            b_pf,
            a_pf,
            &mut b_clone,
            &mut a_clone,
            matched.moved,
            matched.renamed,
            false,
        ) {
            nodes.push(node);
        }
    }
    for (before_ref, target_id) in &plan.deleted {
        let Some(state) = files.get(&before_ref.path) else {
            continue;
        };
        let Some(pf) = state.before_parsed.as_ref() else {
            continue;
        };
        let Some(symbol) = resolve_symbol(&state.local.before_symbols, before_ref) else {
            continue;
        };
        nodes.push(build_deleted_node_with_target_id(
            symbol,
            pf,
            target_id.clone(),
            false,
        ));
    }
    for after_ref in &plan.created {
        let Some(state) = files.get(&after_ref.path) else {
            continue;
        };
        let Some(pf) = state.after_parsed.as_ref() else {
            continue;
        };
        let Some(symbol) = resolve_symbol(&state.local.after_symbols, after_ref) else {
            continue;
        };
        nodes.push(build_created_node(symbol, pf, None, false));
    }
    nodes
}

struct CallerRef<'a> {
    before_symbol: &'a ExtractedSymbol,
    after_symbol: &'a ExtractedSymbol,
    before_pf: &'a ParsedFile,
    after_pf: &'a ParsedFile,
}

fn is_modified_caller(
    before_symbol: &ExtractedSymbol,
    after_symbol: &ExtractedSymbol,
    before_pf: &ParsedFile,
    after_pf: &ParsedFile,
) -> bool {
    if before_symbol.body_span.is_none() || after_symbol.body_span.is_none() {
        return false;
    }
    if slice_span(&before_pf.source, &before_symbol.span)
        == slice_span(&after_pf.source, &after_symbol.span)
    {
        return false;
    }
    if before_symbol.normalized_ast_hash != 0
        && before_symbol.normalized_ast_hash == after_symbol.normalized_ast_hash
    {
        return false;
    }
    if let (Some(bh), Some(ah)) = (before_symbol.body_ast_hash, after_symbol.body_ast_hash) {
        if bh == ah {
            return false;
        }
    }
    true
}

fn compute_extracted_from(
    files: &BTreeMap<String, FileState>,
    plan: &CrossPlan,
    after_call_edges: &BTreeSet<(String, String)>,
) -> HashMap<String, String> {
    let mut helper_refs: Vec<(&ExtractedSymbol, &ParsedFile)> = Vec::new();
    let mut candidate_helpers: HashSet<String> = HashSet::new();
    for after_ref in &plan.created {
        let Some(state) = files.get(&after_ref.path) else {
            continue;
        };
        let Some(pf) = state.after_parsed.as_ref() else {
            continue;
        };
        let Some(symbol) = resolve_symbol(&state.local.after_symbols, after_ref) else {
            continue;
        };
        if matches!(symbol.kind, NodeKind::Function | NodeKind::Method)
            && symbol.body_span.is_some()
        {
            candidate_helpers.insert(symbol.canonical_id());
            helper_refs.push((symbol, pf));
        }
    }
    if candidate_helpers.is_empty() {
        return HashMap::new();
    }

    let mut callers: Vec<CallerRef<'_>> = Vec::new();
    let mut modified_callers: HashMap<String, usize> = HashMap::new();
    for state in files.values() {
        let (Some(b_pf), Some(a_pf)) = (state.before_parsed.as_ref(), state.after_parsed.as_ref())
        else {
            continue;
        };
        for &(b_idx, a_idx) in &state.local.modified_local_pairs {
            let b_sym = &state.local.before_symbols[b_idx];
            let a_sym = &state.local.after_symbols[a_idx];
            if !is_modified_caller(b_sym, a_sym, b_pf, a_pf) {
                continue;
            }
            let idx = callers.len();
            modified_callers.insert(a_sym.canonical_id(), idx);
            callers.push(CallerRef {
                before_symbol: b_sym,
                after_symbol: a_sym,
                before_pf: b_pf,
                after_pf: a_pf,
            });
        }
    }
    for matched in &plan.matched {
        let (Some(b_state), Some(a_state)) = (
            files.get(&matched.before.path),
            files.get(&matched.after.path),
        ) else {
            continue;
        };
        let (Some(b_pf), Some(a_pf)) = (
            b_state.before_parsed.as_ref(),
            a_state.after_parsed.as_ref(),
        ) else {
            continue;
        };
        let (Some(b_sym), Some(a_sym)) = (
            resolve_symbol(&b_state.local.before_symbols, &matched.before),
            resolve_symbol(&a_state.local.after_symbols, &matched.after),
        ) else {
            continue;
        };
        if !is_modified_caller(b_sym, a_sym, b_pf, a_pf) {
            continue;
        }
        let idx = callers.len();
        modified_callers.insert(a_sym.canonical_id(), idx);
        callers.push(CallerRef {
            before_symbol: b_sym,
            after_symbol: a_sym,
            before_pf: b_pf,
            after_pf: a_pf,
        });
    }
    if modified_callers.is_empty() {
        return HashMap::new();
    }

    let mut callers_for_helper: HashMap<String, Vec<usize>> = HashMap::new();
    for (caller_id, callee_id) in after_call_edges {
        if !candidate_helpers.contains(callee_id) {
            continue;
        }
        if let Some(&caller_idx) = modified_callers.get(caller_id) {
            callers_for_helper
                .entry(callee_id.clone())
                .or_default()
                .push(caller_idx);
        }
    }
    if callers_for_helper.is_empty() {
        return HashMap::new();
    }

    let mut deleted_cache: HashMap<(String, usize, usize, String), Option<DeletedCallerData>> =
        HashMap::new();
    let mut extracted = HashMap::new();
    for (helper, helper_pf) in helper_refs {
        let helper_id = helper.canonical_id();
        let Some(caller_indices) = callers_for_helper.get(&helper_id) else {
            continue;
        };
        let mut best: Option<(f32, bool, bool, String, String)> = None;
        for &caller_idx in caller_indices {
            let caller = &callers[caller_idx];
            let cache_key = (
                caller.before_symbol.file.clone(),
                caller.before_symbol.span.start_byte,
                caller.before_symbol.span.end_byte,
                caller.after_symbol.canonical_id(),
            );
            let deleted_opt = deleted_cache.entry(cache_key).or_insert_with(|| {
                compute_deleted_caller_data(
                    caller.after_pf.lang.adapter(),
                    &caller.before_pf.tree,
                    &caller.before_pf.source,
                    &caller.before_symbol.span,
                    caller.before_symbol.body_span.as_ref(),
                    &caller.after_pf.tree,
                    &caller.after_pf.source,
                    &caller.after_symbol.span,
                    caller.after_symbol.body_span.as_ref(),
                )
            });
            let Some(deleted) = deleted_opt.as_ref() else {
                continue;
            };
            let Some(score) = score_extracted_body(
                helper_pf.lang.adapter(),
                deleted,
                &helper_pf.tree,
                &helper_pf.source,
                &helper.span,
                helper.body_span.as_ref(),
                &helper.body_tokens,
            ) else {
                continue;
            };
            let same_file = caller.after_symbol.file == helper.file;
            let same_owner = caller.after_symbol.owner_name.is_some()
                && caller.after_symbol.owner_name == helper.owner_name;
            let caller_cid = caller.after_symbol.canonical_id();
            let is_better = match &best {
                None => true,
                Some((best_score, best_sf, best_so, best_cid, _)) => {
                    if (score - best_score).abs() > 1e-4 {
                        score > *best_score
                    } else {
                        (same_file, same_owner, std::cmp::Reverse(&caller_cid))
                            > (*best_sf, *best_so, std::cmp::Reverse(best_cid))
                    }
                }
            };
            if is_better {
                best = Some((
                    score,
                    same_file,
                    same_owner,
                    caller_cid,
                    caller.after_symbol.canonical_id(),
                ));
            }
        }
        if let Some((_, _, _, _, caller_id)) = best {
            extracted.insert(helper_id, caller_id);
        }
    }
    extracted
}

fn build_edge_meta(state: &FileState) -> EdgeFileMeta {
    let b_path = state.before_path();
    let mut meta = EdgeFileMeta::default();
    if let Some(pf) = &state.before_parsed {
        for symbol in &pf.symbols {
            meta.before_symbol_names.push((
                symbol.name.clone(),
                b_path.clone(),
                symbol.canonical_id(),
            ));
            if matches!(symbol.kind, NodeKind::Type | NodeKind::Class) {
                meta.before_type_names.push((
                    symbol.name.clone(),
                    b_path.clone(),
                    symbol.canonical_id(),
                ));
            }
        }
        for call in &pf.calls {
            meta.before_callees.insert(call.callee.clone());
        }
        for tref in &pf.type_refs {
            meta.before_type_refs.insert(tref.type_name.clone());
        }
    }
    if let Some(pf) = &state.after_parsed {
        for symbol in &pf.symbols {
            let id = symbol.canonical_id();
            meta.after_symbol_names.push((
                symbol.name.clone(),
                state.changed.path.clone(),
                id.clone(),
            ));
            if matches!(symbol.kind, NodeKind::Type | NodeKind::Class) {
                meta.after_type_names
                    .push((symbol.name.clone(), state.changed.path.clone(), id));
            }
        }
        for call in &pf.calls {
            meta.after_callees.insert(call.callee.clone());
        }
        for tref in &pf.type_refs {
            meta.after_type_refs.insert(tref.type_name.clone());
        }
    }
    meta
}

fn add_name_entries(
    map: &mut HashMap<String, Vec<(String, String)>>,
    entries: &[(String, String, String)],
) {
    for (name, file, id) in entries {
        map.entry(name.clone())
            .or_default()
            .push((file.clone(), id.clone()));
    }
}

fn remove_name_entries(
    map: &mut HashMap<String, Vec<(String, String)>>,
    entries: &[(String, String, String)],
) {
    for (name, file, id) in entries {
        if let Some(values) = map.get_mut(name) {
            let value = (file.clone(), id.clone());
            if let Some(pos) = values.iter().position(|existing| existing == &value) {
                values.remove(pos);
            }
            if values.is_empty() {
                map.remove(name);
            }
        }
    }
}

fn add_reverse(map: &mut HashMap<String, BTreeSet<String>>, names: &BTreeSet<String>, path: &str) {
    for name in names {
        map.entry(name.clone())
            .or_default()
            .insert(path.to_string());
    }
}

fn remove_reverse(
    map: &mut HashMap<String, BTreeSet<String>>,
    names: &BTreeSet<String>,
    path: &str,
) {
    for name in names {
        if let Some(paths) = map.get_mut(name) {
            paths.remove(path);
            if paths.is_empty() {
                map.remove(name);
            }
        }
    }
}

fn meta_remove(cache: &mut EdgeCache, path: &str, entry: &EdgeFileEntry) {
    remove_name_entries(
        &mut cache.before_sym_by_name,
        &entry.meta.before_symbol_names,
    );
    remove_name_entries(&mut cache.after_sym_by_name, &entry.meta.after_symbol_names);
    remove_name_entries(
        &mut cache.before_types_by_name,
        &entry.meta.before_type_names,
    );
    remove_name_entries(&mut cache.after_types_by_name, &entry.meta.after_type_names);
    remove_reverse(
        &mut cache.before_callees_rev,
        &entry.meta.before_callees,
        path,
    );
    remove_reverse(
        &mut cache.after_callees_rev,
        &entry.meta.after_callees,
        path,
    );
    remove_reverse(
        &mut cache.before_type_refs_rev,
        &entry.meta.before_type_refs,
        path,
    );
    remove_reverse(
        &mut cache.after_type_refs_rev,
        &entry.meta.after_type_refs,
        path,
    );
    cache.before_call_edges.remove(&entry.before_call_edges);
    cache.after_call_edges.remove(&entry.after_call_edges);
    cache.before_type_edges.remove(&entry.before_type_edges);
    cache.after_type_edges.remove(&entry.after_type_edges);
}

fn meta_add(cache: &mut EdgeCache, path: &str, meta: EdgeFileMeta) {
    add_name_entries(&mut cache.before_sym_by_name, &meta.before_symbol_names);
    add_name_entries(&mut cache.after_sym_by_name, &meta.after_symbol_names);
    add_name_entries(&mut cache.before_types_by_name, &meta.before_type_names);
    add_name_entries(&mut cache.after_types_by_name, &meta.after_type_names);
    add_reverse(&mut cache.before_callees_rev, &meta.before_callees, path);
    add_reverse(&mut cache.after_callees_rev, &meta.after_callees, path);
    add_reverse(
        &mut cache.before_type_refs_rev,
        &meta.before_type_refs,
        path,
    );
    add_reverse(&mut cache.after_type_refs_rev, &meta.after_type_refs, path);
}

fn sorted_entries(values: Option<&Vec<(String, String)>>) -> Vec<(String, String)> {
    let mut out = values.cloned().unwrap_or_default();
    out.sort();
    out
}

fn renamed_files_map(files: &BTreeMap<String, FileState>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for state in files.values() {
        if let Some(old_path) = &state.changed.before_path {
            map.insert(old_path.clone(), state.changed.path.clone());
        }
    }
    map
}

fn edge_context_signature(
    package_roots: &[String],
    renamed_files: &HashMap<String, String>,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    package_roots.hash(&mut hasher);
    let mut renamed: Vec<(&String, &String)> = renamed_files.iter().collect();
    renamed.sort_by(|a, b| a.0.cmp(b.0));
    for (old, new) in renamed {
        old.hash(&mut hasher);
        new.hash(&mut hasher);
    }
    hasher.finish()
}

fn recompute_file_edges(
    files: &BTreeMap<String, FileState>,
    package_roots: &[String],
    renamed_files: &HashMap<String, String>,
    cache: &EdgeCache,
    path: &str,
) -> Option<EdgeFileEntry> {
    let state = files.get(path)?;
    let b_path = state.before_path();
    let before_call_edges = state
        .before_parsed
        .as_ref()
        .map(|pf| {
            collect_scoped_call_edges_for_file(
                &b_path,
                pf,
                &cache.before_sym_by_name,
                renamed_files,
                package_roots,
            )
        })
        .unwrap_or_default();
    let before_type_edges = state
        .before_parsed
        .as_ref()
        .map(|pf| {
            collect_scoped_type_ref_edges_for_file(
                &b_path,
                pf,
                &cache.before_types_by_name,
                renamed_files,
                package_roots,
            )
        })
        .unwrap_or_default();
    let after_call_edges = state
        .after_parsed
        .as_ref()
        .map(|pf| {
            collect_scoped_call_edges_for_file(
                path,
                pf,
                &cache.after_sym_by_name,
                &HashMap::new(),
                package_roots,
            )
        })
        .unwrap_or_default();
    let after_type_edges = state
        .after_parsed
        .as_ref()
        .map(|pf| {
            collect_scoped_type_ref_edges_for_file(
                path,
                pf,
                &cache.after_types_by_name,
                &HashMap::new(),
                package_roots,
            )
        })
        .unwrap_or_default();
    Some(EdgeFileEntry {
        meta: EdgeFileMeta::default(),
        before_call_edges,
        after_call_edges,
        before_type_edges,
        after_type_edges,
    })
}

fn sync_edge_cache(
    files: &BTreeMap<String, FileState>,
    package_roots: &[String],
    edge_state: &mut EdgeState,
) -> usize {
    let renamed_files = renamed_files_map(files);
    let context_sig = edge_context_signature(package_roots, &renamed_files);
    let mut force_all = false;
    if !edge_state.initialized {
        edge_state.initialized = true;
        edge_state.context_signature = context_sig;
        edge_state.pending_updated.extend(files.keys().cloned());
    } else if edge_state.context_signature != context_sig {
        edge_state.context_signature = context_sig;
        let old_paths: Vec<String> = edge_state.cache.files.keys().cloned().collect();
        edge_state.pending_updated.extend(old_paths);
        edge_state.cache = EdgeCache::default();
        force_all = true;
    }

    let updated = std::mem::take(&mut edge_state.pending_updated);
    let removed = std::mem::take(&mut edge_state.pending_removed);
    if updated.is_empty() && removed.is_empty() && !force_all {
        return 0;
    }

    let pending_current: Vec<String> = updated
        .iter()
        .filter(|path| files.contains_key(*path))
        .cloned()
        .collect();
    let mut old_paths: BTreeSet<String> = updated.into_iter().collect();
    old_paths.extend(removed);
    old_paths.extend(pending_current.iter().cloned());

    // Candidate symbol names whose global target lists may change.
    let mut candidate_names: [BTreeSet<String>; 4] = Default::default();
    for path in &old_paths {
        if let Some(entry) = edge_state.cache.files.get(path) {
            for (name, _, _) in &entry.meta.before_symbol_names {
                candidate_names[0].insert(name.clone());
            }
            for (name, _, _) in &entry.meta.after_symbol_names {
                candidate_names[1].insert(name.clone());
            }
            for (name, _, _) in &entry.meta.before_type_names {
                candidate_names[2].insert(name.clone());
            }
            for (name, _, _) in &entry.meta.after_type_names {
                candidate_names[3].insert(name.clone());
            }
        }
        if let Some(state) = files.get(path) {
            let meta = build_edge_meta(state);
            for (name, _, _) in &meta.before_symbol_names {
                candidate_names[0].insert(name.clone());
            }
            for (name, _, _) in &meta.after_symbol_names {
                candidate_names[1].insert(name.clone());
            }
            for (name, _, _) in &meta.before_type_names {
                candidate_names[2].insert(name.clone());
            }
            for (name, _, _) in &meta.after_type_names {
                candidate_names[3].insert(name.clone());
            }
        }
    }
    let old_sorted_before: Vec<HashMap<String, Vec<(String, String)>>> = candidate_names
        .iter()
        .enumerate()
        .map(|(idx, names)| {
            let map = match idx {
                0 => &edge_state.cache.before_sym_by_name,
                1 => &edge_state.cache.after_sym_by_name,
                2 => &edge_state.cache.before_types_by_name,
                _ => &edge_state.cache.after_types_by_name,
            };
            names
                .iter()
                .map(|name| (name.clone(), sorted_entries(map.get(name))))
                .collect()
        })
        .collect();

    // Remove old metadata and edge sets for all pending paths.
    for path in &old_paths {
        if let Some(entry) = edge_state.cache.files.remove(path) {
            meta_remove(&mut edge_state.cache, path, &entry);
        }
    }
    // Add new metadata (with empty edge sets) for current pending files.
    for path in &pending_current {
        if let Some(state) = files.get(path) {
            let meta = build_edge_meta(state);
            meta_add(&mut edge_state.cache, path, meta.clone());
            edge_state.cache.files.insert(
                path.clone(),
                EdgeFileEntry {
                    meta,
                    ..Default::default()
                },
            );
        }
    }

    // Determine global names whose target lists changed.
    let mut affected_names: [Vec<String>; 4] = Default::default();
    for (idx, names) in candidate_names.iter().enumerate() {
        let map = match idx {
            0 => &edge_state.cache.before_sym_by_name,
            1 => &edge_state.cache.after_sym_by_name,
            2 => &edge_state.cache.before_types_by_name,
            _ => &edge_state.cache.after_types_by_name,
        };
        for name in names {
            let new_list = sorted_entries(map.get(name));
            if old_sorted_before[idx].get(name) != Some(&new_list) {
                affected_names[idx].push(name.clone());
            }
        }
    }

    let mut affected_sources: BTreeSet<String> = pending_current.iter().cloned().collect();
    if force_all {
        affected_sources.extend(files.keys().cloned());
    }
    for name in &affected_names[0] {
        if let Some(paths) = edge_state.cache.before_callees_rev.get(name) {
            affected_sources.extend(paths.iter().cloned());
        }
        if let Some(paths) = edge_state.cache.before_type_refs_rev.get(name) {
            affected_sources.extend(paths.iter().cloned());
        }
    }
    for name in &affected_names[1] {
        if let Some(paths) = edge_state.cache.after_callees_rev.get(name) {
            affected_sources.extend(paths.iter().cloned());
        }
        if let Some(paths) = edge_state.cache.after_type_refs_rev.get(name) {
            affected_sources.extend(paths.iter().cloned());
        }
    }
    for name in &affected_names[2] {
        if let Some(paths) = edge_state.cache.before_type_refs_rev.get(name) {
            affected_sources.extend(paths.iter().cloned());
        }
    }
    for name in &affected_names[3] {
        if let Some(paths) = edge_state.cache.after_type_refs_rev.get(name) {
            affected_sources.extend(paths.iter().cloned());
        }
    }

    let mut recomputed = 0usize;
    for path in affected_sources {
        if !files.contains_key(&path) {
            continue;
        }
        // Remove old edge sets for this source while keeping its metadata/index entries.
        if let Some(entry) = edge_state.cache.files.get_mut(&path) {
            edge_state
                .cache
                .before_call_edges
                .remove(&entry.before_call_edges);
            edge_state
                .cache
                .after_call_edges
                .remove(&entry.after_call_edges);
            edge_state
                .cache
                .before_type_edges
                .remove(&entry.before_type_edges);
            edge_state
                .cache
                .after_type_edges
                .remove(&entry.after_type_edges);
        }
        let Some(new_entry) = recompute_file_edges(
            files,
            package_roots,
            &renamed_files,
            &edge_state.cache,
            &path,
        ) else {
            continue;
        };
        edge_state
            .cache
            .before_call_edges
            .add(&new_entry.before_call_edges);
        edge_state
            .cache
            .after_call_edges
            .add(&new_entry.after_call_edges);
        edge_state
            .cache
            .before_type_edges
            .add(&new_entry.before_type_edges);
        edge_state
            .cache
            .after_type_edges
            .add(&new_entry.after_type_edges);
        if let Some(entry) = edge_state.cache.files.get_mut(&path) {
            entry.before_call_edges = new_entry.before_call_edges;
            entry.after_call_edges = new_entry.after_call_edges;
            entry.before_type_edges = new_entry.before_type_edges;
            entry.after_type_edges = new_entry.after_type_edges;
        }
        recomputed += 1;
    }
    recomputed
}

fn fidelity_map(files: &BTreeMap<String, FileState>) -> BTreeMap<String, Fidelity> {
    let mut map = BTreeMap::new();
    for state in files.values() {
        if let Some(key) = &state.fidelity_key {
            map.insert(key.clone(), Fidelity::Syntax);
        }
    }
    map
}

fn file_diff_signature(
    state: &FileState,
    covered_before: &[(usize, usize)],
    covered_after: &[(usize, usize)],
) -> u64 {
    let mut hasher = DefaultHasher::new();
    state.before_hash.hash(&mut hasher);
    state.after_hash.hash(&mut hasher);
    if let Some(before) = &state.changed.before_content {
        before.hash(&mut hasher);
    }
    if let Some(after) = &state.changed.after_content {
        after.hash(&mut hasher);
    }
    covered_before.hash(&mut hasher);
    covered_after.hash(&mut hasher);
    hasher.finish()
}

fn projection_keys_for_delta(
    delta: &SystemDelta,
    files: &BTreeMap<String, FileState>,
) -> crate::projection::ProjectionKeys {
    let mut before_hashes: HashMap<String, String> = HashMap::new();
    let mut after_hashes: HashMap<String, String> = HashMap::new();
    for state in files.values() {
        if let Some(hash) = &state.before_hash {
            before_hashes.insert(state.before_path(), hash.clone());
        }
        if let Some(hash) = &state.after_hash {
            after_hashes.insert(state.changed.path.clone(), hash.clone());
        }
    }
    let mut keys = crate::projection::ProjectionKeys::default();
    for node in &delta.symbols {
        if node.role != SymbolRole::Changed {
            continue;
        }
        let before_file = node.before_span.as_ref().map(|span| span.file.as_str());
        let after_file = node.after_span.as_ref().map(|span| span.file.as_str());
        let before_hash = before_file.and_then(|file| before_hashes.get(file).cloned());
        let after_hash = after_file.and_then(|file| after_hashes.get(file).cloned());
        if let Some(file) = before_file {
            keys.record_parsed_entry(file, before_hash.as_deref());
        }
        if let Some(file) = after_file {
            keys.record_parsed_entry(file, after_hash.as_deref());
        }
        keys.insert(node.id.clone(), before_hash, after_hash);
    }
    keys
}

fn enrichment_exclude_paths(delta: &SystemDelta) -> HashSet<String> {
    let mut exclude = HashSet::new();
    for node in &delta.symbols {
        if node.role != SymbolRole::Changed {
            continue;
        }
        if let Some(span) = &node.after_span {
            exclude.insert(span.file.clone());
        }
        if let Some(span) = &node.before_span {
            exclude.insert(span.file.clone());
        }
    }
    for hunk in &delta.files {
        exclude.insert(hunk.file.clone());
    }
    exclude
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::compute_delta_from_files;
    use crate::enrich::enrich_cached_delta;
    use crate::projection::ProjectionCache;
    use crate::projection::materialize_delta_projections_with_cache;
    use code_analysis::index::RepoIndex;
    use repo_git::FileStatus;
    use std::path::PathBuf;

    fn mk(
        path: &str,
        before_path: Option<&str>,
        status: FileStatus,
        before: Option<&str>,
        after: Option<&str>,
    ) -> ChangedFile {
        ChangedFile {
            path: path.to_string(),
            before_path: before_path.map(str::to_string),
            status,
            before_content: before.map(str::to_string),
            after_content: after.map(str::to_string),
        }
    }

    fn incremental_delta(
        session: &mut IncrementalDelta,
        parse_cache: &mut ParsedStateCache,
    ) -> SystemDelta {
        let (mut delta, keys) = session.compute_delta();
        let mut projections = ProjectionCache::default();
        materialize_delta_projections_with_cache(&mut delta, &keys, parse_cache, &mut projections)
            .unwrap();
        delta
    }

    fn incremental_delta_enriched(
        session: &mut IncrementalDelta,
        parse_cache: &mut ParsedStateCache,
        index: &RepoIndex,
    ) -> SystemDelta {
        let (mut delta, keys) = session.compute_delta_with_index(index);
        let mut projections = ProjectionCache::default();
        materialize_delta_projections_with_cache(&mut delta, &keys, parse_cache, &mut projections)
            .unwrap();
        delta
    }

    fn assert_delta_eq(actual: &SystemDelta, expected: &SystemDelta, context: &str) {
        let actual_json = serde_json::to_value(actual).unwrap();
        let expected_json = serde_json::to_value(expected).unwrap();
        assert_eq!(actual_json, expected_json, "{context}");
    }

    fn sorted_files(files: &[ChangedFile]) -> Vec<ChangedFile> {
        let mut out = files.to_vec();
        out.sort_by(|a, b| a.path.cmp(&b.path));
        out
    }

    #[test]
    fn incremental_local_cache_reuses_untouched_dirty_files_and_matches_full() {
        let a_v1 = "export function alpha(x: number) { return x + 1; }\n";
        let a_v2 = "export function alpha(x: number) { return x + 2; }\n";
        let a_v3 = "export function alpha(x: number) { return x + 3; }\n";
        let b_before = "export function beta(x: number) { return x * 2; }\n";
        let b_after = "export function beta(x: number) { return x * 3; }\n";

        let files_v1 = sorted_files(&[
            mk(
                "src/a.ts",
                None,
                FileStatus::Modified,
                Some(a_v1),
                Some(a_v2),
            ),
            mk(
                "src/b.ts",
                None,
                FileStatus::Modified,
                Some(b_before),
                Some(b_after),
            ),
        ]);
        let files_v2 = sorted_files(&[
            mk(
                "src/a.ts",
                None,
                FileStatus::Modified,
                Some(a_v1),
                Some(a_v3),
            ),
            mk(
                "src/b.ts",
                None,
                FileStatus::Modified,
                Some(b_before),
                Some(b_after),
            ),
        ]);

        let mut parse_cache = ParsedStateCache::default();
        let mut session = IncrementalDelta::new("HEAD", "working-tree", vec![]);
        session.replace_files(&files_v1, &[], &mut parse_cache);
        let delta_v1 = incremental_delta(&mut session, &mut parse_cache);
        let full_v1 = compute_delta_from_files("HEAD", "working-tree", &files_v1).unwrap();
        assert_delta_eq(&delta_v1, &full_v1, "initial incremental delta");

        session.upsert_file(files_v2[0].clone(), &mut parse_cache);
        let delta_v2 = incremental_delta(&mut session, &mut parse_cache);
        let full_v2 = compute_delta_from_files("HEAD", "working-tree", &files_v2).unwrap();
        assert_delta_eq(&delta_v2, &full_v2, "updated incremental delta");

        let stats = session.stats();
        assert_eq!(stats.files_reanalyzed_local, 1);
        assert_eq!(stats.edge_files_recomputed, 1);
        assert!(!stats.cross_plan_recomputed);
        assert!(!stats.cross_nodes_rebuilt);
    }

    #[test]
    fn incremental_cross_file_move_and_extraction_match_full() {
        let a_before = "export function caller(x: number) { const y = x + 1; return y * 2; }\n";
        let a_mid = "export function caller(x: number) {\n  const y = x + 1;\n  return y * 2;\n}\nexport function helper(x: number) {\n  const y = x + 1;\n  return y * 2;\n}\n";
        let a_final = "export function caller(x: number) {\n  return help(x);\n}\nexport function helper(x: number) {\n  const y = x + 1;\n  return y * 3;\n}\n";
        let b_before = "export function other(x: number) { return x - 1; }\n";
        let b_after = "export function other(x: number) { return x - 2; }\n";

        let files_mid = sorted_files(&[
            mk(
                "src/a.ts",
                None,
                FileStatus::Modified,
                Some(a_before),
                Some(a_mid),
            ),
            mk(
                "src/b.ts",
                None,
                FileStatus::Modified,
                Some(b_before),
                Some(b_after),
            ),
        ]);
        let files_final = sorted_files(&[
            mk(
                "src/a.ts",
                None,
                FileStatus::Modified,
                Some(a_before),
                Some(a_final),
            ),
            mk(
                "src/b.ts",
                None,
                FileStatus::Modified,
                Some(b_before),
                Some(b_after),
            ),
        ]);

        let mut parse_cache = ParsedStateCache::default();
        let mut session = IncrementalDelta::new("HEAD", "working-tree", vec![]);
        session.replace_files(&files_mid, &[], &mut parse_cache);
        let mid = incremental_delta(&mut session, &mut parse_cache);
        let full_mid = compute_delta_from_files("HEAD", "working-tree", &files_mid).unwrap();
        assert_delta_eq(&mid, &full_mid, "cross-file mid");

        session.upsert_file(files_final[0].clone(), &mut parse_cache);
        let final_delta = incremental_delta(&mut session, &mut parse_cache);
        let full_final = compute_delta_from_files("HEAD", "working-tree", &files_final).unwrap();
        assert_delta_eq(&final_delta, &full_final, "cross-file final");

        // Move `other` from b.ts into a newly added cross-file location.
        let b_deleted = mk("src/b.ts", None, FileStatus::Deleted, Some(b_after), None);
        let c_added = mk("src/c.ts", None, FileStatus::Added, None, Some(b_after));
        let files_moved = sorted_files(&[
            mk(
                "src/a.ts",
                None,
                FileStatus::Modified,
                Some(a_before),
                Some(a_final),
            ),
            b_deleted,
            c_added,
        ]);
        session.remove_file("src/b.ts");
        session.upsert_file(files_moved[1].clone(), &mut parse_cache);
        session.upsert_file(files_moved[2].clone(), &mut parse_cache);
        let moved = incremental_delta(&mut session, &mut parse_cache);
        let full_moved = compute_delta_from_files("HEAD", "working-tree", &files_moved).unwrap();
        assert_delta_eq(&moved, &full_moved, "cross-file move");
        assert!(session.stats().cross_plan_recomputed);
    }

    #[test]
    fn incremental_edge_invalidation_updates_affected_callers() {
        let a_before = "export function caller() { return 1; }\n";
        let a_after =
            "import { target } from './b';\nexport function caller() { return target(); }\n";
        let b_before = "export function existing() { return 1; }\n";
        let b_after_v1 = "export function existing() { return 2; }\n";
        let b_after_v2 =
            "export function existing() { return 2; }\nexport function target() { return 3; }\n";

        let files_v1 = sorted_files(&[
            mk(
                "src/a.ts",
                None,
                FileStatus::Modified,
                Some(a_before),
                Some(a_after),
            ),
            mk(
                "src/b.ts",
                None,
                FileStatus::Modified,
                Some(b_before),
                Some(b_after_v1),
            ),
        ]);
        let files_v2 = sorted_files(&[
            mk(
                "src/a.ts",
                None,
                FileStatus::Modified,
                Some(a_before),
                Some(a_after),
            ),
            mk(
                "src/b.ts",
                None,
                FileStatus::Modified,
                Some(b_before),
                Some(b_after_v2),
            ),
        ]);

        let mut parse_cache = ParsedStateCache::default();
        let mut session = IncrementalDelta::new("HEAD", "working-tree", vec![]);
        session.replace_files(&files_v1, &[], &mut parse_cache);
        let v1 = incremental_delta(&mut session, &mut parse_cache);
        let full_v1 = compute_delta_from_files("HEAD", "working-tree", &files_v1).unwrap();
        assert_delta_eq(&v1, &full_v1, "edge v1");

        // Adding a new target symbol in b.ts should invalidate the cached edge source a.ts
        // because a.ts calls that new symbol name.
        session.upsert_file(files_v2[1].clone(), &mut parse_cache);
        let v2 = incremental_delta(&mut session, &mut parse_cache);
        let full_v2 = compute_delta_from_files("HEAD", "working-tree", &files_v2).unwrap();
        assert_delta_eq(&v2, &full_v2, "edge v2");
        assert!(
            v2.edges
                .iter()
                .any(|e| e.from.contains("a.ts:caller") && e.to.contains("b.ts:target"))
        );
        assert!(session.stats().edge_files_recomputed >= 2);
    }

    fn init_repo(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "topo_code_inc_test_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        dir
    }

    #[test]
    fn incremental_matches_full_across_generic_edit_sequence() {
        // A differential workflow over multiple files and edit kinds. Each transition must
        // match a fresh full fold; no scenario-specific assertions on internal ordering.
        let a_base = "export function alpha(x: number) { return x + 1; }\n";
        let b_base = "export function beta(x: number) { return x * 2; }\n";
        let c_base = "export function gamma(x: number) { return x - 1; }\n";
        let versions: Vec<Vec<ChangedFile>> = vec![
            // Initial dirty set: two modified files.
            sorted_files(&[
                mk(
                    "src/a.ts",
                    None,
                    FileStatus::Modified,
                    Some(a_base),
                    Some("export function alpha(x: number) { return x + 2; }\n"),
                ),
                mk(
                    "src/b.ts",
                    None,
                    FileStatus::Modified,
                    Some(b_base),
                    Some("export function beta(x: number) { return x * 3; }\n"),
                ),
            ]),
            // Add a function in a.ts and a cross-file import/call.
            sorted_files(&[
                mk(
                    "src/a.ts",
                    None,
                    FileStatus::Modified,
                    Some(a_base),
                    Some(
                        "import { beta } from './b';\nexport function alpha(x: number) { return beta(x) + 2; }\n",
                    ),
                ),
                mk(
                    "src/b.ts",
                    None,
                    FileStatus::Modified,
                    Some(b_base),
                    Some("export function beta(x: number) { return x * 3; }\n"),
                ),
            ]),
            // Rename beta in b.ts; a.ts still calls the old name.
            sorted_files(&[
                mk(
                    "src/a.ts",
                    None,
                    FileStatus::Modified,
                    Some(a_base),
                    Some(
                        "import { beta } from './b';\nexport function alpha(x: number) { return beta(x) + 2; }\n",
                    ),
                ),
                mk(
                    "src/b.ts",
                    None,
                    FileStatus::Modified,
                    Some(b_base),
                    Some("export function beta2(x: number) { return x * 3; }\n"),
                ),
            ]),
            // Update a.ts to call the renamed symbol and add a new dirty file.
            sorted_files(&[
                mk(
                    "src/a.ts",
                    None,
                    FileStatus::Modified,
                    Some(a_base),
                    Some(
                        "import { beta2 } from './b';\nexport function alpha(x: number) { return beta2(x) + 2; }\n",
                    ),
                ),
                mk(
                    "src/b.ts",
                    None,
                    FileStatus::Modified,
                    Some(b_base),
                    Some("export function beta2(x: number) { return x * 3; }\n"),
                ),
                mk(
                    "src/c.ts",
                    None,
                    FileStatus::Modified,
                    Some(c_base),
                    Some("export function gamma(x: number) { return x - 2; }\n"),
                ),
            ]),
            // Delete c.ts and add an unparseable file.
            sorted_files(&[
                mk(
                    "src/a.ts",
                    None,
                    FileStatus::Modified,
                    Some(a_base),
                    Some(
                        "import { beta2 } from './b';\nexport function alpha(x: number) { return beta2(x) + 2; }\n",
                    ),
                ),
                mk(
                    "src/b.ts",
                    None,
                    FileStatus::Modified,
                    Some(b_base),
                    Some("export function beta2(x: number) { return x * 3; }\n"),
                ),
                mk("src/c.ts", None, FileStatus::Deleted, Some(c_base), None),
                mk(
                    "src/broken.ts",
                    None,
                    FileStatus::Added,
                    None,
                    Some("export function broken( {\n"),
                ),
            ]),
            // Repair and then remove the broken file; leave b.ts clean.
            sorted_files(&[
                mk(
                    "src/a.ts",
                    None,
                    FileStatus::Modified,
                    Some(a_base),
                    Some(
                        "import { beta2 } from './b';\nexport function alpha(x: number) { return beta2(x) + 2; }\n",
                    ),
                ),
                mk(
                    "src/b.ts",
                    None,
                    FileStatus::Modified,
                    Some(b_base),
                    Some("export function beta2(x: number) { return x * 3; }\n"),
                ),
                mk(
                    "src/broken.ts",
                    None,
                    FileStatus::Added,
                    None,
                    Some("export function fixed() { return 1; }\n"),
                ),
            ]),
            // Everything reverted to clean.
            Vec::new(),
        ];

        let mut parse_cache = ParsedStateCache::default();
        let mut session = IncrementalDelta::new("HEAD", "working-tree", vec![]);
        let mut previous_paths: Vec<String> = Vec::new();
        for (step, files) in versions.iter().enumerate() {
            let current_paths: Vec<String> = files.iter().map(|f| f.path.clone()).collect();
            let removed: Vec<String> = previous_paths
                .iter()
                .filter(|path| !current_paths.contains(path))
                .cloned()
                .collect();
            session.replace_files(files, &removed, &mut parse_cache);
            let incremental = incremental_delta(&mut session, &mut parse_cache);
            let full = compute_delta_from_files("HEAD", "working-tree", files).unwrap();
            assert_delta_eq(&incremental, &full, &format!("workflow step {step}"));
            previous_paths = current_paths;
        }
    }

    #[test]
    fn incremental_rename_consolidation_and_errors_match_full() {
        let a_before = "export function oldName(x: number) { return x + 1; }\n\
export function duplicate(x: number) { return x + 1; }\n";
        let a_after = "export function newName(x: number) { return x + 1; }\n\
export function duplicate(x: number) { return x + 1; }\n";
        let broken_before = "export function ok() { return 1; }\n";
        let broken_after = "export function broken( {\n";
        let files_v1 = sorted_files(&[
            mk(
                "src/a.ts",
                None,
                FileStatus::Modified,
                Some(a_before),
                Some(a_after),
            ),
            mk(
                "src/b.ts",
                None,
                FileStatus::Modified,
                Some(broken_before),
                Some(broken_after),
            ),
        ]);

        let mut parse_cache = ParsedStateCache::default();
        let mut session = IncrementalDelta::new("HEAD", "working-tree", vec![]);
        session.replace_files(&files_v1, &[], &mut parse_cache);
        let v1 = incremental_delta(&mut session, &mut parse_cache);
        let full_v1 = compute_delta_from_files("HEAD", "working-tree", &files_v1).unwrap();
        assert_delta_eq(&v1, &full_v1, "rename/consolidation/error");

        // Repair the parse-error file and rename a file with before_path set.
        let files_v2 = sorted_files(&[
            mk(
                "src/a.ts",
                None,
                FileStatus::Modified,
                Some(a_before),
                Some(a_after),
            ),
            mk(
                "src/b.ts",
                None,
                FileStatus::Modified,
                Some(broken_before),
                Some(broken_before),
            ),
            mk(
                "src/c.ts",
                Some("src/d.ts"),
                FileStatus::Renamed,
                Some("export function moved(x: number) { return x; }\n"),
                Some("export function moved2(x: number) { return x + 1; }\n"),
            ),
        ]);
        session.replace_files(&files_v2, &[], &mut parse_cache);
        let v2 = incremental_delta(&mut session, &mut parse_cache);
        let full_v2 = compute_delta_from_files("HEAD", "working-tree", &files_v2).unwrap();
        assert_delta_eq(&v2, &full_v2, "repaired/renamed file");

        // Removing every dirty file yields an empty delta matching full.
        session.remove_file("src/a.ts");
        session.remove_file("src/b.ts");
        session.remove_file("src/c.ts");
        let empty = incremental_delta(&mut session, &mut parse_cache);
        let full_empty = compute_delta_from_files("HEAD", "working-tree", &[]).unwrap();
        assert_delta_eq(&empty, &full_empty, "empty delta");
    }

    #[test]
    fn incremental_enrichment_tracks_target_and_path_changes() {
        let repo = init_repo("enrich_more");
        std::fs::write(
            repo.join("src/api.ts"),
            "export function compute(x: number) { return x + 1; }\n",
        )
        .unwrap();
        std::fs::write(
            repo.join("src/caller.ts"),
            "import { compute } from './api';\nexport function run() { return compute(1); }\n",
        )
        .unwrap();
        std::fs::write(
            repo.join("src/caller2.ts"),
            "import { compute } from './api';\nexport function run2() { return compute(2); }\n",
        )
        .unwrap();
        let excluded: HashSet<String> = ["src/api.ts".to_string()].into_iter().collect();
        let index = RepoIndex::build(&repo, &excluded).unwrap();

        let api_before = "export function compute(x: number) { return x + 1; }\n";
        let api_after = "export function compute(x: number) { return x + 2; }\n";
        let caller_before =
            "import { compute } from './api';\nexport function run() { return compute(1); }\n";
        let caller_after =
            "import { compute } from './api';\nexport function run() { return compute(3) + 1; }\n";

        let api_only = vec![mk(
            "src/api.ts",
            None,
            FileStatus::Modified,
            Some(api_before),
            Some(api_after),
        )];
        let api_and_caller = sorted_files(&[
            mk(
                "src/api.ts",
                None,
                FileStatus::Modified,
                Some(api_before),
                Some(api_after),
            ),
            mk(
                "src/caller.ts",
                None,
                FileStatus::Modified,
                Some(caller_before),
                Some(caller_after),
            ),
        ]);

        let mut parse_cache = ParsedStateCache::default();
        let mut session = IncrementalDelta::new("HEAD", "working-tree", vec![]);
        session.replace_files(&api_only, &[], &mut parse_cache);
        let v1 = incremental_delta_enriched(&mut session, &mut parse_cache, &index);
        let mut full_v1 = compute_delta_from_files("HEAD", "working-tree", &api_only).unwrap();
        enrich_cached_delta(&index, &mut full_v1);
        assert_delta_eq(&v1, &full_v1, "enrich before caller dirty");
        assert_eq!(
            v1.symbols
                .iter()
                .filter(|n| n.role == SymbolRole::Context)
                .count(),
            2
        );

        // Caller becomes dirty: it is excluded from unchanged-caller context.
        session.replace_files(&api_and_caller, &[], &mut parse_cache);
        let v2 = incremental_delta_enriched(&mut session, &mut parse_cache, &index);
        let mut full_v2 =
            compute_delta_from_files("HEAD", "working-tree", &api_and_caller).unwrap();
        enrich_cached_delta(&index, &mut full_v2);
        assert_delta_eq(&v2, &full_v2, "enrich after caller dirty");
        assert_eq!(
            v2.symbols
                .iter()
                .filter(|n| n.role == SymbolRole::Context)
                .count(),
            1
        );

        // Renaming the changed target changes its target spec and recomputes enrichment.
        let api_renamed = vec![mk(
            "src/api.ts",
            None,
            FileStatus::Modified,
            Some(api_before),
            Some("export function compute2(x: number) { return x + 2; }\n"),
        )];
        session.replace_files(
            &api_renamed,
            &["src/caller.ts".to_string()],
            &mut parse_cache,
        );
        let v3 = incremental_delta_enriched(&mut session, &mut parse_cache, &index);
        let mut full_v3 = compute_delta_from_files("HEAD", "working-tree", &api_renamed).unwrap();
        enrich_cached_delta(&index, &mut full_v3);
        assert_delta_eq(&v3, &full_v3, "enrich after target rename");
        assert_eq!(session.stats().enrichment_targets_recomputed, 1);

        // Explicit source-path invalidation refreshes all current target contributions.
        session.invalidate_enrichment_paths(&["src/caller2.ts".to_string()]);
        let v4 = incremental_delta_enriched(&mut session, &mut parse_cache, &index);
        assert_delta_eq(&v4, &full_v3, "enrich after explicit invalidation");
        assert_eq!(session.stats().enrichment_targets_recomputed, 1);

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn incremental_enrichment_reuses_targets_and_matches_full() {
        let repo = init_repo("enrich");
        std::fs::write(
            repo.join("src/api.ts"),
            "export function compute(x: number) { return x + 1; }\n",
        )
        .unwrap();
        std::fs::write(
            repo.join("src/caller.ts"),
            "import { compute } from './api';\nexport function run() { return compute(1); }\n",
        )
        .unwrap();
        std::fs::write(
            repo.join("src/other.ts"),
            "export function noop() { return 0; }\n",
        )
        .unwrap();
        let excluded: HashSet<String> = ["src/api.ts".to_string()].into_iter().collect();
        let index = RepoIndex::build(&repo, &excluded).unwrap();

        let api_before = "export function compute(x: number) { return x + 1; }\n";
        let api_after_v1 = "export function compute(x: number) { return x + 2; }\n";
        let api_after_v2 = "export function compute(x: number) { return x + 3; }\nexport function extra() { return 1; }\n";

        let files_v1 = vec![mk(
            "src/api.ts",
            None,
            FileStatus::Modified,
            Some(api_before),
            Some(api_after_v1),
        )];
        let files_v2 = vec![mk(
            "src/api.ts",
            None,
            FileStatus::Modified,
            Some(api_before),
            Some(api_after_v2),
        )];

        let mut parse_cache = ParsedStateCache::default();
        let mut session = IncrementalDelta::new("HEAD", "working-tree", vec![]);
        session.replace_files(&files_v1, &[], &mut parse_cache);
        let inc_v1 = incremental_delta_enriched(&mut session, &mut parse_cache, &index);
        let mut full_v1 = compute_delta_from_files("HEAD", "working-tree", &files_v1).unwrap();
        enrich_cached_delta(&index, &mut full_v1);
        assert_delta_eq(&inc_v1, &full_v1, "enriched v1");
        assert_eq!(session.stats().enrichment_targets_recomputed, 1);
        assert!(
            inc_v1
                .symbols
                .iter()
                .any(|n| n.name == "run" && n.role == SymbolRole::Context)
        );

        // Body-only edit of the same changed target: enrichment contribution is reused.
        session.upsert_file(files_v2[0].clone(), &mut parse_cache);
        let inc_v2 = incremental_delta_enriched(&mut session, &mut parse_cache, &index);
        let mut full_v2 = compute_delta_from_files("HEAD", "working-tree", &files_v2).unwrap();
        enrich_cached_delta(&index, &mut full_v2);
        assert_delta_eq(&inc_v2, &full_v2, "enriched v2");
        assert_eq!(session.stats().enrichment_targets_recomputed, 0);

        let _ = std::fs::remove_dir_all(&repo);
    }
}
