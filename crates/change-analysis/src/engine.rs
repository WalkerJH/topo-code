use crate::ast_diff::{
    DeletedCallerData, compute_deleted_caller_data, diff_symbol_nodes, score_extracted_body,
    slice_span, unified_diff,
};
use crate::changed_files::read_changed_files;
use crate::enrich::{enrich_delta, enrich_delta_excluding};
use crate::matcher::{MatchedEntity, match_entities_lazy};
use crate::projection::{ProjectionCache, ProjectionKeys, materialize_delta_projections_with_cache};
use code_analysis::boundary::ContentHash;
use code_analysis::index::RepoIndex;
use code_analysis::lang::{
    ExtractedSymbol, LanguageId, ParseOptions, ParsedFile, call_matches_symbol,
    canonical_owner_name, ensure_symbol_fingerprints, type_ref_matches_symbol,
};
use code_analysis::parsed::{ParsedOutcome, ParsedStateCache};
use code_analysis::workspace::{compact_file_label, discover_package_roots, scope_bucket};
use repo_git::{ChangedFile, FileStatus};
use anyhow::Result;
use rayon::prelude::*;
use similar::{ChangeTag, TextDiff};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use change_model::{
    AggregateSignal, Cluster, ClusterArchetype, ClusterCategory, ClusterStats, CrossRef,
    EdgeChange, EdgeDelta, EdgeKind, EditOp, Fidelity, FileSummary, NodeDelta, NodeKind,
    NodeRole, NodeSignal, RawFileDiff, RecommendedView, RelatedKind, RelatedSymbol, Resolution,
    SourceSpan, SystemDelta, Visibility,
};

pub fn compute_delta(
    repo: &Path,
    base_ref: &str,
    head_ref: Option<&str>,
) -> Result<SystemDelta> {
    let changed_files = read_changed_files(repo, base_ref, head_ref)?;
    let head_label = head_ref.unwrap_or("working-tree");
    let package_roots = discover_package_roots(
        repo,
        changed_files.iter().map(|f| f.path.as_str()),
    );
    let mut delta =
        compute_delta_from_files_with_roots(base_ref, head_label, &changed_files, &package_roots)?;

    // Enrich with unchanged callers from the rest of the repository
    let changed_names: HashSet<String> = delta
        .nodes
        .iter()
        .filter(|n| n.role == NodeRole::Changed)
        .map(|n| n.name.clone())
        .collect();
    if !changed_names.is_empty() {
        let exclude: HashSet<String> = changed_files.iter().map(|f| f.path.clone()).collect();
        if let Ok(index) = RepoIndex::build_matching(repo, &exclude, &changed_names) {
            enrich_delta(&index, &mut delta);
        }
    }

    Ok(delta)
}

/// Computes a delta from changed files while reusing the shared parsed-state cache.
pub fn compute_delta_unified_with_cache(
    repo: &Path,
    base_ref: &str,
    head_ref: Option<&str>,
    cache: &mut ParsedStateCache,
) -> Result<SystemDelta> {
    compute_delta_unified_with_cache_with_keys(repo, base_ref, head_ref, cache)
        .map(|(delta, _keys)| delta)
}

/// Like [`compute_delta_unified_with_cache`], also returning the internal content-hash
/// projection keys for the computed delta.
pub fn compute_delta_unified_with_cache_with_keys(
    repo: &Path,
    base_ref: &str,
    head_ref: Option<&str>,
    cache: &mut ParsedStateCache,
) -> Result<(SystemDelta, ProjectionKeys)> {
    let changed_files = read_changed_files(repo, base_ref, head_ref)?;
    let head_label = head_ref.unwrap_or("working-tree");
    let package_roots = discover_package_roots(
        repo,
        changed_files.iter().map(|f| f.path.as_str()),
    );
    compute_delta_from_files_with_roots_cached(
        base_ref,
        head_label,
        &changed_files,
        &package_roots,
        cache,
        false,
    )
}

/// Computes a `SystemDelta` using a pre-built/cached [`RepoIndex`] for unchanged caller enrichment,
/// avoiding a full repository disk scan.
pub fn compute_delta_with_index(
    repo: &Path,
    base_ref: &str,
    head_ref: Option<&str>,
    index: &RepoIndex,
) -> Result<SystemDelta> {
    let changed_files = read_changed_files(repo, base_ref, head_ref)?;
    let head_label = head_ref.unwrap_or("working-tree");
    let package_roots = discover_package_roots(
        repo,
        changed_files.iter().map(|f| f.path.as_str()),
    );
    let mut delta =
        compute_delta_from_files_with_roots(base_ref, head_label, &changed_files, &package_roots)?;

    if delta.nodes.iter().any(|n| n.role == NodeRole::Changed) {
        let exclude: HashSet<String> = changed_files.iter().map(|f| f.path.clone()).collect();
        enrich_delta_excluding(index, &mut delta, &exclude);
    }

    Ok(delta)
}

pub fn compute_delta_from_files(
    base_ref: &str,
    head_ref: &str,
    changed_files: &[ChangedFile],
) -> Result<SystemDelta> {
    compute_delta_from_files_with_roots(base_ref, head_ref, changed_files, &[])
}

pub fn compute_delta_from_files_with_roots(
    base_ref: &str,
    head_ref: &str,
    changed_files: &[ChangedFile],
    package_roots: &[String],
) -> Result<SystemDelta> {
    let mut cache = ParsedStateCache::default();
    let (mut delta, projection_keys) = compute_delta_from_files_with_roots_cached(
        base_ref,
        head_ref,
        changed_files,
        package_roots,
        &mut cache,
        false,
    )?;
    let mut projections = ProjectionCache::default();
    materialize_delta_projections_with_cache(
        &mut delta,
        &projection_keys,
        &cache,
        &mut projections,
    )?;
    Ok(delta)
}

/// Parsed inputs and file-level metadata prepared for delta analysis.
///
/// This is the first reusable pipeline stage: it parses any cache misses in parallel,
/// resolves rename mappings, and records file-level decode/parse-error fallbacks.
pub(crate) struct PreparedInputs {
    pub(crate) before_parsed: HashMap<String, Arc<ParsedFile>>,
    pub(crate) after_parsed: HashMap<String, Arc<ParsedFile>>,
    pub(crate) renamed_files: HashMap<String, String>,
    pub(crate) fidelity: BTreeMap<String, Fidelity>,
    pub(crate) unmapped_hunks: Vec<RawFileDiff>,
}

/// Changed-node analysis output before edge computation, diff conservation, and final assembly.
pub(crate) struct NodeAnalysis {
    pub(crate) nodes: Vec<NodeDelta>,
    pub(crate) projection_keys: ProjectionKeys,
    pub(crate) covered_before_lines: HashMap<String, Vec<(usize, usize)>>,
    pub(crate) covered_after_lines: HashMap<String, Vec<(usize, usize)>>,
    pub(crate) precomputed_after_call_edges: Option<BTreeSet<(String, String)>>,
}

/// Stage 1: parse cache misses, collect before/after parsed files, and record file-level
/// fallbacks (renames, decode errors, parse errors).
pub(crate) fn prepare_inputs(
    changed_files: &[ChangedFile],
    parse_cache: &mut ParsedStateCache,
) -> PreparedInputs {
    let mut fidelity: BTreeMap<String, Fidelity> = BTreeMap::new();
    let mut before_parsed: HashMap<String, Arc<ParsedFile>> = HashMap::new();
    let mut after_parsed: HashMap<String, Arc<ParsedFile>> = HashMap::new();
    let mut unmapped_hunks: Vec<RawFileDiff> = Vec::new();
    let mut renamed_files: HashMap<String, String> = HashMap::new();

    let parse_opts = ParseOptions {
        compute_diff_fingerprints: false,
    };

    struct ChangeInfo<'a> {
        cf: &'a ChangedFile,
        lang: Option<LanguageId>,
        b_path: &'a str,
        before_src: Option<&'a str>,
        after_src: Option<&'a str>,
    }

    let mut infos: Vec<ChangeInfo<'_>> = Vec::with_capacity(changed_files.len());
    let mut before_misses: Vec<(String, LanguageId, ContentHash, &str)> = Vec::new();
    let mut after_misses: Vec<(String, LanguageId, ContentHash, &str)> = Vec::new();

    for cf in changed_files.iter() {
        let lang = LanguageId::from_path(&cf.path)
            .or_else(|| cf.before_path.as_deref().and_then(LanguageId::from_path));
        let b_path = cf.before_path.as_deref().unwrap_or(&cf.path);
        let before_src = cf.before_content.as_deref();
        let after_src = cf.after_content.as_deref();
        if let Some(lang) = lang {
            if let Some(src) = before_src {
                let hash = ContentHash::hash_bytes(src.as_bytes());
                if parse_cache.get(b_path, hash).is_none() {
                    before_misses.push((b_path.to_string(), lang, hash, src));
                }
            }
            if let Some(src) = after_src {
                let hash = ContentHash::hash_bytes(src.as_bytes());
                if parse_cache.get(&cf.path, hash).is_none() {
                    after_misses.push((cf.path.clone(), lang, hash, src));
                }
            }
        }
        infos.push(ChangeInfo {
            cf,
            lang,
            b_path,
            before_src,
            after_src,
        });
    }

    let parsed_before_misses: Vec<(String, ContentHash, ParsedOutcome)> = before_misses
        .par_iter()
        .map(|(path, lang, hash, src)| {
            (
                path.clone(),
                *hash,
                code_analysis::parsed::parse_source_outcome_uncached(path, *lang, src, parse_opts),
            )
        })
        .collect();
    for (path, hash, outcome) in parsed_before_misses {
        parse_cache.insert(path, hash, outcome);
    }

    let parsed_after_misses: Vec<(String, ContentHash, ParsedOutcome)> = after_misses
        .par_iter()
        .map(|(path, lang, hash, src)| {
            (
                path.clone(),
                *hash,
                code_analysis::parsed::parse_source_outcome_uncached(path, *lang, src, parse_opts),
            )
        })
        .collect();
    for (path, hash, outcome) in parsed_after_misses {
        parse_cache.insert(path, hash, outcome);
    }

    fn cached_parsed_from_state(
        parse_cache: &ParsedStateCache,
        path: &str,
        lang: LanguageId,
        source: &str,
    ) -> Option<Arc<ParsedFile>> {
        let hash = ContentHash::hash_bytes(source.as_bytes());
        match parse_cache.get(path, hash) {
            Some(ParsedOutcome::Parsed(pf)) if pf.lang == lang && pf.source == source => {
                Some(Arc::clone(pf))
            }
            _ => None,
        }
    }

    for info in infos {
        let cf = info.cf;
        let Some(lang) = info.lang else {
            if let Some(old_p) = &cf.before_path {
                renamed_files.insert(old_p.clone(), cf.path.clone());
            }
            // Unsupported files are outside the indexed boundary and produce no delta entry.
            continue;
        };
        let before_expected = cf.status != FileStatus::Added;
        let after_expected = cf.status != FileStatus::Deleted;
        if (before_expected && info.before_src.is_none())
            || (after_expected && info.after_src.is_none())
        {
            if let Some(old_p) = &cf.before_path {
                renamed_files.insert(old_p.clone(), cf.path.clone());
            }
            unmapped_hunks.push(make_decode_error_diff(cf));
            continue;
        }
        let before_pf = if let Some(src) = info.before_src {
            match cached_parsed_from_state(parse_cache, info.b_path, lang, src) {
                Some(pf) => Some((info.b_path.to_string(), pf)),
                None => {
                    if let Some(old_p) = &cf.before_path {
                        renamed_files.insert(old_p.clone(), cf.path.clone());
                    }
                    unmapped_hunks.push(make_raw_file_diff(cf, "parse_error"));
                    continue;
                }
            }
        } else {
            None
        };
        let after_pf = if let Some(src) = info.after_src {
            match cached_parsed_from_state(parse_cache, &cf.path, lang, src) {
                Some(pf) => Some((cf.path.clone(), pf)),
                None => {
                    if let Some(old_p) = &cf.before_path {
                        renamed_files.insert(old_p.clone(), cf.path.clone());
                    }
                    unmapped_hunks.push(make_raw_file_diff(cf, "parse_error"));
                    continue;
                }
            }
        } else {
            None
        };
        if let Some(old_p) = &cf.before_path {
            renamed_files.insert(old_p.clone(), cf.path.clone());
        }
        if let Some((k, pf)) = before_pf {
            before_parsed.insert(k, pf);
        }
        if let Some((k, pf)) = after_pf {
            after_parsed.insert(k, pf);
        }
        fidelity.insert(lang.key().to_string(), Fidelity::Syntax);
    }

    PreparedInputs {
        before_parsed,
        after_parsed,
        renamed_files,
        fidelity,
        unmapped_hunks,
    }
}

/// Builds a changed node for a matched before/after symbol pair. Returns `None` when the
/// symbols are textually identical and neither moved nor renamed.
pub(crate) fn build_matched_node(
    b_pf: &ParsedFile,
    a_pf: &ParsedFile,
    before_symbol: &mut ExtractedSymbol,
    after_symbol: &mut ExtractedSymbol,
    moved: bool,
    renamed: bool,
    include_projection: bool,
) -> Option<NodeDelta> {
    let b_text = slice_span(&b_pf.source, &before_symbol.span);
    let a_text = slice_span(&a_pf.source, &after_symbol.span);
    if !moved && !renamed && b_text == a_text {
        return None;
    }

    ensure_symbol_fingerprints(b_pf, before_symbol);
    ensure_symbol_fingerprints(a_pf, after_symbol);
    let b = &*before_symbol;
    let a = &*after_symbol;

    let diff_res = diff_symbol_nodes(
        a_pf.lang.adapter(),
        &b_pf.tree,
        &b_pf.source,
        &b.span,
        b.body_span.as_ref(),
        &b.signature_text,
        b.normalized_ast_hash,
        b.body_ast_hash,
        &a_pf.tree,
        &a_pf.source,
        &a.span,
        a.body_span.as_ref(),
        &a.signature_text,
        a.normalized_ast_hash,
        a.body_ast_hash,
        include_projection,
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

    let mut related_symbols = Vec::new();
    if moved || renamed {
        related_symbols.push(make_related_symbol(
            RelatedKind::BeforeId,
            b.canonical_id(),
        ));
    }

    let recommended_view = if ops
        .iter()
        .all(|op| matches!(op, EditOp::Moved | EditOp::Renamed | EditOp::CosmeticOnly))
    {
        RecommendedView::Collapsed
    } else {
        diff_res.recommended_view
    };

    Some(NodeDelta {
        handle: String::new(),
        id: a.canonical_id(),
        kind: a.kind,
        subkind: a.subkind.clone(),
        name: a.name.clone(),
        qualified_name: a.qualified_name.clone(),
        visibility: a.visibility,
        role: NodeRole::Changed,
        ops,
        signals: Vec::new(),
        related_symbols,
        cross_refs: Vec::new(),
        preservation_ratio: Some(diff_res.preservation_ratio),
        fragmentation: Some(diff_res.fragmentation),
        recommended_view,
        before_span: Some(b.span.clone()),
        after_span: Some(a.span.clone()),
        structural_hunks: if include_projection {
            Some(diff_res.structural_hunks)
        } else {
            None
        },
        text_diff: if include_projection {
            Some(diff_res.text_diff)
        } else {
            None
        },
    })
}

/// Builds a changed node for a newly created symbol.
pub(crate) fn build_created_node(
    after_symbol: &ExtractedSymbol,
    after_pf: &ParsedFile,
    extracted_from: Option<&ExtractedSymbol>,
    include_projection: bool,
) -> NodeDelta {
    let mut ops = vec![EditOp::Created];
    let mut related_symbols = Vec::new();
    if let Some(source_symbol) = extracted_from {
        ops.push(EditOp::ExtractedFrom);
        related_symbols.push(make_related_symbol(
            RelatedKind::ExtractedFrom,
            source_symbol.canonical_id(),
        ));
    }

    NodeDelta {
        handle: String::new(),
        id: after_symbol.canonical_id(),
        kind: after_symbol.kind,
        subkind: after_symbol.subkind.clone(),
        name: after_symbol.name.clone(),
        qualified_name: after_symbol.qualified_name.clone(),
        visibility: after_symbol.visibility,
        role: NodeRole::Changed,
        ops,
        signals: Vec::new(),
        related_symbols,
        cross_refs: Vec::new(),
        preservation_ratio: None,
        fragmentation: None,
        recommended_view: RecommendedView::TextDiff,
        before_span: None,
        after_span: Some(after_symbol.span.clone()),
        structural_hunks: if include_projection {
            Some(Vec::new())
        } else {
            None
        },
        text_diff: if include_projection {
            Some(unified_diff(
                &after_symbol.file,
                &after_symbol.file,
                "",
                slice_span(&after_pf.source, &after_symbol.span),
                1,
                after_symbol.span.start_line,
            ))
        } else {
            None
        },
    }
}

/// Builds a changed node for a deleted symbol, optionally linked to a consolidation target.
pub(crate) fn build_deleted_node(
    before_symbol: &ExtractedSymbol,
    before_pf: &ParsedFile,
    consolidated_into: Option<&ExtractedSymbol>,
    include_projection: bool,
) -> NodeDelta {
    build_deleted_node_with_target_id(
        before_symbol,
        before_pf,
        consolidated_into.map(|target_symbol| target_symbol.canonical_id()),
        include_projection,
    )
}

/// Builds a changed node for a deleted symbol linked to a consolidation target canonical id.
pub(crate) fn build_deleted_node_with_target_id(
    before_symbol: &ExtractedSymbol,
    before_pf: &ParsedFile,
    consolidated_target_id: Option<String>,
    include_projection: bool,
) -> NodeDelta {
    let mut related_symbols = Vec::new();
    if let Some(target_id) = consolidated_target_id {
        related_symbols.push(make_related_symbol(
            RelatedKind::ConsolidatedInto,
            target_id,
        ));
    }

    NodeDelta {
        handle: String::new(),
        id: before_symbol.canonical_id(),
        kind: before_symbol.kind,
        subkind: before_symbol.subkind.clone(),
        name: before_symbol.name.clone(),
        qualified_name: before_symbol.qualified_name.clone(),
        visibility: before_symbol.visibility,
        role: NodeRole::Changed,
        ops: vec![EditOp::Deleted],
        signals: Vec::new(),
        related_symbols,
        cross_refs: Vec::new(),
        preservation_ratio: None,
        fragmentation: None,
        recommended_view: RecommendedView::TextDiff,
        before_span: Some(before_symbol.span.clone()),
        after_span: None,
        structural_hunks: if include_projection {
            Some(Vec::new())
        } else {
            None
        },
        text_diff: if include_projection {
            Some(unified_diff(
                &before_symbol.file,
                &before_symbol.file,
                slice_span(&before_pf.source, &before_symbol.span),
                "",
                before_symbol.span.start_line,
                1,
            ))
        } else {
            None
        },
    }
}

/// Stage 2: match before/after symbols, detect extracted functions, and produce changed nodes
/// plus line-coverage and projection-key metadata.
pub(crate) fn analyze_changed_nodes(
    inputs: &PreparedInputs,
    package_roots: &[String],
    include_projection: bool,
) -> NodeAnalysis {
    let before_parsed = &inputs.before_parsed;
    let after_parsed = &inputs.after_parsed;
    let renamed_files = &inputs.renamed_files;

    // Collect all symbols across parsed files
    let mut before_symbols: Vec<ExtractedSymbol> = Vec::new();
    for pf in before_parsed.values() {
        before_symbols.extend(pf.symbols.iter().cloned());
    }
    let mut after_symbols: Vec<ExtractedSymbol> = Vec::new();
    for pf in after_parsed.values() {
        after_symbols.extend(pf.symbols.iter().cloned());
    }
    let before_file_hashes: HashMap<String, String> = before_parsed
        .iter()
        .map(|(file, pf)| {
            (
                file.clone(),
                ContentHash::hash_bytes(pf.source.as_bytes()).to_hex(),
            )
        })
        .collect();
    let after_file_hashes: HashMap<String, String> = after_parsed
        .iter()
        .map(|(file, pf)| {
            (
                file.clone(),
                ContentHash::hash_bytes(pf.source.as_bytes()).to_hex(),
            )
        })
        .collect();

    // Deterministic entity matching
    let mut matched = match_entities_lazy(
        &mut before_symbols,
        &mut after_symbols,
        renamed_files,
        before_parsed,
        after_parsed,
    );
    let precomputed_after_call_edges = detect_extracted_functions(
        &mut matched,
        &mut before_symbols,
        &mut after_symbols,
        before_parsed,
        after_parsed,
        package_roots,
    );

    let mut nodes: Vec<NodeDelta> = Vec::new();
    let mut projection_keys = ProjectionKeys::default();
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
                let b_pf = &before_parsed[&before_symbols[before_idx].file];
                let a_pf = &after_parsed[&after_symbols[after_idx].file];
                let Some(node) = build_matched_node(
                    b_pf,
                    a_pf,
                    &mut before_symbols[before_idx],
                    &mut after_symbols[after_idx],
                    moved,
                    renamed,
                    include_projection,
                ) else {
                    continue;
                };
                let b = &before_symbols[before_idx];
                let a = &after_symbols[after_idx];

                covered_before_lines
                    .entry(b.file.clone())
                    .or_default()
                    .push((b.span.start_line, b.span.end_line));
                covered_after_lines
                    .entry(a.file.clone())
                    .or_default()
                    .push((a.span.start_line, a.span.end_line));

                let before_hash = before_file_hashes.get(&b.file).cloned();
                let after_hash = after_file_hashes.get(&a.file).cloned();
                projection_keys.record_parsed_entry(&b.file, before_hash.as_deref());
                projection_keys.record_parsed_entry(&a.file, after_hash.as_deref());
                projection_keys.insert(a.canonical_id(), before_hash, after_hash);
                nodes.push(node);
            }
            MatchedEntity::Created {
                after_idx,
                extracted_from,
            } => {
                let a = &after_symbols[after_idx];
                let a_pf = &after_parsed[&a.file];
                let extracted_from_sym = extracted_from.map(|src_idx| &after_symbols[src_idx]);
                let node = build_created_node(a, a_pf, extracted_from_sym, include_projection);

                covered_after_lines
                    .entry(a.file.clone())
                    .or_default()
                    .push((a.span.start_line, a.span.end_line));

                let after_hash = after_file_hashes.get(&a.file).cloned();
                projection_keys.record_parsed_entry(&a.file, after_hash.as_deref());
                projection_keys.insert(a.canonical_id(), None, after_hash);
                nodes.push(node);
            }
            MatchedEntity::Deleted {
                before_idx,
                consolidated_into,
            } => {
                let b = &before_symbols[before_idx];
                let b_pf = &before_parsed[&b.file];
                let consolidated = consolidated_into.map(|target_idx| &after_symbols[target_idx]);
                let node = build_deleted_node(b, b_pf, consolidated, include_projection);

                covered_before_lines
                    .entry(b.file.clone())
                    .or_default()
                    .push((b.span.start_line, b.span.end_line));

                let before_hash = before_file_hashes.get(&b.file).cloned();
                projection_keys.record_parsed_entry(&b.file, before_hash.as_deref());
                projection_keys.insert(b.canonical_id(), before_hash, None);
                nodes.push(node);
            }
        }
    }

    NodeAnalysis {
        nodes,
        projection_keys,
        covered_before_lines,
        covered_after_lines,
        precomputed_after_call_edges,
    }
}

/// Stage 3: compute import, call, type-reference, and member edges for the analyzed changes.
pub(crate) fn compute_edges_for_analysis(
    inputs: &PreparedInputs,
    analysis: &NodeAnalysis,
    package_roots: &[String],
) -> Vec<EdgeDelta> {
    compute_edges(
        &inputs.before_parsed,
        &inputs.after_parsed,
        &inputs.renamed_files,
        &analysis.nodes,
        package_roots,
        analysis.precomputed_after_call_edges.as_ref(),
    )
}

/// Stage 4: conservation of diff. Return file-level hunks outside changed symbols and imports.
pub(crate) fn compute_uncovered_hunks(
    changed_files: &[ChangedFile],
    inputs: &PreparedInputs,
    analysis: &NodeAnalysis,
) -> Vec<RawFileDiff> {
    let mut uncovered = Vec::new();
    for cf in changed_files {
        let b_path = cf.before_path.as_deref().unwrap_or(&cf.path);
        let has_parsed = inputs.before_parsed.contains_key(b_path)
            || inputs.after_parsed.contains_key(&cf.path);
        if !has_parsed {
            continue;
        }
        let mut cov_a = analysis
            .covered_after_lines
            .get(&cf.path)
            .cloned()
            .unwrap_or_default();
        if let Some(apf) = inputs.after_parsed.get(&cf.path) {
            for imp in &apf.imports {
                cov_a.push((imp.span.start_line, imp.span.end_line));
            }
        }
        let mut cov_b = analysis
            .covered_before_lines
            .get(b_path)
            .cloned()
            .unwrap_or_default();
        if let Some(bpf) = inputs.before_parsed.get(b_path) {
            for imp in &bpf.imports {
                cov_b.push((imp.span.start_line, imp.span.end_line));
            }
        }

        if let Some(raw) = find_uncovered_hunk(cf, &cov_b, &cov_a) {
            uncovered.push(raw);
        }
    }
    uncovered
}

/// Stage 5: deterministically sort nodes, assign handles, cluster, and finalize shared facts.
pub(crate) fn assemble_delta(
    base_ref: &str,
    head_ref: &str,
    fidelity: BTreeMap<String, Fidelity>,
    mut nodes: Vec<NodeDelta>,
    edges: Vec<EdgeDelta>,
    unmapped_hunks: Vec<RawFileDiff>,
    package_roots: &[String],
) -> SystemDelta {
    // Sort nodes deterministically & assign handles (n1, n2, ...)
    nodes.sort_by(|a, b| a.id.cmp(&b.id));
    for (idx, n) in nodes.iter_mut().enumerate() {
        n.handle = format!("n{}", idx + 1);
    }

    // Cluster changed nodes into connected components
    let clusters = build_clusters(&nodes, &edges, package_roots);
    let mut delta = SystemDelta {
        base_ref: base_ref.to_string(),
        head_ref: head_ref.to_string(),
        fidelity,
        nodes,
        edges,
        clusters,
        files: Vec::new(),
        unmapped_hunks,
    };
    finalize_delta_facts(&mut delta);
    delta
}

fn compute_delta_from_files_with_roots_cached(
    base_ref: &str,
    head_ref: &str,
    changed_files: &[ChangedFile],
    package_roots: &[String],
    parse_cache: &mut ParsedStateCache,
    include_projection: bool,
) -> Result<(SystemDelta, ProjectionKeys)> {
    let prepared = prepare_inputs(changed_files, parse_cache);
    let analysis = analyze_changed_nodes(&prepared, package_roots, include_projection);
    let edges = compute_edges_for_analysis(&prepared, &analysis, package_roots);
    let uncovered = compute_uncovered_hunks(changed_files, &prepared, &analysis);

    let PreparedInputs {
        before_parsed: _,
        after_parsed: _,
        renamed_files: _,
        fidelity,
        unmapped_hunks: initial_unmapped,
    } = prepared;
    let mut unmapped_hunks = initial_unmapped;
    unmapped_hunks.extend(uncovered);

    let NodeAnalysis {
        nodes,
        projection_keys,
        ..
    } = analysis;
    let delta = assemble_delta(
        base_ref,
        head_ref,
        fidelity,
        nodes,
        edges,
        unmapped_hunks,
        package_roots,
    );
    Ok((delta, projection_keys))
}

pub(crate) fn make_related_symbol(kind: RelatedKind, id: String) -> RelatedSymbol {
    let name = fallback_related_name(&id);
    RelatedSymbol {
        kind,
        id,
        name,
        in_delta: false,
        handle: None,
    }
}

fn fallback_related_name(id: &str) -> String {
    let stripped = id
        .strip_prefix("sym:")
        .or_else(|| id.strip_prefix("mod:"))
        .or_else(|| id.strip_prefix("file:"))
        .unwrap_or(id);
    let name = match stripped.find(':') {
        Some(idx) => &stripped[idx + 1..],
        None => stripped,
    };
    if name.is_empty() {
        stripped.to_string()
    } else {
        name.to_string()
    }
}

fn span_line_count(span: Option<&SourceSpan>) -> usize {
    span.map(|s| s.end_line.saturating_sub(s.start_line) + 1)
        .unwrap_or(0)
}

fn compute_node_signals(node: &NodeDelta, unchanged_caller_count: usize) -> Vec<NodeSignal> {
    let mut signals = Vec::new();
    if node.role != NodeRole::Changed {
        return signals;
    }

    if node.ops.contains(&EditOp::VisibilityChanged) && node.visibility == Visibility::Public {
        signals.push(NodeSignal::VisibilityWidened);
    }
    if node.ops.contains(&EditOp::SignatureChanged) && node.visibility == Visibility::Public {
        signals.push(NodeSignal::PublicSignatureChanged);
    }

    let before_lines = span_line_count(node.before_span.as_ref());
    let after_lines = span_line_count(node.after_span.as_ref());
    let net_growth = after_lines as isize - before_lines as isize;
    if matches!(node.kind, NodeKind::Function | NodeKind::Method)
        && before_lines > 0
        && net_growth >= 40
    {
        signals.push(NodeSignal::FunctionGrowth {
            before_lines,
            after_lines,
            net_growth: net_growth as usize,
        });
    }

    if unchanged_caller_count > 0 {
        signals.push(NodeSignal::UnchangedCallerImpact {
            count: unchanged_caller_count,
        });
    }

    signals
}

fn aggregate_signals(
    visibility_count: usize,
    contract_count: usize,
    bloat_count: usize,
    added_imports: usize,
    unchanged_callers: usize,
) -> Vec<AggregateSignal> {
    let mut signals = Vec::new();
    if added_imports > 0 {
        signals.push(AggregateSignal::AddedImports {
            count: added_imports,
        });
    }
    if visibility_count > 0 {
        signals.push(AggregateSignal::VisibilityWidened {
            count: visibility_count,
        });
    }
    if contract_count > 0 {
        signals.push(AggregateSignal::PublicSignatureChanged {
            count: contract_count,
        });
    }
    if bloat_count > 0 {
        signals.push(AggregateSignal::FunctionGrowth {
            count: bloat_count,
        });
    }
    if unchanged_callers > 0 {
        signals.push(AggregateSignal::UnchangedCallerImpact {
            count: unchanged_callers,
        });
    }
    signals
}

/// Recomputes all shared semantic facts on a delta. Idempotent; called after delta construction
/// and again after unchanged-caller enrichment so both surfaces read one canonical model.
pub fn finalize_delta_facts(delta: &mut SystemDelta) {
    finalize_delta_facts_with_caller_overrides(delta, None);
}

/// Variant used by capped unchanged-caller enrichment: `caller_overrides` supplies exact
/// impacted-caller sets for targets whose context edges were truncated.
pub(crate) fn finalize_delta_facts_with_caller_overrides(
    delta: &mut SystemDelta,
    caller_overrides: Option<&HashMap<String, HashSet<String>>>,
) {
    let context_node_ids: HashSet<String> = delta
        .nodes
        .iter()
        .filter(|n| n.role == NodeRole::Context)
        .map(|n| n.id.clone())
        .collect();
    let mut context_callers_by_target: HashMap<String, HashSet<String>> = HashMap::new();
    for edge in &delta.edges {
        if edge.change == EdgeChange::UnchangedImpacted
            && matches!(edge.kind, EdgeKind::Calls | EdgeKind::ReferencesType)
            && context_node_ids.contains(&edge.from)
        {
            context_callers_by_target
                .entry(edge.to.clone())
                .or_default()
                .insert(edge.from.clone());
        }
    }
    if let Some(overrides) = caller_overrides {
        for (target, callers) in overrides {
            context_callers_by_target
                .entry(target.clone())
                .or_default()
                .extend(callers.iter().cloned());
        }
    }
    let node_caller_counts: HashMap<String, usize> = context_callers_by_target
        .iter()
        .map(|(target, callers)| (target.clone(), callers.len()))
        .collect();

    let node_info: HashMap<String, (String, String)> = delta
        .nodes
        .iter()
        .map(|n| (n.id.clone(), (n.qualified_name.clone(), n.handle.clone())))
        .collect();

    for node in &mut delta.nodes {
        for rel in &mut node.related_symbols {
            if let Some((name, handle)) = node_info.get(&rel.id) {
                rel.name = name.clone();
                rel.in_delta = true;
                rel.handle = Some(handle.clone());
            } else {
                rel.name = fallback_related_name(&rel.id);
                rel.in_delta = false;
                rel.handle = None;
            }
        }
        node.signals.clear();
        if node.role == NodeRole::Changed {
            let caller_count = node_caller_counts.get(&node.id).copied().unwrap_or(0);
            let signals = compute_node_signals(node, caller_count);
            node.signals = signals;
        }
    }

    {
        let nodes_by_id: HashMap<&str, &NodeDelta> =
            delta.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
        for cluster in &mut delta.clusters {
            let mut visibility_count = 0usize;
            let mut contract_count = 0usize;
            let mut bloat_count = 0usize;
            for nid in &cluster.node_ids {
                if let Some(node) = nodes_by_id.get(nid.as_str()) {
                    for signal in &node.signals {
                        match signal {
                            NodeSignal::VisibilityWidened => visibility_count += 1,
                            NodeSignal::PublicSignatureChanged => contract_count += 1,
                            NodeSignal::FunctionGrowth { .. } => bloat_count += 1,
                            NodeSignal::UnchangedCallerImpact { .. } => {}
                        }
                    }
                }
            }
            cluster.signals = aggregate_signals(
                visibility_count,
                contract_count,
                bloat_count,
                cluster.stats.added_cross_module_edges,
                cluster.stats.impacted_unchanged_callers,
            );
        }
    }

    fn category_rank(category: ClusterCategory) -> u8 {
        match category {
            ClusterCategory::Boundary | ClusterCategory::Logic => 0,
            ClusterCategory::Mechanical => 1,
            ClusterCategory::Unmapped => 2,
        }
    }
    fn cluster_score(cluster: &Cluster) -> usize {
        cluster.signals.len() * 4
            + cluster.stats.boundary_changes * 3
            + cluster.stats.added_cross_module_edges * 2
            + cluster.stats.changed_nodes
    }
    delta.clusters.sort_by(|a, b| {
        let rank_a = category_rank(a.category);
        let rank_b = category_rank(b.category);
        rank_a
            .cmp(&rank_b)
            .then_with(|| {
                if rank_a == 0 {
                    cluster_score(b).cmp(&cluster_score(a))
                } else {
                    b.stats.changed_nodes.cmp(&a.stats.changed_nodes)
                }
            })
            .then_with(|| a.category.cmp(&b.category))
            .then_with(|| a.node_ids.cmp(&b.node_ids))
    });
    for (idx, cluster) in delta.clusters.iter_mut().enumerate() {
        cluster.id = format!("c{}", idx + 1);
    }

    let node_roles: HashMap<String, NodeRole> = delta
        .nodes
        .iter()
        .map(|n| (n.id.clone(), n.role))
        .collect();
    let cluster_by_node: HashMap<String, String> = delta
        .clusters
        .iter()
        .flat_map(|cluster| {
            cluster
                .node_ids
                .iter()
                .map(move |nid| (nid.clone(), cluster.id.clone()))
        })
        .collect();
    let mut refs_by_source: HashMap<String, Vec<CrossRef>> = HashMap::new();
    for edge in &delta.edges {
        if !matches!(edge.kind, EdgeKind::Calls | EdgeKind::ReferencesType)
            || edge.from == edge.to
        {
            continue;
        }
        if node_roles.get(&edge.from) != Some(&NodeRole::Changed)
            || node_roles.get(&edge.to) != Some(&NodeRole::Changed)
        {
            continue;
        }
        let Some((target_name, target_handle)) = node_info.get(&edge.to) else {
            continue;
        };
        let refs = refs_by_source.entry(edge.from.clone()).or_default();
        if refs.iter().any(|existing| existing.target_id == edge.to) {
            continue;
        }
        refs.push(CrossRef {
            target_id: edge.to.clone(),
            target_name: target_name.clone(),
            target_handle: Some(target_handle.clone()),
            edge_kind: edge.kind,
            change: edge.change,
            resolution: edge.resolution,
            target_cluster_id: cluster_by_node.get(&edge.to).cloned(),
        });
    }
    for node in &mut delta.nodes {
        node.cross_refs = refs_by_source.remove(&node.id).unwrap_or_default();
    }

    let mut added_imports_by_file: HashMap<String, usize> = HashMap::new();
    for edge in &delta.edges {
        if edge.kind == EdgeKind::Imports && edge.change == EdgeChange::Added {
            let file = edge.from.strip_prefix("mod:").unwrap_or(&edge.from);
            *added_imports_by_file.entry(file.to_string()).or_insert(0) += 1;
        }
    }
    let mut files = Vec::new();
    {
        let mut nodes_by_file: BTreeMap<String, Vec<&NodeDelta>> = BTreeMap::new();
        for node in &delta.nodes {
            if node.role != NodeRole::Changed {
                continue;
            }
            if let Some(file) = node_file_path(node) {
                nodes_by_file
                    .entry(file.to_string())
                    .or_default()
                    .push(node);
            }
        }
        for (file, nodes) in nodes_by_file {
            let mut visibility_count = 0usize;
            let mut contract_count = 0usize;
            let mut bloat_count = 0usize;
            let mut caller_ids: HashSet<String> = HashSet::new();
            for node in nodes {
                for signal in &node.signals {
                    match signal {
                        NodeSignal::VisibilityWidened => visibility_count += 1,
                        NodeSignal::PublicSignatureChanged => contract_count += 1,
                        NodeSignal::FunctionGrowth { .. } => bloat_count += 1,
                        NodeSignal::UnchangedCallerImpact { count } => {
                            if let Some(callers) = context_callers_by_target.get(&node.id) {
                                caller_ids.extend(callers.iter().cloned());
                            } else if *count > 0 {
                                caller_ids.insert(node.id.clone());
                            }
                        }
                    }
                }
            }
            let signals = aggregate_signals(
                visibility_count,
                contract_count,
                bloat_count,
                added_imports_by_file.get(&file).copied().unwrap_or(0),
                caller_ids.len(),
            );
            files.push(FileSummary { file, signals });
        }
    }
    delta.files = files;
}

/// Detects newly created functions or methods whose body matches a substantial
/// deleted subtree (or ordered deleted token sequence) from a modified caller
/// that now calls them, populating `MatchedEntity::Created.extracted_from`.
/// Returns the computed `after_call_edges` if evaluated, so `compute_edges` can reuse them.
fn detect_extracted_functions(
    matched: &mut [MatchedEntity],
    before_symbols: &mut [ExtractedSymbol],
    after_symbols: &mut [ExtractedSymbol],
    before_parsed: &HashMap<String, Arc<ParsedFile>>,
    after_parsed: &HashMap<String, Arc<ParsedFile>>,
    package_roots: &[String],
) -> Option<BTreeSet<(String, String)>> {
    let mut helper_indices = Vec::new();
    let candidate_helpers: HashSet<String> = matched
        .iter()
        .filter_map(|entry| match entry {
            MatchedEntity::Created { after_idx, .. } => {
                let sym = &after_symbols[*after_idx];
                if matches!(sym.kind, NodeKind::Function | NodeKind::Method)
                    && sym.body_span.is_some()
                {
                    helper_indices.push(*after_idx);
                    Some(sym.canonical_id())
                } else {
                    None
                }
            }
            _ => None,
        })
        .collect();

    if candidate_helpers.is_empty() {
        return None;
    }

    for after_idx in helper_indices {
        if let Some(pf) = after_parsed.get(&after_symbols[after_idx].file) {
            ensure_symbol_fingerprints(pf, &mut after_symbols[after_idx]);
        }
    }

    // Index modified matched callers by their `after` canonical id
    let mut modified_callers: HashMap<String, (usize, usize)> = HashMap::new();
    for entry in matched.iter() {
        if let MatchedEntity::Matched {
            before_idx,
            after_idx,
            ..
        } = *entry
        {
            if before_symbols[before_idx].body_span.is_none()
                || after_symbols[after_idx].body_span.is_none()
            {
                continue;
            }
            let b_pf = &before_parsed[&before_symbols[before_idx].file];
            let a_pf = &after_parsed[&after_symbols[after_idx].file];
            if slice_span(&b_pf.source, &before_symbols[before_idx].span)
                == slice_span(&a_pf.source, &after_symbols[after_idx].span)
            {
                continue;
            }
            ensure_symbol_fingerprints(b_pf, &mut before_symbols[before_idx]);
            ensure_symbol_fingerprints(a_pf, &mut after_symbols[after_idx]);
            let b = &before_symbols[before_idx];
            let a = &after_symbols[after_idx];
            if b.normalized_ast_hash == a.normalized_ast_hash {
                continue;
            }
            if let (Some(bh), Some(ah)) = (b.body_ast_hash, a.body_ast_hash)
                && bh == ah
            {
                continue;
            }
            modified_callers.insert(a.canonical_id(), (before_idx, after_idx));
        }
    }

    if modified_callers.is_empty() {
        return None;
    }

    let after_sym_by_name = index_symbols_by_name(after_parsed);
    let after_call_edges = collect_scoped_call_edges(
        after_parsed,
        &after_sym_by_name,
        &HashMap::new(),
        package_roots,
    );

    // Map each candidate helper id to the modified callers that now call it
    let mut callers_for_helper: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
    for (caller_id, callee_id) in &after_call_edges {
        if !candidate_helpers.contains(callee_id) {
            continue;
        }
        if let Some(&pair) = modified_callers.get(caller_id) {
            callers_for_helper
                .entry(callee_id.clone())
                .or_default()
                .push(pair);
        }
    }

    if callers_for_helper.is_empty() {
        return Some(after_call_edges);
    }

    let mut deleted_cache: HashMap<(usize, usize), Option<DeletedCallerData>> = HashMap::new();

    for entry in matched.iter_mut() {
        let MatchedEntity::Created {
            after_idx,
            extracted_from,
        } = entry
        else {
            continue;
        };

        let helper = &after_symbols[*after_idx];
        if !matches!(helper.kind, NodeKind::Function | NodeKind::Method)
            || helper.body_span.is_none()
        {
            continue;
        }
        let helper_id = helper.canonical_id();
        let Some(caller_pairs) = callers_for_helper.get(&helper_id) else {
            continue;
        };
        let Some(h_pf) = after_parsed.get(&helper.file) else {
            continue;
        };

        let mut best: Option<(f32, bool, bool, String, usize)> = None;
        for &(caller_b_idx, caller_a_idx) in caller_pairs {
            let deleted_opt = deleted_cache
                .entry((caller_b_idx, caller_a_idx))
                .or_insert_with(|| {
                    let b = &before_symbols[caller_b_idx];
                    let a = &after_symbols[caller_a_idx];
                    let b_pf = before_parsed.get(&b.file)?;
                    let a_pf = after_parsed.get(&a.file)?;
                    compute_deleted_caller_data(
                        a_pf.lang.adapter(),
                        &b_pf.tree,
                        &b_pf.source,
                        &b.span,
                        b.body_span.as_ref(),
                        &a_pf.tree,
                        &a_pf.source,
                        &a.span,
                        a.body_span.as_ref(),
                    )
                });
            let Some(deleted) = deleted_opt.as_ref() else {
                continue;
            };

            let Some(score) = score_extracted_body(
                h_pf.lang.adapter(),
                deleted,
                &h_pf.tree,
                &h_pf.source,
                &helper.span,
                helper.body_span.as_ref(),
                &helper.body_tokens,
            ) else {
                continue;
            };

            let a_caller = &after_symbols[caller_a_idx];
            let same_file = a_caller.file == helper.file;
            let same_owner =
                a_caller.owner_name.is_some() && a_caller.owner_name == helper.owner_name;
            let caller_cid = a_caller.canonical_id();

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
                best = Some((score, same_file, same_owner, caller_cid, caller_a_idx));
            }
        }

        if let Some((_, _, _, _, caller_a_idx)) = best {
            *extracted_from = Some(caller_a_idx);
        }
    }

    Some(after_call_edges)
}

pub(crate) fn compute_import_edges(
    before_parsed: &HashMap<String, Arc<ParsedFile>>,
    after_parsed: &HashMap<String, Arc<ParsedFile>>,
    renamed_files: &HashMap<String, String>,
) -> Vec<EdgeDelta> {
    let mut edges = Vec::new();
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
            edges.push(EdgeDelta {
                from: format!("mod:{file}"),
                to: format!("mod:{imp}"),
                kind: EdgeKind::Imports,
                change: EdgeChange::Added,
                resolution: Resolution::Exact,
            });
        }
        for imp in b_set.difference(a_set) {
            edges.push(EdgeDelta {
                from: format!("mod:{file}"),
                to: format!("mod:{imp}"),
                kind: EdgeKind::Imports,
                change: EdgeChange::Removed,
                resolution: Resolution::Exact,
            });
        }
    }
    edges
}

/// Converts before/after scoped call or type-reference edge sets into delta edges, keeping
/// only edges incident to changed nodes.
pub(crate) fn edge_deltas_from_sets(
    before_edges: &BTreeSet<(String, String)>,
    after_edges: &BTreeSet<(String, String)>,
    changed_ids: &HashSet<&str>,
    kind: EdgeKind,
) -> Vec<EdgeDelta> {
    let mut edges = Vec::new();
    for (from, to) in after_edges.difference(before_edges) {
        if changed_ids.contains(from.as_str()) || changed_ids.contains(to.as_str()) {
            edges.push(EdgeDelta {
                from: from.clone(),
                to: to.clone(),
                kind,
                change: EdgeChange::Added,
                resolution: Resolution::Approximate,
            });
        }
    }
    for (from, to) in before_edges.difference(after_edges) {
        if changed_ids.contains(from.as_str()) || changed_ids.contains(to.as_str()) {
            edges.push(EdgeDelta {
                from: from.clone(),
                to: to.clone(),
                kind,
                change: EdgeChange::Removed,
                resolution: Resolution::Approximate,
            });
        }
    }
    // Preserved edges between two changed nodes keep existing call chains intact in flows.
    for (from, to) in after_edges.intersection(before_edges) {
        if changed_ids.contains(from.as_str()) && changed_ids.contains(to.as_str()) {
            edges.push(EdgeDelta {
                from: from.clone(),
                to: to.clone(),
                kind,
                change: EdgeChange::UnchangedImpacted,
                resolution: Resolution::Approximate,
            });
        }
    }
    edges
}

pub(crate) fn compute_member_of_edges(
    after_parsed: &HashMap<String, Arc<ParsedFile>>,
    changed_ids: &HashSet<&str>,
) -> Vec<EdgeDelta> {
    let mut edges = Vec::new();
    let mut all_after_files: Vec<&str> = after_parsed.keys().map(String::as_str).collect();
    all_after_files.sort_unstable();
    for file in all_after_files {
        if let Some(pf) = after_parsed.get(file) {
            for sym in &pf.symbols {
                if let Some(owner) = &sym.owner_name {
                    let sym_id = sym.canonical_id();
                    if changed_ids.contains(sym_id.as_str()) {
                        let owner_id = format!("sym:{file}:{owner}");
                        edges.push(EdgeDelta {
                            from: sym_id,
                            to: owner_id,
                            kind: EdgeKind::MemberOf,
                            change: EdgeChange::UnchangedImpacted,
                            resolution: Resolution::Exact,
                        });
                    }
                }
            }
        }
    }
    edges
}

fn compute_edges(
    before_parsed: &HashMap<String, Arc<ParsedFile>>,
    after_parsed: &HashMap<String, Arc<ParsedFile>>,
    renamed_files: &HashMap<String, String>,
    changed_nodes: &[NodeDelta],
    package_roots: &[String],
    precomputed_after_call_edges: Option<&BTreeSet<(String, String)>>,
) -> Vec<EdgeDelta> {
    let mut edges = compute_import_edges(before_parsed, after_parsed, renamed_files);
    let changed_ids: HashSet<&str> = changed_nodes.iter().map(|n| n.id.as_str()).collect();

    // Intra-file & import-scoped cross-file call edges
    let before_sym_by_name = index_symbols_by_name(before_parsed);
    let before_call_edges = collect_scoped_call_edges(
        before_parsed,
        &before_sym_by_name,
        renamed_files,
        package_roots,
    );
    let after_call_edges = precomputed_after_call_edges.cloned().unwrap_or_else(|| {
        let after_sym_by_name = index_symbols_by_name(after_parsed);
        collect_scoped_call_edges(
            after_parsed,
            &after_sym_by_name,
            &HashMap::new(),
            package_roots,
        )
    });
    edges.extend(edge_deltas_from_sets(
        &before_call_edges,
        &after_call_edges,
        &changed_ids,
        EdgeKind::Calls,
    ));

    // Intra-file & import-scoped cross-file type-reference edges
    let after_types_by_name = index_type_symbols_by_name(after_parsed);
    let before_types_by_name = index_type_symbols_by_name(before_parsed);
    let before_type_edges = collect_scoped_type_ref_edges(
        before_parsed,
        &before_types_by_name,
        renamed_files,
        package_roots,
    );
    let after_type_edges = collect_scoped_type_ref_edges(
        after_parsed,
        &after_types_by_name,
        &HashMap::new(),
        package_roots,
    );
    edges.extend(edge_deltas_from_sets(
        &before_type_edges,
        &after_type_edges,
        &changed_ids,
        EdgeKind::ReferencesType,
    ));

    // `member_of` edges for changed methods (e.g. Rust impl methods or TS class methods)
    edges.extend(compute_member_of_edges(after_parsed, &changed_ids));

    let mut seen = HashSet::new();
    edges.retain(|e| seen.insert((e.from.clone(), e.to.clone(), e.kind, e.change)));
    edges
}

pub(crate) fn index_symbols_by_name(
    parsed: &HashMap<String, Arc<ParsedFile>>,
) -> HashMap<String, Vec<(String, String)>> {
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

pub(crate) fn index_type_symbols_by_name(
    parsed: &HashMap<String, Arc<ParsedFile>>,
) -> HashMap<String, Vec<(String, String)>> {
    let mut map: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for (file, pf) in parsed {
        for sym in &pf.symbols {
            if matches!(sym.kind, change_model::NodeKind::Type | change_model::NodeKind::Class)
            {
                map.entry(sym.name.clone())
                    .or_default()
                    .push((file.clone(), sym.canonical_id()));
            }
        }
    }
    map
}

/// Resolves type references for one source file.
pub(crate) fn collect_scoped_type_ref_edges_for_file(
    file: &str,
    pf: &ParsedFile,
    type_sym_by_name: &HashMap<String, Vec<(String, String)>>,
    renamed_files: &HashMap<String, String>,
    package_roots: &[String],
) -> BTreeSet<(String, String)> {
    let mut edges = BTreeSet::new();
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
            if type_ref_matches_symbol(
                file,
                target_file,
                &tref.type_name,
                &import_strings,
                package_roots,
                pf.lang,
            ) {
                let norm_target = if let Some(new_file) = renamed_files.get(target_file) {
                    target_id.replacen(target_file, new_file, 1)
                } else {
                    target_id.clone()
                };
                edges.insert((consumer_id.clone(), norm_target));
            }
        }
    }
    edges
}

/// Resolves type references strictly within the same file OR to files explicitly referenced by imports.
fn collect_scoped_type_ref_edges(
    parsed: &HashMap<String, Arc<ParsedFile>>,
    type_sym_by_name: &HashMap<String, Vec<(String, String)>>,
    renamed_files: &HashMap<String, String>,
    package_roots: &[String],
) -> BTreeSet<(String, String)> {
    let mut edges = BTreeSet::new();
    for (file, pf) in parsed {
        edges.extend(collect_scoped_type_ref_edges_for_file(
            file,
            pf,
            type_sym_by_name,
            renamed_files,
            package_roots,
        ));
    }
    edges
}

/// Resolves calls for one source file.
pub(crate) fn collect_scoped_call_edges_for_file(
    file: &str,
    pf: &ParsedFile,
    sym_by_name: &HashMap<String, Vec<(String, String)>>,
    renamed_files: &HashMap<String, String>,
    package_roots: &[String],
) -> BTreeSet<(String, String)> {
    let mut edges = BTreeSet::new();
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

        let caller_owner = canonical_owner_name(&caller_id);
        for (target_file, target_id) in targets {
            if *target_id == caller_id {
                continue;
            }
            let target_owner = canonical_owner_name(target_id);
            if call_matches_symbol(
                file,
                target_file,
                &call.callee,
                target_owner,
                caller_owner,
                call,
                &import_strings,
                package_roots,
                pf.lang,
                false,
            ) {
                let norm_target = if let Some(new_file) = renamed_files.get(target_file) {
                    target_id.replacen(target_file, new_file, 1)
                } else {
                    target_id.clone()
                };
                edges.insert((caller_id.clone(), norm_target));
            }
        }
    }
    edges
}

/// Resolves calls strictly within the same file OR to files explicitly referenced by imports.
fn collect_scoped_call_edges(
    parsed: &HashMap<String, Arc<ParsedFile>>,
    sym_by_name: &HashMap<String, Vec<(String, String)>>,
    renamed_files: &HashMap<String, String>,
    package_roots: &[String],
) -> BTreeSet<(String, String)> {
    let mut edges = BTreeSet::new();
    for (file, pf) in parsed {
        edges.extend(collect_scoped_call_edges_for_file(
            file,
            pf,
            sym_by_name,
            renamed_files,
            package_roots,
        ));
    }
    edges
}

fn build_clusters(
    nodes: &[NodeDelta],
    edges: &[EdgeDelta],
    package_roots: &[String],
) -> Vec<Cluster> {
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

    // Build undirected adjacency among substantive changed nodes (from edges AND related symbols).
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
        for rel in &n.related_symbols {
            if subst_set.contains(rel.id.as_str()) {
                adj.entry(n.id.as_str()).or_default().push(rel.id.as_str());
                adj.entry(rel.id.as_str()).or_default().push(n.id.as_str());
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

    // Re-attach single-node hubs whose consumers all belong to a single multi-node cluster.
    let mut comp_of: HashMap<String, usize> = HashMap::new();
    for (idx, comp) in raw_comps.iter().enumerate() {
        for nid in comp {
            comp_of.insert(nid.clone(), idx);
        }
    }

    let mut sorted_hub_nodes: Vec<&str> = hub_nodes.iter().copied().collect();
    sorted_hub_nodes.sort_unstable();

    for hub_id in sorted_hub_nodes {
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
            let Some(&target_idx) = consumer_comps.iter().next() else {
                continue;
            };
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

        let (archetype, scope) = classify_cluster_with_roots(
            &comp,
            &node_map,
            edges,
            category,
            added_cross_module_edges,
            package_roots,
        );

        clusters.push(Cluster {
            id: String::new(),
            archetype,
            scope,
            summary: None,
            category,
            stats: ClusterStats {
                changed_nodes: comp.len(),
                boundary_changes,
                impacted_unchanged_callers: 0,
                added_cross_module_edges,
            },
            node_ids: comp,
            signals: Vec::new(),
        });
    }

    // Sort clusters: Boundary first, then Logic (largest first, then by node_ids)
    clusters.sort_by(|a, b| {
        a.category
            .cmp(&b.category)
            .then_with(|| b.stats.changed_nodes.cmp(&a.stats.changed_nodes))
            .then_with(|| a.node_ids.cmp(&b.node_ids))
    });

    if !mechanical_ids.is_empty() {
        mechanical_ids.sort();
        let (archetype, scope) = classify_cluster_with_roots(
            &mechanical_ids,
            &node_map,
            edges,
            ClusterCategory::Mechanical,
            0,
            package_roots,
        );
        clusters.push(Cluster {
            id: String::new(),
            archetype,
            scope,
            summary: None,
            category: ClusterCategory::Mechanical,
            stats: ClusterStats {
                changed_nodes: mechanical_ids.len(),
                ..Default::default()
            },
            node_ids: mechanical_ids,
            signals: Vec::new(),
        });
    }

    for (i, c) in clusters.iter_mut().enumerate() {
        c.id = format!("c{}", i + 1);
    }

    clusters
}

#[cfg(test)]
fn classify_cluster(
    comp: &[String],
    node_map: &HashMap<&str, &NodeDelta>,
    edges: &[EdgeDelta],
    category: ClusterCategory,
    added_cross_module_edges: usize,
) -> (ClusterArchetype, String) {
    classify_cluster_with_roots(
        comp,
        node_map,
        edges,
        category,
        added_cross_module_edges,
        &[],
    )
}

fn classify_cluster_with_roots(
    comp: &[String],
    node_map: &HashMap<&str, &NodeDelta>,
    edges: &[EdgeDelta],
    category: ClusterCategory,
    added_cross_module_edges: usize,
    package_roots: &[String],
) -> (ClusterArchetype, String) {
    let nodes: Vec<&NodeDelta> = comp
        .iter()
        .filter_map(|id| node_map.get(id.as_str()).copied())
        .collect();
    if nodes.is_empty() {
        return (ClusterArchetype::LogicUpdate, String::new());
    }

    let comp_set: HashSet<&str> = comp.iter().map(|s| s.as_str()).collect();
    let mut in_deg: HashMap<&str, usize> = HashMap::new();
    let mut out_deg: HashMap<&str, usize> = HashMap::new();
    for e in edges {
        if !comp_set.contains(e.from.as_str())
            || !comp_set.contains(e.to.as_str())
            || e.from == e.to
        {
            continue;
        }
        if matches!(e.kind, EdgeKind::Calls | EdgeKind::ReferencesType) {
            *out_deg.entry(e.from.as_str()).or_insert(0) += 1;
            *in_deg.entry(e.to.as_str()).or_insert(0) += 1;
        } else if e.kind == EdgeKind::MemberOf {
            *out_deg.entry(e.to.as_str()).or_insert(0) += 1;
            *in_deg.entry(e.from.as_str()).or_insert(0) += 1;
        }
    }

    let roots: HashSet<&str> = if nodes.len() > 1 {
        nodes
            .iter()
            .filter(|n| {
                in_deg.get(n.id.as_str()).copied().unwrap_or(0) == 0
                    && out_deg.get(n.id.as_str()).copied().unwrap_or(0) > 0
            })
            .map(|n| n.id.as_str())
            .collect()
    } else {
        HashSet::new()
    };

    let test_mod_spans: Vec<(&str, usize, usize)> = node_map
        .values()
        .filter(|n| {
            n.kind == NodeKind::Module
                && matches!(n.name.to_ascii_lowercase().as_str(), "test" | "tests")
        })
        .flat_map(|n| {
            n.after_span
                .iter()
                .chain(n.before_span.iter())
                .map(|sp| (sp.file.as_str(), sp.start_byte, sp.end_byte))
        })
        .collect();

    let all_tests = nodes.iter().all(|n| is_test_node(n, &test_mod_spans));

    let files: BTreeSet<&str> = nodes
        .iter()
        .filter_map(|n| node_file_path(n))
        .collect();
    let buckets: BTreeSet<String> = files
        .iter()
        .map(|f| scope_bucket(f, package_roots))
        .collect();

    let archetype = derive_cluster_archetype(
        &nodes,
        &roots,
        category,
        all_tests,
        added_cross_module_edges,
        files.len(),
        buckets.len(),
    );
    let scope = derive_cluster_scope(&nodes, &comp_set, edges, package_roots);

    (archetype, scope)
}

fn node_file_path(n: &NodeDelta) -> Option<&str> {
    n.after_span
        .as_ref()
        .or(n.before_span.as_ref())
        .map(|s| s.file.as_str())
}

fn is_modified_existing(n: &NodeDelta) -> bool {
    n.ops.iter().any(|op| {
        matches!(
            op,
            EditOp::BodyEdited
                | EditOp::BodyRewritten
                | EditOp::SignatureChanged
                | EditOp::VisibilityChanged
        )
    })
}

fn derive_cluster_archetype(
    nodes: &[&NodeDelta],
    roots: &HashSet<&str>,
    category: ClusterCategory,
    all_tests: bool,
    added_cross_module_edges: usize,
    distinct_files: usize,
    distinct_buckets: usize,
) -> ClusterArchetype {
    let total = nodes.len();
    let has_op = |op: EditOp| nodes.iter().any(|n| n.ops.contains(&op));
    let all_have_op = |op: EditOp| nodes.iter().all(|n| n.ops.contains(&op));
    let count_op = |op: EditOp| nodes.iter().filter(|n| n.ops.contains(&op)).count();

    if category == ClusterCategory::Mechanical
        || nodes.iter().all(|n| {
            n.ops
                .iter()
                .all(|op| matches!(op, EditOp::CosmeticOnly | EditOp::Moved | EditOp::Renamed))
        })
    {
        return ClusterArchetype::Mechanical;
    }

    if all_tests {
        return ClusterArchetype::Tests;
    }

    if all_have_op(EditOp::Created) {
        return ClusterArchetype::NewFeature;
    }

    if all_have_op(EditOp::Deleted) {
        return ClusterArchetype::Removal;
    }

    let has_public_contract_edit = nodes.iter().any(|n| {
        n.visibility == Visibility::Public
            && (n.ops.contains(&EditOp::SignatureChanged)
                || n.ops.contains(&EditOp::VisibilityChanged)
                || (matches!(n.kind, NodeKind::Type | NodeKind::Class)
                    && is_modified_existing(n)))
    });
    if has_public_contract_edit || category == ClusterCategory::Boundary {
        return ClusterArchetype::ApiChange;
    }

    if has_op(EditOp::ExtractedFrom)
        || has_op(EditOp::Wrapped)
        || has_op(EditOp::Unwrapped)
        || has_op(EditOp::Moved)
        || has_op(EditOp::Renamed)
    {
        return ClusterArchetype::Refactor;
    }

    let has_modified_root = !roots.is_empty()
        && nodes
            .iter()
            .any(|n| roots.contains(n.id.as_str()) && is_modified_existing(n));
    if !has_modified_root && count_op(EditOp::Created) * 2 > total {
        return ClusterArchetype::NewFeature;
    }
    if !has_modified_root && count_op(EditOp::Deleted) * 2 > total {
        return ClusterArchetype::Removal;
    }

    if distinct_buckets >= 2 || (added_cross_module_edges > 0 && distinct_files >= 2) {
        return ClusterArchetype::Wiring;
    }

    ClusterArchetype::LogicUpdate
}

fn is_test_node(n: &NodeDelta, test_mod_spans: &[(&str, usize, usize)]) -> bool {
    let name_lower = n.name.to_ascii_lowercase();
    if n.kind == NodeKind::Module && matches!(name_lower.as_str(), "test" | "tests") {
        return true;
    }
    let file = node_file_path(n).unwrap_or("");
    let file_lower = file.to_ascii_lowercase();
    if file_lower.contains("/tests/")
        || file_lower.contains("/__tests__/")
        || file_lower.contains(".test.")
        || file_lower.contains(".spec.")
        || file_lower.contains("_test.")
        || file_lower.starts_with("tests/")
    {
        return true;
    }
    if name_lower.starts_with("test_") || name_lower.starts_with("it_") {
        return true;
    }
    n.after_span
        .iter()
        .chain(n.before_span.iter())
        .any(|sp| {
            test_mod_spans.iter().any(|&(file, start, end)| {
                sp.file == file && sp.start_byte >= start && sp.end_byte <= end
            })
        })
}

fn derive_cluster_scope(
    nodes: &[&NodeDelta],
    comp_set: &HashSet<&str>,
    edges: &[EdgeDelta],
    package_roots: &[String],
) -> String {
    let files: Vec<&str> = nodes
        .iter()
        .filter_map(|n| node_file_path(n))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if files.is_empty() {
        return String::new();
    }

    let file_by_node: HashMap<&str, &str> = nodes
        .iter()
        .filter_map(|n| node_file_path(n).map(|f| (n.id.as_str(), f)))
        .collect();

    if files.len() == 1 {
        let file = files[0];
        let label = compact_file_label(file, package_roots);
        if let Some(owner) = common_type_owner(nodes) {
            let stem = file_stem(file);
            if !stem.eq_ignore_ascii_case(&owner) {
                return format!("{label} ({owner})");
            }
        }
        return label;
    }

    if files.len() == 2 {
        let f_a = files[0];
        let f_b = files[1];
        let b_a = scope_bucket(f_a, package_roots);
        let b_b = scope_bucket(f_b, package_roots);
        let directed = dominant_direction(f_a, f_b, comp_set, edges, |nid| {
            file_by_node.get(nid).map(|s| s.to_string())
        });

        let same_bucket = b_a == b_b && b_a != f_a && b_a != "src";
        if same_bucket {
            let n_a = short_file_name(f_a);
            let n_b = short_file_name(f_b);
            if n_a != n_b {
                return match directed {
                    Some((first, _)) if first == f_a => format!("{b_a} · {n_a}, {n_b}"),
                    Some(_) => format!("{b_a} · {n_b}, {n_a}"),
                    None => format!("{b_a} · {n_a}, {n_b}"),
                };
            }
        }

        let c_a = compact_file_label(f_a, package_roots);
        let c_b = compact_file_label(f_b, package_roots);
        return match directed {
            Some((first, _)) if first == f_a => format!("{c_a}, {c_b}"),
            Some(_) => format!("{c_b}, {c_a}"),
            None => format!("{c_a}, {c_b}"),
        };
    }

    let buckets: Vec<String> = files
        .iter()
        .map(|f| scope_bucket(f, package_roots))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    match buckets.len() {
        1 => {
            let bucket = &buckets[0];
            if files.len() == 3 {
                let names: Vec<&str> = files.iter().map(|f| short_file_name(f)).collect();
                let candidate = format!("{bucket} · {}", names.join(", "));
                if candidate.len() <= 44 {
                    return candidate;
                }
            }
            format!("{bucket} ({} files)", files.len())
        }
        2 => {
            let b_a = &buckets[0];
            let b_b = &buckets[1];
            let directed = dominant_direction(b_a, b_b, comp_set, edges, |nid| {
                file_by_node.get(nid).map(|f| scope_bucket(f, package_roots))
            });
            match directed {
                Some((first, second)) => format!("{first}, {second}"),
                None => format!("{b_a}, {b_b}"),
            }
        }
        _ => format!("{}, {} +{}", buckets[0], buckets[1], buckets.len() - 2),
    }
}

fn dominant_direction<F>(
    a: &str,
    b: &str,
    comp_set: &HashSet<&str>,
    edges: &[EdgeDelta],
    bucket_of: F,
) -> Option<(String, String)>
where
    F: Fn(&str) -> Option<String>,
{
    let mut a_to_b = 0usize;
    let mut b_to_a = 0usize;
    for e in edges {
        if !comp_set.contains(e.from.as_str()) || !comp_set.contains(e.to.as_str()) {
            continue;
        }
        if !matches!(
            e.kind,
            EdgeKind::Calls | EdgeKind::ReferencesType | EdgeKind::Imports
        ) {
            continue;
        }
        let Some(from_b) = bucket_of(e.from.as_str()) else {
            continue;
        };
        let Some(to_b) = bucket_of(e.to.as_str()) else {
            continue;
        };
        if from_b == a && to_b == b {
            a_to_b += 1;
        } else if from_b == b && to_b == a {
            b_to_a += 1;
        }
    }
    if a_to_b > b_to_a {
        Some((a.to_string(), b.to_string()))
    } else if b_to_a > a_to_b {
        Some((b.to_string(), a.to_string()))
    } else {
        None
    }
}

fn common_type_owner(nodes: &[&NodeDelta]) -> Option<String> {
    let mut owner: Option<&str> = None;
    for n in nodes {
        let cur = match n.kind {
            NodeKind::Class | NodeKind::Type => Some(n.name.as_str()),
            NodeKind::Method => n
                .qualified_name
                .rsplit_once("::")
                .or_else(|| n.qualified_name.rsplit_once('.'))
                .map(|(prefix, _)| prefix),
            _ => None,
        }?;
        if cur.is_empty() {
            return None;
        }
        match owner {
            None => owner = Some(cur),
            Some(prev) if prev == cur => {}
            Some(_) => return None,
        }
    }
    owner.map(|s| s.to_string())
}

fn short_file_name(file: &str) -> &str {
    file.rsplit('/').next().unwrap_or(file)
}

fn file_stem(file: &str) -> &str {
    let name = short_file_name(file);
    name.split('.').next().unwrap_or(name)
}

const MAX_RAW_DIFF_BYTES: usize = 256 * 1024;
const MAX_RAW_DIFF_LINES: usize = 4_000;

fn is_lockfile(path: &str) -> bool {
    let name = short_file_name(path);
    matches!(
        name,
        "package-lock.json"
            | "npm-shrinkwrap.json"
            | "Cargo.lock"
            | "yarn.lock"
            | "pnpm-lock.yaml"
            | "bun.lock"
            | "bun.lockb"
            | "poetry.lock"
            | "Gemfile.lock"
            | "composer.lock"
            | "go.sum"
            | "Pipfile.lock"
            | "uv.lock"
            | "flake.lock"
    )
}

fn count_lines_fast(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let newlines = text.bytes().filter(|&b| b == b'\n').count();
    if text.ends_with('\n') {
        newlines
    } else {
        newlines + 1
    }
}

fn make_decode_error_diff(cf: &ChangedFile) -> RawFileDiff {
    RawFileDiff {
        file: cf.path.clone(),
        reason: "decode_error".to_string(),
        added_lines: 0,
        removed_lines: 0,
        unified_diff: String::new(),
    }
}

fn make_raw_file_diff(cf: &ChangedFile, reason: &str) -> RawFileDiff {
    let before = cf.before_content.as_deref().unwrap_or("");
    let after = cf.after_content.as_deref().unwrap_or("");
    let b_path = cf.before_path.as_deref().unwrap_or(&cf.path);

    let lockfile = is_lockfile(&cf.path);
    let too_large_bytes = before.len().saturating_add(after.len()) > MAX_RAW_DIFF_BYTES;
    let before_lines = if lockfile || too_large_bytes {
        count_lines_fast(before)
    } else {
        0
    };
    let after_lines = if lockfile || too_large_bytes {
        count_lines_fast(after)
    } else {
        0
    };
    let (skip_diff, skip_label, b_lines, a_lines) = if lockfile {
        (true, "lockfile", before_lines, after_lines)
    } else if too_large_bytes {
        (true, "large file", before_lines, after_lines)
    } else {
        let bl = count_lines_fast(before);
        let al = count_lines_fast(after);
        if bl.saturating_add(al) > MAX_RAW_DIFF_LINES {
            (true, "large file", bl, al)
        } else {
            (false, "", bl, al)
        }
    };

    if skip_diff {
        let added = a_lines.saturating_sub(b_lines);
        let removed = b_lines.saturating_sub(a_lines);
        let unified = format!(
            "--- a/{b_path}\n+++ b/{}\n@@ -0,0 +0,0 @@\n# Diff omitted ({skip_label}: {b_lines} -> {a_lines} lines)\n",
            cf.path
        );
        return RawFileDiff {
            file: cf.path.clone(),
            reason: reason.to_string(),
            added_lines: added,
            removed_lines: removed,
            unified_diff: unified,
        };
    }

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

pub(crate) fn find_uncovered_hunk(
    cf: &ChangedFile,
    covered_before: &[(usize, usize)],
    covered_after: &[(usize, usize)],
) -> Option<RawFileDiff> {
    let before = cf.before_content.as_deref().unwrap_or("");
    let after = cf.after_content.as_deref().unwrap_or("");
    if before == after {
        return None;
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use change_model::SourceSpan;

    #[test]
    fn delta_parse_cache_reuses_untouched_dirty_files_and_matches_fresh() {
        let mk = |path: &str, before: Option<&str>, after: Option<&str>| ChangedFile {
            path: path.to_string(),
            before_path: None,
            status: if before.is_none() {
                FileStatus::Added
            } else {
                FileStatus::Modified
            },
            before_content: before.map(str::to_string),
            after_content: after.map(str::to_string),
        };
        let a_before = "export function alpha(x: number) { return x + 1; }\n";
        let a_after_v1 = "export function alpha(x: number) { return x + 2; }\n";
        let a_after_v2 = "export function alpha(x: number) { return x + 3; }\n";
        let b_before = "export function beta(x: number) { return x * 2; }\n";
        let b_after = "export function beta(x: number) { return x * 3; }\n";

        let mut cache = ParsedStateCache::default();
        let files_v1 = vec![
            mk("src/a.ts", Some(a_before), Some(a_after_v1)),
            mk("src/b.ts", Some(b_before), Some(b_after)),
        ];
        let mut projections = ProjectionCache::default();
        let (mut cached_v1, keys_v1) = compute_delta_from_files_with_roots_cached(
            "main",
            "working-tree",
            &files_v1,
            &[],
            &mut cache,
            false,
        )
        .unwrap();
        materialize_delta_projections_with_cache(
            &mut cached_v1,
            &keys_v1,
            &cache,
            &mut projections,
        )
        .unwrap();
        let fresh_v1 = compute_delta_from_files("main", "working-tree", &files_v1).unwrap();
        assert_eq!(
            serde_json::to_value(&cached_v1).unwrap(),
            serde_json::to_value(&fresh_v1).unwrap()
        );

        let hash = |s: &str| ContentHash::hash_bytes(s.as_bytes());
        let extract_arc = |cache: &ParsedStateCache, path: &str, src: &str| match cache
            .get(path, hash(src))
        {
            Some(ParsedOutcome::Parsed(pf)) => Arc::clone(pf),
            _ => panic!("expected cached parsed tree for {path}"),
        };
        let b_arc = extract_arc(&cache, "src/b.ts", b_after);
        let a_arc = extract_arc(&cache, "src/a.ts", a_after_v1);
        let files_v2 = vec![
            mk("src/a.ts", Some(a_before), Some(a_after_v2)),
            mk("src/b.ts", Some(b_before), Some(b_after)),
        ];
        let (mut cached_v2, keys_v2) = compute_delta_from_files_with_roots_cached(
            "main",
            "working-tree",
            &files_v2,
            &[],
            &mut cache,
            false,
        )
        .unwrap();
        materialize_delta_projections_with_cache(
            &mut cached_v2,
            &keys_v2,
            &cache,
            &mut projections,
        )
        .unwrap();
        let fresh_v2 = compute_delta_from_files("main", "working-tree", &files_v2).unwrap();
        assert_eq!(
            serde_json::to_value(&cached_v2).unwrap(),
            serde_json::to_value(&fresh_v2).unwrap()
        );

        // Touched a.ts was reparsed; untouched dirty b.ts reused its cached parse.
        let a_v2 = extract_arc(&cache, "src/a.ts", a_after_v2);
        let b_v2 = extract_arc(&cache, "src/b.ts", b_after);
        assert!(!Arc::ptr_eq(&a_arc, &a_v2));
        assert!(Arc::ptr_eq(&b_arc, &b_v2));
        let a_v1 = extract_arc(&cache, "src/a.ts", a_after_v1);
        assert!(Arc::ptr_eq(&a_arc, &a_v1));
    }

    #[test]
    fn staged_pipeline_assembly_matches_full_delta() {
        let mk = |path: &str,
                  before_path: Option<&str>,
                  status: FileStatus,
                  before: Option<&str>,
                  after: Option<&str>| ChangedFile {
            path: path.to_string(),
            before_path: before_path.map(str::to_string),
            status,
            before_content: before.map(str::to_string),
            after_content: after.map(str::to_string),
        };
        let files = vec![
            mk(
                "src/api.ts",
                None,
                FileStatus::Modified,
                Some("export function alpha(x: number) { return x + 1; }\n"),
                Some(
                    "export function alpha(x: number) { return x + 2; }\n\
                     export function gamma() { return 3; }\n",
                ),
            ),
            mk(
                "src/caller.ts",
                None,
                FileStatus::Modified,
                Some(
                    "import { alpha } from './api';\n\
                     export function run() { return alpha(1); }\n",
                ),
                Some(
                    "import { alpha } from './api';\n\
                     export function run() { return alpha(2); }\n",
                ),
            ),
            mk(
                "src/new.ts",
                None,
                FileStatus::Added,
                None,
                Some("export function fresh() { return 1; }\n"),
            ),
            mk(
                "src/broken.ts",
                None,
                FileStatus::Modified,
                Some("export function ok() { return 1; }\n"),
                Some("export function broken( {\n"),
            ),
        ];

        let mut staged_cache = ParsedStateCache::default();
        let prepared = prepare_inputs(&files, &mut staged_cache);
        let analysis = analyze_changed_nodes(&prepared, &[], false);
        let edges = compute_edges_for_analysis(&prepared, &analysis, &[]);
        let uncovered = compute_uncovered_hunks(&files, &prepared, &analysis);

        let PreparedInputs {
            before_parsed: _,
            after_parsed: _,
            renamed_files: _,
            fidelity,
            unmapped_hunks,
        } = prepared;
        let mut all_unmapped = unmapped_hunks;
        all_unmapped.extend(uncovered);
        let NodeAnalysis {
            nodes,
            projection_keys,
            ..
        } = analysis;

        let mut staged = assemble_delta(
            "HEAD",
            "working-tree",
            fidelity,
            nodes,
            edges,
            all_unmapped,
            &[],
        );
        let mut projections = ProjectionCache::default();
        materialize_delta_projections_with_cache(
            &mut staged,
            &projection_keys,
            &staged_cache,
            &mut projections,
        )
        .unwrap();

        let full = compute_delta_from_files("HEAD", "working-tree", &files).unwrap();
        assert!(staged.nodes.iter().any(|n| n.name == "alpha"));
        assert!(staged.nodes.iter().any(|n| n.name == "gamma"));
        assert!(staged.nodes.iter().any(|n| n.name == "fresh"));
        assert!(staged.unmapped_hunks.iter().any(|h| h.file == "src/broken.ts"));
        assert!(
            staged.edges.iter().any(|e| e.from.contains("caller.ts:run")
                && e.to.contains("api.ts:alpha"))
        );
        assert_eq!(
            serde_json::to_value(&staged).unwrap(),
            serde_json::to_value(&full).unwrap()
        );
    }

    #[test]
    fn make_raw_file_diff_omits_lockfiles_and_large_files() {
        let lock_cf = ChangedFile {
            path: "package-lock.json".to_string(),
            before_path: None,
            status: FileStatus::Modified,
            before_content: Some("a\nb\n".to_string()),
            after_content: Some("a\nb\nc\nd\n".to_string()),
        };
        let lock_diff = make_raw_file_diff(&lock_cf, "unsupported_language");
        assert_eq!(lock_diff.reason, "unsupported_language");
        assert_eq!(lock_diff.added_lines, 2);
        assert_eq!(lock_diff.removed_lines, 0);
        assert!(lock_diff.unified_diff.contains("Diff omitted (lockfile:"));

        let huge_text = "x\n".repeat(MAX_RAW_DIFF_LINES + 10);
        let huge_cf = ChangedFile {
            path: "data/dump.txt".to_string(),
            before_path: None,
            status: FileStatus::Added,
            before_content: None,
            after_content: Some(huge_text),
        };
        let huge_diff = make_raw_file_diff(&huge_cf, "unsupported_language");
        assert!(huge_diff.unified_diff.contains("Diff omitted (large file:"));
    }

    fn make_node(
        id: &str,
        name: &str,
        qualified_name: &str,
        kind: NodeKind,
        visibility: Visibility,
        ops: Vec<EditOp>,
        file: &str,
    ) -> NodeDelta {
        NodeDelta {
            handle: id.to_string(),
            id: id.to_string(),
            kind,
            subkind: None,
            name: name.to_string(),
            qualified_name: qualified_name.to_string(),
            visibility,
            role: NodeRole::Changed,
            ops,
            signals: Vec::new(),
            related_symbols: Vec::new(),
            cross_refs: Vec::new(),
            before_span: None,
            after_span: Some(SourceSpan {
                file: file.to_string(),
                start_line: 1,
                end_line: 10,
                start_byte: 0,
                end_byte: 100,
            }),
            preservation_ratio: Some(1.0),
            fragmentation: Some(0),
            recommended_view: RecommendedView::TextDiff,
            text_diff: None,
            structural_hunks: None,
        }
    }

    #[test]
    fn classifies_archetypes_and_bounding_scopes() {
        // Two files in same src/ dir -> Logic Update with file pair
        let n1 = make_node(
            "n1",
            "derive_cluster_title",
            "derive_cluster_title",
            NodeKind::Function,
            Visibility::Private,
            vec![EditOp::BodyEdited],
            "src/engine.rs",
        );
        let n2 = make_node(
            "n2",
            "splitFlowTitle",
            "splitFlowTitle",
            NodeKind::Function,
            Visibility::Public,
            vec![EditOp::BodyEdited],
            "src/flowLayout.ts",
        );
        let mut map = HashMap::new();
        map.insert("n1", &n1);
        map.insert("n2", &n2);
        let (arch, scope) = classify_cluster(
            &["n1".into(), "n2".into()],
            &map,
            &[],
            ClusterCategory::Logic,
            0,
        );
        assert_eq!(arch, ClusterArchetype::LogicUpdate);
        assert_eq!(scope, "src/engine.rs, src/flowLayout.ts");

        // Directed cross-package wiring (2 packages, private/non-boundary edits)
        let w1 = make_node(
            "w1",
            "renderApp",
            "renderApp",
            NodeKind::Function,
            Visibility::Private,
            vec![EditOp::BodyEdited],
            "apps/web/src/App.tsx",
        );
        let w2 = make_node(
            "w2",
            "formatLabel",
            "formatLabel",
            NodeKind::Function,
            Visibility::Private,
            vec![EditOp::BodyEdited],
            "packages/ui/src/label.ts",
        );
        let mut wmap = HashMap::new();
        wmap.insert("w1", &w1);
        wmap.insert("w2", &w2);
        let wedges = vec![EdgeDelta {
            from: "w1".into(),
            to: "w2".into(),
            kind: EdgeKind::Calls,
            change: EdgeChange::Added,
            resolution: Resolution::Exact,
        }];
        let (arch, scope) = classify_cluster(
            &["w1".into(), "w2".into()],
            &wmap,
            &wedges,
            ClusterCategory::Logic,
            1,
        );
        assert_eq!(arch, ClusterArchetype::Wiring);
        assert_eq!(scope, "web/App.tsx, ui/label.ts");
    }

    #[test]
    fn classifies_refactor_new_feature_removal_api_and_tests() {
        // Refactor (ExtractedFrom) in a single file
        let ext = make_node(
            "e1",
            "logEvent",
            "logEvent",
            NodeKind::Function,
            Visibility::Private,
            vec![EditOp::ExtractedFrom],
            "src/logger.ts",
        );
        let caller = make_node(
            "e2",
            "formatLog",
            "formatLog",
            NodeKind::Function,
            Visibility::Private,
            vec![EditOp::BodyEdited],
            "src/logger.ts",
        );
        let mut map = HashMap::new();
        map.insert("e1", &ext);
        map.insert("e2", &caller);
        let (arch, scope) = classify_cluster(
            &["e1".into(), "e2".into()],
            &map,
            &[],
            ClusterCategory::Logic,
            0,
        );
        assert_eq!(arch, ClusterArchetype::Refactor);
        assert_eq!(scope, "src/logger.ts");

        // Tests
        let t1 = make_node(
            "t1",
            "test_login_success",
            "test_login_success",
            NodeKind::Function,
            Visibility::Private,
            vec![EditOp::Created],
            "tests/auth_tests.rs",
        );
        let mut tmap = HashMap::new();
        tmap.insert("t1", &t1);
        let (arch, scope) =
            classify_cluster(&["t1".into()], &tmap, &[], ClusterCategory::Logic, 0);
        assert_eq!(arch, ClusterArchetype::Tests);
        assert_eq!(scope, "tests/auth_tests.rs");

        // All Created (even public) -> New Code
        let nf = make_node(
            "nf1",
            "createSession",
            "createSession",
            NodeKind::Function,
            Visibility::Public,
            vec![EditOp::Created],
            "crates/code-analysis/src/session.rs",
        );
        let mut nfmap = HashMap::new();
        nfmap.insert("nf1", &nf);
        let (arch, scope) =
            classify_cluster(&["nf1".into()], &nfmap, &[], ClusterCategory::Boundary, 0);
        assert_eq!(arch, ClusterArchetype::NewFeature);
        assert_eq!(scope, "code-analysis/session.rs");

        // Public signature change -> API Change
        let sig = make_node(
            "s1",
            "verifyToken",
            "verifyToken",
            NodeKind::Function,
            Visibility::Public,
            vec![EditOp::SignatureChanged],
            "src/auth.ts",
        );
        let mut smap = HashMap::new();
        smap.insert("s1", &sig);
        let (arch, scope) =
            classify_cluster(&["s1".into()], &smap, &[], ClusterCategory::Boundary, 0);
        assert_eq!(arch, ClusterArchetype::ApiChange);
        assert_eq!(scope, "src/auth.ts");

        // Single-owner class/type scope
        let m1 = make_node(
            "m1",
            "validate",
            "AuthSession::validate",
            NodeKind::Method,
            Visibility::Public,
            vec![EditOp::SignatureChanged],
            "crates/auth/src/session.rs",
        );
        let m2 = make_node(
            "m2",
            "refresh",
            "AuthSession::refresh",
            NodeKind::Method,
            Visibility::Private,
            vec![EditOp::BodyEdited],
            "crates/auth/src/session.rs",
        );
        let mut mmap = HashMap::new();
        mmap.insert("m1", &m1);
        mmap.insert("m2", &m2);
        let (arch, scope) = classify_cluster(
            &["m1".into(), "m2".into()],
            &mmap,
            &[],
            ClusterCategory::Boundary,
            0,
        );
        assert_eq!(arch, ClusterArchetype::ApiChange);
        assert_eq!(scope, "auth/session.rs (AuthSession)");
    }

    #[test]
    fn classifies_mechanical_and_multi_file_scopes() {
        let fmt = make_node(
            "m1",
            "get",
            "get",
            NodeKind::Function,
            Visibility::Private,
            vec![EditOp::CosmeticOnly],
            "src/session_store.ts",
        );
        let mut map = HashMap::new();
        map.insert("m1", &fmt);
        let (arch, scope) = classify_cluster(
            &["m1".into()],
            &map,
            &[],
            ClusterCategory::Mechanical,
            0,
        );
        assert_eq!(arch, ClusterArchetype::Mechanical);
        assert_eq!(scope, "src/session_store.ts");

        // 4 files in one package -> "<pkg> (4 files)"
        let files = [
            ("f1", "crates/code-analysis/src/a.rs"),
            ("f2", "crates/code-analysis/src/b.rs"),
            ("f3", "crates/code-analysis/src/c.rs"),
            ("f4", "crates/code-analysis/src/d.rs"),
        ];
        let owned: Vec<NodeDelta> = files
            .iter()
            .map(|(id, f)| {
                make_node(
                    id,
                    id,
                    id,
                    NodeKind::Function,
                    Visibility::Private,
                    vec![EditOp::BodyEdited],
                    f,
                )
            })
            .collect();
        let fmap: HashMap<&str, &NodeDelta> =
            owned.iter().map(|n| (n.id.as_str(), n)).collect();
        let ids: Vec<String> = owned.iter().map(|n| n.id.clone()).collect();
        let (_, scope) =
            classify_cluster(&ids, &fmap, &[], ClusterCategory::Logic, 0);
        assert_eq!(scope, "code-analysis (4 files)");
    }

    #[test]
    fn computes_shared_node_and_aggregate_signals() {
        let mut node = make_node(
            "n1",
            "sym:src/api.ts:syncOrders",
            "api.syncOrders",
            NodeKind::Function,
            Visibility::Public,
            vec![EditOp::SignatureChanged, EditOp::VisibilityChanged],
            "src/api.ts",
        );
        node.before_span = Some(SourceSpan {
            file: "src/api.ts".to_string(),
            start_line: 1,
            end_line: 10,
            start_byte: 0,
            end_byte: 100,
        });
        node.after_span = Some(SourceSpan {
            file: "src/api.ts".to_string(),
            start_line: 1,
            end_line: 60,
            start_byte: 0,
            end_byte: 500,
        });

        let signals = compute_node_signals(&node, 3);
        assert!(signals.contains(&NodeSignal::VisibilityWidened));
        assert!(signals.contains(&NodeSignal::PublicSignatureChanged));
        assert!(signals.contains(&NodeSignal::FunctionGrowth {
            before_lines: 10,
            after_lines: 60,
            net_growth: 50,
        }));
        assert!(signals.contains(&NodeSignal::UnchangedCallerImpact { count: 3 }));

        let aggregate = aggregate_signals(1, 1, 1, 2, 4);
        assert_eq!(
            aggregate,
            vec![
                AggregateSignal::AddedImports { count: 2 },
                AggregateSignal::VisibilityWidened { count: 1 },
                AggregateSignal::PublicSignatureChanged { count: 1 },
                AggregateSignal::FunctionGrowth { count: 1 },
                AggregateSignal::UnchangedCallerImpact { count: 4 },
            ]
        );
    }

    #[test]
    fn detects_inline_test_modules_and_modified_roots() {
        let mut test_mod = make_node(
            "tm",
            "tests",
            "tests",
            NodeKind::Module,
            Visibility::Private,
            vec![EditOp::Created],
            "src/engine.rs",
        );
        test_mod.after_span.as_mut().unwrap().start_byte = 500;
        test_mod.after_span.as_mut().unwrap().end_byte = 1000;

        let mut inner_test = make_node(
            "it1",
            "derives_cluster_titles",
            "derives_cluster_titles",
            NodeKind::Function,
            Visibility::Private,
            vec![EditOp::Created],
            "src/engine.rs",
        );
        inner_test.after_span.as_mut().unwrap().start_byte = 600;
        inner_test.after_span.as_mut().unwrap().end_byte = 700;

        let mut map = HashMap::new();
        map.insert("tm", &test_mod);
        map.insert("it1", &inner_test);

        let (arch, _) =
            classify_cluster(&["tm".into()], &map, &[], ClusterCategory::Logic, 0);
        assert_eq!(arch, ClusterArchetype::Tests);
        let (arch, _) =
            classify_cluster(&["it1".into()], &map, &[], ClusterCategory::Logic, 0);
        assert_eq!(arch, ClusterArchetype::Tests);

        // Modified root with 2 created helpers -> LogicUpdate (not NewFeature)
        let root = make_node(
            "r1",
            "classify_cluster",
            "classify_cluster",
            NodeKind::Function,
            Visibility::Private,
            vec![EditOp::BodyRewritten],
            "src/engine.rs",
        );
        let h1 = make_node(
            "h1",
            "derive_cluster_archetype",
            "derive_cluster_archetype",
            NodeKind::Function,
            Visibility::Private,
            vec![EditOp::Created],
            "src/engine.rs",
        );
        let h2 = make_node(
            "h2",
            "derive_cluster_scope",
            "derive_cluster_scope",
            NodeKind::Function,
            Visibility::Private,
            vec![EditOp::Created],
            "src/engine.rs",
        );
        let mut rmap = HashMap::new();
        rmap.insert("r1", &root);
        rmap.insert("h1", &h1);
        rmap.insert("h2", &h2);
        let edges = vec![
            EdgeDelta {
                from: "r1".into(),
                to: "h1".into(),
                kind: EdgeKind::Calls,
                change: EdgeChange::Added,
                resolution: Resolution::Exact,
            },
            EdgeDelta {
                from: "r1".into(),
                to: "h2".into(),
                kind: EdgeKind::Calls,
                change: EdgeChange::Added,
                resolution: Resolution::Exact,
            },
        ];
        let (arch, scope) = classify_cluster(
            &["r1".into(), "h1".into(), "h2".into()],
            &rmap,
            &edges,
            ClusterCategory::Logic,
            0,
        );
        assert_eq!(arch, ClusterArchetype::LogicUpdate);
        assert_eq!(scope, "src/engine.rs");
    }
}
