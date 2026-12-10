use crate::lang::{ExtractedCall, ExtractedImport, ExtractedSymbol, LanguageId, parse_file};
use anyhow::{Context, Result};
use rayon::prelude::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::process::Command;
use topos_protocol::{
    EdgeChange, EdgeDelta, EdgeKind, NodeDelta, NodeRole, RecommendedView, Resolution, SystemDelta,
};

#[derive(Debug, Clone)]
pub struct IndexedFile {
    pub path: String,
    pub symbols: Vec<ExtractedSymbol>,
    pub imports: Vec<ExtractedImport>,
    pub calls: Vec<ExtractedCall>,
}

/// Lightweight repo-wide index of unchanged files (no ASTs retained in memory).
#[derive(Debug, Default)]
pub struct RepoIndex {
    pub files: Vec<IndexedFile>,
}

impl RepoIndex {
    /// Builds a parallel index of all supported files in `repo`, skipping `exclude_paths`
    /// (which are already parsed as changed files).
    pub fn build(repo: &Path, exclude_paths: &HashSet<String>) -> Result<Self> {
        let paths = list_repo_files(repo)?;
        let target_files: Vec<(String, LanguageId)> = paths
            .into_iter()
            .filter(|p| !exclude_paths.contains(p))
            .filter_map(|p| LanguageId::from_path(&p).map(|lang| (p, lang)))
            .collect();

        let files: Vec<IndexedFile> = target_files
            .par_iter()
            .filter_map(|(rel_path, lang)| {
                let full_path = repo.join(rel_path);
                let source = std::fs::read_to_string(&full_path).ok()?;
                let pf = parse_file(rel_path, *lang, &source).ok()?;
                if pf.has_errors {
                    return None;
                }
                Some(IndexedFile {
                    path: rel_path.clone(),
                    symbols: pf.symbols,
                    imports: pf.imports,
                    calls: pf.calls,
                })
            })
            .collect();

        Ok(Self { files })
    }

    /// Enriches a `SystemDelta` with `role: Context` unchanged callers and
    /// `EdgeChange::UnchangedImpacted` edges, using our v1 import-scoped rule.
    pub fn enrich_delta(&self, delta: &mut SystemDelta) {
        let changed_by_name = index_changed_nodes_by_name(&delta.nodes);
        if changed_by_name.is_empty() {
            return;
        }

        let mut existing_node_ids: HashSet<String> =
            delta.nodes.iter().map(|n| n.id.clone()).collect();
        let mut existing_edges: HashSet<(String, String, EdgeKind, EdgeChange)> = delta
            .edges
            .iter()
            .map(|e| (e.from.clone(), e.to.clone(), e.kind, e.change))
            .collect();

        let mut context_nodes: Vec<NodeDelta> = Vec::new();
        let mut new_edges: Vec<EdgeDelta> = Vec::new();
        let mut callers_per_changed: HashMap<String, HashSet<String>> = HashMap::new();

        for file in &self.files {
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
                    let same_file = target_file == &file.path;
                    let imported =
                        !same_file && file_matches_imports(target_file, &call.callee, &import_strings);
                    if !same_file && !imported {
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
                            related_ids: BTreeMap::new(),
                            preservation_ratio: None,
                            fragmentation: None,
                            recommended_view: RecommendedView::Collapsed,
                            before_span: Some(caller_sym.span.clone()),
                            after_span: Some(caller_sym.span.clone()),
                            structural_hunks: Vec::new(),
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
    }
}

fn index_changed_nodes_by_name(nodes: &[NodeDelta]) -> HashMap<String, Vec<(String, String)>> {
    let mut map: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for n in nodes {
        if n.role != NodeRole::Changed {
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

fn file_matches_imports(target_file: &str, callee: &str, imports: &[&str]) -> bool {
    let stem = Path::new(target_file)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    imports
        .iter()
        .any(|imp| (!stem.is_empty() && imp.contains(stem)) || imp.contains(callee))
}

fn list_repo_files(repo: &Path) -> Result<Vec<String>> {
    let mut files = BTreeSet::new();

    for args in [
        &["ls-files", "-z"][..],
        &["ls-files", "--others", "--exclude-standard", "-z"][..],
    ] {
        let out = Command::new("git")
            .current_dir(repo)
            .args(args)
            .output()
            .with_context(|| format!("failed to run git {:?}", args))?;
        if out.status.success() {
            for raw in out.stdout.split(|&b| b == 0).filter(|s| !s.is_empty()) {
                files.insert(String::from_utf8_lossy(raw).to_string());
            }
        }
    }

    Ok(files.into_iter().collect())
}
