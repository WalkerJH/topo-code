use crate::index_store::{IndexDiskStore, default_index_cache_path};
use crate::lang::{
    ExtractedCall, ExtractedImport, ExtractedSymbol, ExtractedTypeRef, LanguageId, ParseOptions,
    call_matches_symbol, canonical_owner_name, type_ref_matches_symbol,
};
use crate::workspace::discover_package_roots;
use anyhow::Result;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use topos_protocol::{
    EdgeChange, EdgeDelta, EdgeKind, NodeDelta, NodeKind, NodeRole, RecommendedView, Resolution,
    SystemDelta,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexedFile {
    pub path: String,
    pub lang: LanguageId,
    pub symbols: Vec<ExtractedSymbol>,
    pub imports: Vec<ExtractedImport>,
    pub calls: Vec<ExtractedCall>,
    pub type_refs: Vec<ExtractedTypeRef>,
}

#[derive(Debug, Default)]
pub(crate) struct InvertedLookup {
    callers_by_callee: HashMap<String, Vec<usize>>,
    type_refs_by_name: HashMap<String, Vec<usize>>,
}

impl InvertedLookup {
    fn add_file(&mut self, idx: usize, file: &IndexedFile) {
        for call in &file.calls {
            let list = self.callers_by_callee.entry(call.callee.clone()).or_default();
            if !list.contains(&idx) {
                list.push(idx);
            }
        }
        for tref in &file.type_refs {
            let list = self.type_refs_by_name.entry(tref.type_name.clone()).or_default();
            if !list.contains(&idx) {
                list.push(idx);
            }
        }
    }

    fn remove_file(&mut self, idx: usize, file: &IndexedFile) {
        for call in &file.calls {
            if let Some(list) = self.callers_by_callee.get_mut(&call.callee) {
                list.retain(|&entry| entry != idx);
                if list.is_empty() {
                    self.callers_by_callee.remove(&call.callee);
                }
            }
        }
        for tref in &file.type_refs {
            if let Some(list) = self.type_refs_by_name.get_mut(&tref.type_name) {
                list.retain(|&entry| entry != idx);
                if list.is_empty() {
                    self.type_refs_by_name.remove(&tref.type_name);
                }
            }
        }
    }
}

/// Repo-wide index of unchanged files.
#[derive(Debug, Default)]
pub struct RepoIndex {
    pub files: Vec<IndexedFile>,
    pub package_roots: Vec<String>,
    pub(crate) lookup: std::sync::OnceLock<InvertedLookup>,
}

impl RepoIndex {
    /// Indexes all supported files in `repo`, skipping `exclude_paths`.
    pub fn build(repo: &Path, exclude_paths: &HashSet<String>) -> Result<Self> {
        Self::build_filtered(repo, exclude_paths, None)
    }

    /// Indexes unchanged files in `repo` that mention any name in `candidate_names`,
    /// skipping `exclude_paths`.
    pub fn build_matching(
        repo: &Path,
        exclude_paths: &HashSet<String>,
        candidate_names: &HashSet<String>,
    ) -> Result<Self> {
        if candidate_names.is_empty() {
            return Ok(Self::default());
        }
        Self::build_filtered(repo, exclude_paths, Some(candidate_names))
    }

    fn build_filtered(
        repo: &Path,
        exclude_paths: &HashSet<String>,
        candidate_names: Option<&HashSet<String>>,
    ) -> Result<Self> {
        let classifier = FileClassifier::new(repo);
        let target_files: Vec<(String, LanguageId)> = classifier
            .list_supported_files()?
            .into_iter()
            .filter(|(p, _)| !exclude_paths.contains(p))
            .collect();

        let parse_opts = ParseOptions {
            compute_diff_fingerprints: false,
        };

        let files: Vec<IndexedFile> = target_files
            .par_iter()
            .filter_map(|(rel_path, lang)| {
                let full_path = repo.join(rel_path);
                let source = std::fs::read_to_string(&full_path).ok()?;
                if let Some(names) = candidate_names {
                    if !names.iter().any(|name| source.contains(name.as_str())) {
                        return None;
                    }
                }
                parse_indexed_file_from_source(rel_path, *lang, &source, parse_opts)
            })
            .collect();

        let package_roots =
            discover_package_roots(repo, files.iter().map(|f| f.path.as_str()));

        Ok(Self {
            files,
            package_roots,
            lookup: std::sync::OnceLock::new(),
        })
    }

    fn lookup(&self) -> &InvertedLookup {
        self.lookup.get_or_init(|| {
            let mut lookup = InvertedLookup::default();
            for (idx, file) in self.files.iter().enumerate() {
                lookup.add_file(idx, file);
            }
            lookup
        })
    }

    /// Enriches a `SystemDelta` with unchanged `Context` callers and `UnchangedImpacted` edges.
    pub fn enrich_delta(&self, delta: &mut SystemDelta) {
        self.enrich_delta_excluding(delta, &HashSet::new());
    }

    /// Enriches an already-computed unenriched `SystemDelta` in place using this cached index,
    /// excluding files already represented in the delta. Avoids re-reading git and re-parsing
    /// all changed files when background index warmup completes.
    pub fn enrich_cached_delta(&self, delta: &mut SystemDelta) {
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
        self.enrich_delta_excluding(delta, &exclude);
    }

    /// Enriches a `SystemDelta` with unchanged `Context` callers and `UnchangedImpacted` edges,
    /// skipping any paths in `exclude_paths` (e.g. files already processed in the delta).
    pub fn enrich_delta_excluding(&self, delta: &mut SystemDelta, exclude_paths: &HashSet<String>) {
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

        let lookup = self.lookup();
        let mut candidate_file_indices: BTreeSet<usize> = BTreeSet::new();
        for name in changed_by_name.keys() {
            if let Some(indices) = lookup.callers_by_callee.get(name) {
                candidate_file_indices.extend(indices.iter().copied());
            }
        }
        for name in changed_types_by_name.keys() {
            if let Some(indices) = lookup.type_refs_by_name.get(name) {
                candidate_file_indices.extend(indices.iter().copied());
            }
        }

        let mut context_nodes: Vec<NodeDelta> = Vec::new();
        let mut new_edges: Vec<EdgeDelta> = Vec::new();
        let mut callers_per_changed: HashMap<String, HashSet<String>> = HashMap::new();

        for file_idx in candidate_file_indices {
            let file = &self.files[file_idx];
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
                        &self.package_roots,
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
                        &self.package_roots,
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
                            related_ids: BTreeMap::new(),
                            preservation_ratio: None,
                            fragmentation: None,
                            recommended_view: RecommendedView::Collapsed,
                            before_span: Some(consumer_sym.span.clone()),
                            after_span: Some(consumer_sym.span.clone()),
                            structural_hunks: Vec::new(),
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
    }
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
        if n.before_span.is_none() || n.ops.contains(&topos_protocol::EditOp::Created) {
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

use crate::boundary::{
    ContentHash, FileClassifier, MAX_INDEX_FILE_BYTES, WorkingManifest, is_structural_path,
};
use crate::parsed::{ParsedOutcome, ParsedStateCache, parse_outcome_uncached, parse_source_outcome_uncached};

fn indexed_file_from_outcome(
    rel_path: &str,
    lang: LanguageId,
    outcome: &ParsedOutcome,
) -> Option<IndexedFile> {
    let ParsedOutcome::Parsed(pf) = outcome else {
        return None;
    };
    if pf.has_errors {
        return None;
    }
    Some(IndexedFile {
        path: rel_path.to_string(),
        lang,
        symbols: pf.symbols.clone(),
        imports: pf.imports.clone(),
        calls: pf.calls.clone(),
        type_refs: pf.type_refs.clone(),
    })
}

fn parse_indexed_file_from_source(
    rel_path: &str,
    lang: LanguageId,
    source: &str,
    parse_opts: ParseOptions,
) -> Option<IndexedFile> {
    let outcome = parse_source_outcome_uncached(rel_path, lang, source, parse_opts);
    indexed_file_from_outcome(rel_path, lang, &outcome)
}

/// Summary of an incremental [`RepoIndexCache`] refresh.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IndexRefreshStats {
    pub reused_files: usize,
    pub parsed_files: usize,
    pub removed_files: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileStamp {
    pub(crate) modified: Option<SystemTime>,
    pub(crate) len: u64,
}

impl FileStamp {
    fn from_metadata(meta: &std::fs::Metadata) -> Self {
        Self {
            modified: meta.modified().ok(),
            len: meta.len(),
        }
    }

    fn matches(&self, other: &Self) -> bool {
        match (self.modified, other.modified) {
            (Some(a), Some(b)) => a == b && self.len == other.len,
            _ => false,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct IndexBatchStatus {
    pub has_more: bool,
    pub done_files: usize,
    pub total_files: usize,
    pub stats: IndexRefreshStats,
}

#[derive(Debug, Clone)]
struct PendingFile {
    rel_path: String,
    lang: LanguageId,
    stamp: FileStamp,
    content_hash: ContentHash,
}

#[derive(Debug)]
struct CachedRepo {
    index: RepoIndex,
    stamps: HashMap<String, FileStamp>,
    analyzed_hashes: HashMap<String, ContentHash>,
    manifest: WorkingManifest,
    parsed_cache: ParsedStateCache,
    last_scan_wall: Option<SystemTime>,
    complete: bool,
    full_hash_verify: bool,
    pending_to_parse: Vec<PendingFile>,
    pending_total: usize,
    pending_done: usize,
}

impl Default for CachedRepo {
    fn default() -> Self {
        Self {
            index: RepoIndex::default(),
            stamps: HashMap::new(),
            analyzed_hashes: HashMap::new(),
            manifest: WorkingManifest::default(),
            parsed_cache: ParsedStateCache::default(),
            last_scan_wall: None,
            complete: false,
            full_hash_verify: true,
            pending_to_parse: Vec::new(),
            pending_total: 0,
            pending_done: 0,
        }
    }
}

impl CachedRepo {
    fn refresh(
        &mut self,
        repo: &Path,
        repo_key: &str,
        disk: Option<&mut IndexDiskStore>,
    ) -> Result<IndexRefreshStats> {
        let status = self.refresh_inner(repo, repo_key, None, disk)?;
        Ok(status.stats)
    }

    /// Verifies the working manifest (hashing every supported file on cold start/restart) and
    /// queues only changed/new files for parsing. Does not parse any file.
    fn verify_manifest(
        &mut self,
        repo: &Path,
        repo_key: &str,
        disk: Option<&mut IndexDiskStore>,
    ) -> Result<IndexBatchStatus> {
        if self.pending_to_parse.is_empty() {
            let stats = self.scan_and_prepare(repo, repo_key, disk)?;
            return Ok(IndexBatchStatus {
                has_more: !self.pending_to_parse.is_empty(),
                done_files: 0,
                total_files: self.pending_to_parse.len(),
                stats,
            });
        }
        Ok(IndexBatchStatus {
            has_more: true,
            done_files: self.pending_done,
            total_files: self.pending_total,
            stats: IndexRefreshStats::default(),
        })
    }

    /// Refreshes at most `batch_size` uncached/modified files, scanning the directory tree only
    /// once at the start of a warmup cycle.
    fn refresh_batch(
        &mut self,
        repo: &Path,
        repo_key: &str,
        batch_size: usize,
        disk: Option<&mut IndexDiskStore>,
    ) -> Result<IndexBatchStatus> {
        self.refresh_inner(repo, repo_key, Some(batch_size.max(1)), disk)
    }

    /// Scans supported files, verifies content hashes, reuses unchanged persisted extraction,
    /// and queues changed/new files for parsing.
    fn scan_and_prepare(
        &mut self,
        repo: &Path,
        repo_key: &str,
        mut disk: Option<&mut IndexDiskStore>,
    ) -> Result<IndexRefreshStats> {
        let classifier = FileClassifier::new(repo);
        let supported = classifier.list_supported_files()?;
        let verify_all = self.full_hash_verify;
        let old_manifest = self.manifest.clone();

        let mut new_entries: BTreeMap<String, ContentHash> = BTreeMap::new();
        let mut present: HashSet<String> = HashSet::with_capacity(supported.len());
        let mut reused_files = 0usize;
        let mut to_parse: Vec<PendingFile> = Vec::new();

        for (rel, lang) in supported {
            let full = repo.join(&rel);
            let meta = match std::fs::metadata(&full) {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    return Err(anyhow::anyhow!(
                        "failed to stat supported file {rel}: {e}"
                    ));
                }
            };
            if !meta.is_file() || meta.len() > MAX_INDEX_FILE_BYTES {
                continue;
            }
            let stamp = FileStamp::from_metadata(&meta);
            let prev_hash = old_manifest.entries.get(&rel).copied();
            let stamp_matches = self.stamps.get(&rel).is_some_and(|prev| prev.matches(&stamp));
            let analyzed_matches_prev = prev_hash.is_some()
                && self.analyzed_hashes.get(&rel).copied() == prev_hash;

            if !verify_all && stamp_matches && analyzed_matches_prev {
                present.insert(rel.clone());
                new_entries.insert(rel, prev_hash.expect("checked above"));
                reused_files += 1;
                continue;
            }

            let bytes = match std::fs::read(&full) {
                Ok(b) => b,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    return Err(anyhow::anyhow!(
                        "failed to read supported file {rel} while verifying manifest: {e}"
                    ));
                }
            };
            let hash = ContentHash::hash_bytes(&bytes);
            present.insert(rel.clone());
            new_entries.insert(rel.clone(), hash);
            self.stamps.insert(rel.clone(), stamp);
            if self.analyzed_hashes.get(&rel).copied() == Some(hash) {
                reused_files += 1;
            } else {
                to_parse.push(PendingFile {
                    rel_path: rel,
                    lang,
                    stamp,
                    content_hash: hash,
                });
            }
        }

        let known_paths: HashSet<String> = self
            .stamps
            .keys()
            .cloned()
            .chain(self.manifest.entries.keys().cloned())
            .chain(self.analyzed_hashes.keys().cloned())
            .collect();
        let removed_paths: Vec<String> = known_paths
            .into_iter()
            .filter(|p| !present.contains(p))
            .collect();
        let removed_files = removed_paths.len();

        if !removed_paths.is_empty() {
            self.index.lookup.take();
            self.index.files.retain(|f| present.contains(&f.path));
            for path in &removed_paths {
                self.stamps.remove(path);
                self.analyzed_hashes.remove(path);
            }
        }

        let manifest_changed =
            old_manifest.entries != new_entries || !old_manifest.complete;
        let generation = old_manifest.generation + u64::from(manifest_changed);
        self.manifest = WorkingManifest {
            entries: new_entries,
            complete: true,
            generation,
        };
        self.full_hash_verify = false;

        if to_parse.is_empty() {
            self.pending_to_parse.clear();
            self.pending_total = 0;
            self.pending_done = 0;
            if !self.complete || removed_files > 0 || manifest_changed {
                self.index.files.sort_by(|a, b| a.path.cmp(&b.path));
                self.index.package_roots =
                    discover_package_roots(repo, self.index.files.iter().map(|f| f.path.as_str()));
                self.complete = true;
            }
        } else {
            self.pending_total = to_parse.len();
            self.pending_done = 0;
            self.pending_to_parse = to_parse;
            self.complete = false;
        }

        if let Some(store) = disk.as_deref_mut() {
            if manifest_changed || removed_files > 0 || !self.pending_to_parse.is_empty() {
                let _ = store.invalidate_worktree_deltas(repo_key);
            }
            store.apply_state(
                repo_key,
                &self.manifest,
                &[],
                &removed_paths,
                self.complete,
            )?;
        }

        self.last_scan_wall = Some(SystemTime::now());
        Ok(IndexRefreshStats {
            reused_files,
            parsed_files: 0,
            removed_files,
        })
    }

    /// Applies known working-tree touches without listing or stat-ing the rest of the
    /// repository. Explicit path sync always re-hashes the touched files.
    fn sync_paths(
        &mut self,
        repo: &Path,
        repo_key: &str,
        raw_paths: &[String],
        mut disk: Option<&mut IndexDiskStore>,
    ) -> Result<IndexRefreshStats> {
        let mut paths: BTreeSet<String> = BTreeSet::new();
        for raw in raw_paths {
            let norm = raw.replace('\\', "/");
            let norm = norm.trim_start_matches("./").trim_start_matches('/');
            if !norm.is_empty() && !norm.split('/').any(|c| matches!(c, "." | "..")) {
                paths.insert(norm.to_string());
            }
        }
        if paths.is_empty() {
            return Ok(IndexRefreshStats::default());
        }
        if paths.iter().any(|p| is_structural_path(p)) {
            return self.refresh(repo, repo_key, disk);
        }

        let classifier = FileClassifier::new(repo);
        let parse_opts = ParseOptions {
            compute_diff_fingerprints: false,
        };
        let old_manifest = self.manifest.clone();
        let mut new_entries = old_manifest.entries.clone();
        let mut stats = IndexRefreshStats::default();
        let mut changed = false;
        let mut package_roots_dirty = false;
        let mut to_upsert: Vec<(String, FileStamp, ContentHash, Option<IndexedFile>)> = Vec::new();
        let mut to_delete: Vec<String> = Vec::new();

        for rel in paths {
            let full_path = repo.join(&rel);
            let supported = classifier.is_supported(&rel);
            if !supported {
                let had_manifest = new_entries.remove(&rel).is_some();
                let had_stamp = self.stamps.remove(&rel).is_some();
                let had_analysis = self.analyzed_hashes.remove(&rel).is_some();
                let existing_pos = self
                    .index
                    .files
                    .binary_search_by(|f| f.path.as_str().cmp(rel.as_str()))
                    .ok();
                if let Some(idx) = existing_pos {
                    self.index.files.remove(idx);
                    self.index.lookup.take();
                    package_roots_dirty = true;
                }
                if had_manifest || had_stamp || had_analysis || existing_pos.is_some() {
                    stats.removed_files += 1;
                    changed = true;
                    to_delete.push(rel);
                }
                continue;
            }

            let lang = LanguageId::from_path(&rel).expect("supported path has language");
            let meta = match std::fs::metadata(&full_path) {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    new_entries.remove(&rel);
                    let had_stamp = self.stamps.remove(&rel).is_some();
                    let had_analysis = self.analyzed_hashes.remove(&rel).is_some();
                    let existing_pos = self
                        .index
                        .files
                        .binary_search_by(|f| f.path.as_str().cmp(rel.as_str()))
                        .ok();
                    if let Some(idx) = existing_pos {
                        self.index.files.remove(idx);
                        self.index.lookup.take();
                        package_roots_dirty = true;
                    }
                    if had_stamp || had_analysis || existing_pos.is_some() {
                        stats.removed_files += 1;
                        changed = true;
                        to_delete.push(rel);
                    }
                    continue;
                }
                Err(e) => {
                    return Err(anyhow::anyhow!(
                        "failed to stat supported file {rel} during sync: {e}"
                    ));
                }
            };
            let stamp = FileStamp::from_metadata(&meta);
            let bytes = match std::fs::read(&full_path) {
                Ok(b) => b,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    return Err(anyhow::anyhow!(
                        "failed to read supported file {rel} during sync: {e}"
                    ));
                }
            };
            let hash = ContentHash::hash_bytes(&bytes);
            if new_entries.insert(rel.clone(), hash) != Some(hash) {
                changed = true;
            }
            self.stamps.insert(rel.clone(), stamp);
            let existing_pos = self
                .index
                .files
                .binary_search_by(|f| f.path.as_str().cmp(rel.as_str()))
                .ok();

            if self.analyzed_hashes.get(&rel).copied() == Some(hash) {
                stats.reused_files += 1;
                continue;
            }

            let outcome = self.parsed_cache.parse_raw(&rel, lang, &bytes, parse_opts);
            let indexed = indexed_file_from_outcome(&rel, lang, &outcome);
            let stored_indexed = indexed.clone();
            match (existing_pos, indexed) {
                (Some(idx), Some(indexed)) => {
                    let old = std::mem::replace(&mut self.index.files[idx], indexed);
                    if let Some(lookup) = self.index.lookup.get_mut() {
                        lookup.remove_file(idx, &old);
                        lookup.add_file(idx, &self.index.files[idx]);
                    }
                }
                (Some(idx), None) => {
                    self.index.files.remove(idx);
                    self.index.lookup.take();
                    package_roots_dirty = true;
                }
                (None, Some(indexed)) => {
                    let pos = self
                        .index
                        .files
                        .binary_search_by(|f| f.path.as_str().cmp(rel.as_str()))
                        .unwrap_or_else(|p| p);
                    self.index.lookup.take();
                    self.index.files.insert(pos, indexed);
                    package_roots_dirty = true;
                }
                (None, None) => {}
            }
            self.analyzed_hashes.insert(rel.clone(), hash);
            stats.parsed_files += 1;
            to_upsert.push((rel, stamp, hash, stored_indexed));
        }

        let manifest_changed = old_manifest.entries != new_entries;
        if changed
            || manifest_changed
            || !to_upsert.is_empty()
            || !to_delete.is_empty()
            || !self.manifest.complete
        {
            let generation = old_manifest.generation + u64::from(manifest_changed || !old_manifest.complete);
            self.manifest = WorkingManifest {
                entries: new_entries,
                complete: true,
                generation,
            };
            if !to_delete.is_empty() || !to_upsert.is_empty() || package_roots_dirty {
                self.index.files.sort_by(|a, b| a.path.cmp(&b.path));
                if self.complete {
                    self.index.package_roots = discover_package_roots(
                        repo,
                        self.index.files.iter().map(|f| f.path.as_str()),
                    );
                }
            }
            if let Some(store) = disk.as_deref_mut() {
                if manifest_changed || changed {
                    let _ = store.invalidate_worktree_deltas(repo_key);
                }
                store.apply_state(
                    repo_key,
                    &self.manifest,
                    &to_upsert,
                    &to_delete,
                    self.complete,
                )?;
            }
        }
        self.last_scan_wall = Some(SystemTime::now());
        Ok(stats)
    }

    fn refresh_inner(
        &mut self,
        repo: &Path,
        repo_key: &str,
        batch_limit: Option<usize>,
        mut disk: Option<&mut IndexDiskStore>,
    ) -> Result<IndexBatchStatus> {
        let mut reused_files = 0usize;
        let mut removed_files = 0usize;

        if self.pending_to_parse.is_empty() {
            let scan_stats = self.scan_and_prepare(repo, repo_key, disk.as_deref_mut())?;
            reused_files = scan_stats.reused_files;
            removed_files = scan_stats.removed_files;

            if self.pending_to_parse.is_empty() {
                return Ok(IndexBatchStatus {
                    has_more: false,
                    done_files: 0,
                    total_files: 0,
                    stats: IndexRefreshStats {
                        reused_files,
                        parsed_files: 0,
                        removed_files,
                    },
                });
            }
        }

        let take_count = match batch_limit {
            Some(limit) => limit.min(self.pending_to_parse.len()),
            None => self.pending_to_parse.len(),
        };
        let batch: Vec<PendingFile> = self.pending_to_parse.drain(..take_count).collect();
        let has_more = !self.pending_to_parse.is_empty();

        let parse_opts = ParseOptions {
            compute_diff_fingerprints: false,
        };

        let parsed_outcomes: Vec<(String, LanguageId, FileStamp, ContentHash, ParsedOutcome)> = batch
            .par_iter()
            .map(|pending| {
                let full_path = repo.join(&pending.rel_path);
                let outcome = match std::fs::read(&full_path) {
                    Ok(bytes) => {
                        if ContentHash::hash_bytes(&bytes) == pending.content_hash {
                            parse_outcome_uncached(
                                &pending.rel_path,
                                pending.lang,
                                &bytes,
                                parse_opts,
                            )
                        } else {
                            // Content changed between manifest scan and parse batch; the
                            // following refresh pass will observe the new hash.
                            ParsedOutcome::DecodeError
                        }
                    }
                    Err(_) => ParsedOutcome::DecodeError,
                };
                (
                    pending.rel_path.clone(),
                    pending.lang,
                    pending.stamp,
                    pending.content_hash,
                    outcome,
                )
            })
            .collect();

        let parsed_files = parsed_outcomes.len();
        let reparsed_paths: HashSet<&str> = batch.iter().map(|p| p.rel_path.as_str()).collect();
        self.index
            .files
            .retain(|f| !reparsed_paths.contains(f.path.as_str()));
        self.index.lookup.take();

        let mut parsed_results: Vec<(String, FileStamp, ContentHash, Option<IndexedFile>)> =
            Vec::with_capacity(parsed_outcomes.len());
        for (path, lang, stamp, hash, outcome) in parsed_outcomes {
            if self.parsed_cache.get(&path, hash).is_none() {
                self.parsed_cache.insert_counted(path.clone(), hash, outcome.clone());
            }
            let indexed = indexed_file_from_outcome(&path, lang, &outcome);
            self.stamps.insert(path.clone(), stamp);
            self.analyzed_hashes.insert(path.clone(), hash);
            if let Some(file) = indexed.clone() {
                self.index.files.push(file);
            }
            parsed_results.push((path, stamp, hash, indexed));
        }

        self.pending_done += take_count;
        let done_files = self.pending_done;
        let total_files = self.pending_total;

        if has_more {
            self.complete = false;
        } else {
            self.index.files.sort_by(|a, b| a.path.cmp(&b.path));
            self.index.package_roots =
                discover_package_roots(repo, self.index.files.iter().map(|f| f.path.as_str()));
            self.complete = true;
            self.pending_total = 0;
            self.pending_done = 0;
        }

        if let Some(store) = disk.as_deref_mut() {
            store.apply_state(
                repo_key,
                &self.manifest,
                &parsed_results,
                &[],
                self.complete,
            )?;
        }

        Ok(IndexBatchStatus {
            has_more,
            done_files,
            total_files,
            stats: IndexRefreshStats {
                reused_files,
                parsed_files,
                removed_files,
            },
        })
    }
}

/// Persistent in-memory [`RepoIndex`] cache with incremental mtime-based refresh per repository,
/// optionally backed by a SQLite + postcard disk cache across restarts.
#[derive(Debug, Default)]
pub struct RepoIndexCache {
    repos: HashMap<PathBuf, CachedRepo>,
    disk: Option<IndexDiskStore>,
    pending_touched: HashMap<PathBuf, BTreeSet<String>>,
}

impl RepoIndexCache {
    /// Creates an in-memory-only index cache (no disk persistence).
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens a disk-backed index cache at `path`.
    pub fn open(path: &Path) -> Result<Self> {
        let disk = IndexDiskStore::open(path)?;
        Ok(Self {
            repos: HashMap::new(),
            disk: Some(disk),
            pending_touched: HashMap::new(),
        })
    }

    /// Opens a disk-backed index cache at the default platform cache path, falling back to
    /// an in-memory cache if the database cannot be opened.
    pub fn open_default() -> Self {
        let path = default_index_cache_path();
        match Self::open(&path) {
            Ok(cache) => cache,
            Err(err) => {
                eprintln!(
                    "topos: failed to open disk index cache at {}: {err:#}; falling back to in-memory cache",
                    path.display()
                );
                Self::new()
            }
        }
    }

    /// Hydrates cached files for `repo` from disk into memory if not yet loaded.
    /// Returns `true` if `repo` has a complete cached index ready for fast incremental refresh.
    pub fn hydrate_from_disk(&mut self, repo: &Path) -> bool {
        let key = cache_key(repo);
        if let Some(entry) = self.repos.get(&key) {
            return entry.complete;
        }
        let Some(store) = self.disk.as_mut() else {
            return false;
        };
        let key_str = key.to_string_lossy().to_string();
        match store.load_repo(&key_str) {
            Ok(Some(loaded)) => {
                let mut files = loaded.files;
                let package_roots = if loaded.complete {
                    files.sort_by(|a, b| a.path.cmp(&b.path));
                    discover_package_roots(repo, files.iter().map(|f| f.path.as_str()))
                } else {
                    Vec::new()
                };
                let complete = loaded.complete;
                self.repos.insert(
                    key,
                    CachedRepo {
                        index: RepoIndex {
                            files,
                            package_roots,
                            lookup: std::sync::OnceLock::new(),
                        },
                        stamps: loaded.stamps,
                        analyzed_hashes: loaded.hashes,
                        manifest: loaded.manifest,
                        parsed_cache: ParsedStateCache::default(),
                        last_scan_wall: None,
                        complete,
                        full_hash_verify: true,
                        pending_to_parse: Vec::new(),
                        pending_total: 0,
                        pending_done: 0,
                    },
                );
                complete
            }
            _ => false,
        }
    }

    /// Forces the next manifest refresh for `repo` to re-read and hash every supported file,
    /// even if it was previously verified in this process (used when a repo becomes active again).
    pub fn require_hash_verification(&mut self, repo: &Path) {
        let key = cache_key(repo);
        if let Some(entry) = self.repos.get_mut(&key) {
            entry.full_hash_verify = true;
        }
    }

    /// Loads the persisted HEAD identity for `repo`, if present.
    pub fn load_head_identity(&self, repo: &Path) -> Option<crate::git::HeadIdentity> {
        let store = self.disk.as_ref()?;
        let key = cache_key(repo).to_string_lossy().to_string();
        store.load_head_identity(&key).ok().flatten()
    }

    /// Persists the current HEAD identity for `repo`.
    pub fn store_head_identity(
        &mut self,
        repo: &Path,
        identity: &crate::git::HeadIdentity,
    ) -> Result<()> {
        let Some(store) = self.disk.as_mut() else {
            return Ok(());
        };
        let key = cache_key(repo).to_string_lossy().to_string();
        store.save_head_identity(&key, identity)
    }

    /// Returns the working manifest for `repo` if its state has been loaded into memory.
    pub fn working_manifest(&self, repo: &Path) -> Option<&WorkingManifest> {
        let key = cache_key(repo);
        self.repos.get(&key).map(|entry| &entry.manifest)
    }

    /// Returns the current working-snapshot generation for `repo`.
    pub fn working_generation(&self, repo: &Path) -> Option<u64> {
        self.working_manifest(repo).map(|m| m.generation)
    }

    /// Verifies every supported working-tree file by content hash and queues only changed/new
    /// files for parsing. Does not parse files; use [`Self::refresh_batch`] afterwards.
    pub fn verify_manifest(&mut self, repo: &Path) -> Result<IndexBatchStatus> {
        self.hydrate_from_disk(repo);
        let key = cache_key(repo);
        let key_str = key.to_string_lossy().to_string();
        let entry = self.repos.entry(key).or_default();
        entry.verify_manifest(repo, &key_str, self.disk.as_mut())
    }

    /// Returns an already-loaded complete [`RepoIndex`] for `repo` without scanning disk.
    pub fn get_cached_index(&self, repo: &Path) -> Option<&RepoIndex> {
        let key = cache_key(repo);
        self.repos
            .get(&key)
            .filter(|entry| entry.complete && entry.manifest.complete)
            .map(|entry| &entry.index)
    }

    /// Returns an up-to-date [`RepoIndex`] for `repo`, re-parsing only modified or newly added
    /// files and evicting deleted files since the last refresh.
    pub fn get_or_refresh(&mut self, repo: &Path) -> Result<&RepoIndex> {
        self.get_or_refresh_with_stats(repo).map(|(idx, _)| idx)
    }

    /// Same as [`Self::get_or_refresh`], also returning [`IndexRefreshStats`] describing how many
    /// files were reused, re-parsed, and evicted.
    pub fn get_or_refresh_with_stats(
        &mut self,
        repo: &Path,
    ) -> Result<(&RepoIndex, IndexRefreshStats)> {
        self.hydrate_from_disk(repo);
        let key = cache_key(repo);
        let key_str = key.to_string_lossy().to_string();
        let entry = self.repos.entry(key.clone()).or_default();
        let stats = entry.refresh(repo, &key_str, self.disk.as_mut())?;
        let index = &self.repos.get(&key).expect("cached repo inserted").index;
        Ok((index, stats))
    }

    /// Synchronizes only the given repo-relative paths with the cached index.
    ///
    /// When the repository is already warm this avoids a full `git ls-files`/metadata scan,
    /// re-sorts, package-root rediscovery, and inverted-lookup rebuild. If `repo` is not yet
    /// warm, falls back to a normal full refresh.
    pub fn sync_paths(
        &mut self,
        repo: &Path,
        paths: &[String],
    ) -> Result<IndexRefreshStats> {
        if paths.is_empty() {
            return Ok(IndexRefreshStats::default());
        }
        self.hydrate_from_disk(repo);
        let key = cache_key(repo);
        let is_complete = self.repos.get(&key).is_some_and(|entry| entry.complete);
        if !is_complete {
            let (_, stats) = self.get_or_refresh_with_stats(repo)?;
            return Ok(stats);
        }
        let key_str = key.to_string_lossy().to_string();
        let entry = self.repos.get_mut(&key).expect("checked warm repo exists");
        entry.sync_paths(repo, &key_str, paths, self.disk.as_mut())
    }

    /// Computes a delta while reusing the shared parsed-state cache, without enrichment.
    pub fn compute_delta_unified_cached(
        &mut self,
        repo: &Path,
        base_ref: &str,
        head_ref: Option<&str>,
    ) -> Result<SystemDelta> {
        let key = cache_key(repo);
        let entry = self.repos.entry(key).or_default();
        crate::engine::compute_delta_unified_with_cache(
            repo,
            base_ref,
            head_ref,
            &mut entry.parsed_cache,
        )
    }

    /// Computes the authoritative working snapshot delta using the shared parsed-state cache
    /// and enriches it with the complete after-state context index excluding changed paths.
    /// Fails rather than returning an unenriched fallback when the snapshot is not ready.
    pub fn compute_snapshot_delta(
        &mut self,
        repo: &Path,
        base_ref: &str,
        head_ref: Option<&str>,
    ) -> Result<SystemDelta> {
        let key = cache_key(repo);
        let entry = self.repos.entry(key).or_default();
        if !entry.complete || !entry.manifest.complete {
            anyhow::bail!(
                "working snapshot is not ready (manifest complete: {}, context complete: {})",
                entry.manifest.complete,
                entry.complete
            );
        }
        let mut delta = crate::engine::compute_delta_unified_with_cache(
            repo,
            base_ref,
            head_ref,
            &mut entry.parsed_cache,
        )?;
        if delta.nodes.iter().any(|n| n.role == NodeRole::Changed) {
            entry.index.enrich_cached_delta(&mut delta);
        }
        Ok(delta)
    }

    /// Number of actual parses performed by the shared parsed-state cache for `repo`.
    pub fn parsed_parse_count(&self, repo: &Path) -> Option<usize> {
        let key = cache_key(repo);
        self.repos.get(&key).map(|e| e.parsed_cache.parse_count())
    }

    /// Records repo-relative paths touched by agent mutations; the next snapshot-backed agent
    /// read tool reconciles them before serving output.
    pub fn record_touched_paths(&mut self, repo: &Path, paths: &[String]) {
        if paths.is_empty() {
            return;
        }
        let key = cache_key(repo);
        let set = self.pending_touched.entry(key).or_default();
        for path in paths {
            let norm = path.replace('\\', "/");
            let norm = norm.trim_start_matches("./").trim_start_matches('/');
            if !norm.is_empty() {
                set.insert(norm.to_string());
            }
        }
    }

    /// Reconciles agent-touched paths and ensures the snapshot is ready for a snapshot-backed
    /// read tool. Avoids a full-repo rescan when the repository is already warm.
    pub fn reconcile_for_snapshot_read(&mut self, repo: &Path) -> Result<()> {
        self.reconcile_touched_paths(repo)?;
        if !self.is_warm(repo) {
            self.get_or_refresh(repo)?;
        }
        Ok(())
    }

    /// Missed-event safety net: scans supported file metadata and re-hashes changed or
    /// ambiguous (recent/same-tick) candidate paths instead of trusting mtime/length alone.
    pub fn safety_net_reconcile(&mut self, repo: &Path) -> Result<IndexRefreshStats> {
        let key = cache_key(repo);
        if !self.repos.contains_key(&key) {
            self.hydrate_from_disk(repo);
        }
        let Some(entry) = self.repos.get(&key) else {
            return Ok(IndexRefreshStats::default());
        };
        let classifier = FileClassifier::new(repo);
        let supported = classifier.list_supported_files()?;
        let reference = entry.last_scan_wall.unwrap_or_else(SystemTime::now);
        let mut candidates = Vec::new();
        for (rel, _) in supported {
            let full = repo.join(&rel);
            let meta = match std::fs::metadata(&full) {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    return Err(anyhow::anyhow!(
                        "failed to stat supported file {rel} during safety-net scan: {e}"
                    ));
                }
            };
            let stamp = FileStamp::from_metadata(&meta);
            let changed = !entry
                .stamps
                .get(&rel)
                .is_some_and(|prev| prev.matches(&stamp));
            let within_coarse_tick = |m: SystemTime| {
                m.duration_since(reference)
                    .map(|d| d <= Duration::from_secs(2))
                    .unwrap_or(false)
                    || reference
                        .duration_since(m)
                        .map(|d| d <= Duration::from_secs(2))
                        .unwrap_or(false)
            };
            let ambiguous =
                stamp.modified.is_none() || stamp.modified.is_some_and(within_coarse_tick);
            if changed || ambiguous {
                candidates.push(rel);
            }
        }
        if candidates.is_empty() {
            return Ok(IndexRefreshStats::default());
        }
        self.sync_paths(repo, &candidates)
    }

    /// Targeted reconcile of agent-touched paths: re-hashes and updates manifest/context/delta
    /// state without a full repository rescan or any git subprocess.
    pub fn reconcile_touched_paths(&mut self, repo: &Path) -> Result<IndexRefreshStats> {
        let key = cache_key(repo);
        let Some(paths) = self.pending_touched.get_mut(&key) else {
            return Ok(IndexRefreshStats::default());
        };
        if paths.is_empty() {
            return Ok(IndexRefreshStats::default());
        }
        let paths: Vec<String> = std::mem::take(paths).into_iter().collect();
        self.pending_touched.remove(&key);
        if !self.is_warm(repo) && !self.hydrate_from_disk(repo) {
            let (_, stats) = self.get_or_refresh_with_stats(repo)?;
            return Ok(stats);
        }
        self.sync_paths(repo, &paths)
    }

    /// Returns `true` if `repo` already has a complete cached index in memory.
    pub fn is_warm(&self, repo: &Path) -> bool {
        let key = cache_key(repo);
        self.repos
            .get(&key)
            .is_some_and(|entry| entry.complete && entry.manifest.complete)
    }

    /// Incrementally parses up to `batch_size` uncached/modified files for `repo`.
    pub fn refresh_batch(
        &mut self,
        repo: &Path,
        batch_size: usize,
    ) -> Result<IndexBatchStatus> {
        self.hydrate_from_disk(repo);
        let key = cache_key(repo);
        let key_str = key.to_string_lossy().to_string();
        let entry = self.repos.entry(key).or_default();
        entry.refresh_batch(repo, &key_str, batch_size, self.disk.as_mut())
    }

    /// Lists repositories currently persisted in the on-disk index cache.
    pub fn list_disk_repos(&self) -> Result<Vec<crate::index_store::CachedRepoInfo>> {
        let Some(store) = self.disk.as_ref() else {
            return Ok(Vec::new());
        };
        store.list_repos()
    }

    /// Drops cached index state for an exact `repo_key` (both in-memory and on disk).
    pub fn delete_repo_by_key(&mut self, repo_key: &str) -> Result<()> {
        let key_path = PathBuf::from(repo_key);
        self.repos.remove(&key_path);
        self.repos
            .retain(|k, _| k.to_string_lossy().as_ref() != repo_key);
        self.pending_touched.remove(&key_path);
        self.pending_touched
            .retain(|k, _| k.to_string_lossy().as_ref() != repo_key);
        if let Some(store) = self.disk.as_mut() {
            store.delete_repo(repo_key)?;
        }
        Ok(())
    }

    /// Returns the cached enriched `SystemDelta` for `(repo, base_sha, head_sha)`, if a
    /// disk-backed store is available and holds a schema-compatible entry.
    pub fn get_cached_delta(
        &mut self,
        repo: &Path,
        base_sha: &str,
        head_sha: Option<&str>,
    ) -> Result<Option<topos_protocol::SystemDelta>> {
        let Some(store) = self.disk.as_mut() else {
            return Ok(None);
        };
        let key = cache_key(repo).to_string_lossy().to_string();
        store.load_delta(&key, base_sha, head_sha)
    }

    /// Persists an enriched `SystemDelta` for `(repo, base_sha, head_sha)` to the disk store.
    pub fn store_delta(
        &mut self,
        repo: &Path,
        base_sha: &str,
        head_sha: Option<&str>,
        base_ref: &str,
        head_ref: Option<&str>,
        delta: &topos_protocol::SystemDelta,
    ) -> Result<()> {
        let Some(store) = self.disk.as_mut() else {
            return Ok(());
        };
        let key = cache_key(repo).to_string_lossy().to_string();
        store.upsert_delta(&key, base_sha, head_sha, base_ref, head_ref, delta)
    }

    /// Drops cached index state for `repo` (both in-memory and on disk).
    pub fn invalidate(&mut self, repo: &Path) {
        let key = cache_key(repo);
        self.repos.remove(&key);
        self.pending_touched.remove(&key);
        if let Some(store) = self.disk.as_mut() {
            let _ = store.delete_repo(&key.to_string_lossy());
        }
    }

    /// Clears all cached repositories (both in-memory and on disk).
    pub fn clear(&mut self) {
        self.repos.clear();
        self.pending_touched.clear();
        if let Some(store) = self.disk.as_mut() {
            let _ = store.clear();
        }
    }
}

fn cache_key(repo: &Path) -> PathBuf {
    std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    static TEST_COUNTER: AtomicUsize = AtomicUsize::new(1);

    fn init_temp_repo(label: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "topos_cache_test_{label}_{}_{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();

        assert!(
            Command::new("git")
                .current_dir(&dir)
                .args(["init"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&dir)
                .args(["config", "user.email", "test@topos.dev"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&dir)
                .args(["config", "user.name", "Topos Test"])
                .status()
                .unwrap()
                .success()
        );
        dir
    }

    fn write_and_bump_mtime(path: &Path, content: &str, bump_secs: u64) {
        std::fs::write(path, content).unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        let meta = file.metadata().unwrap();
        let next_mtime = meta
            .modified()
            .unwrap_or_else(|_| SystemTime::now())
            + Duration::from_secs(bump_secs);
        file.set_modified(next_mtime).unwrap();
    }

    #[test]
    fn cache_reuses_unchanged_files_across_repeated_refreshes() {
        let repo = init_temp_repo("reuse");
        std::fs::write(repo.join("src/lib.rs"), "pub fn alpha() -> i32 { 1 }\n").unwrap();
        std::fs::write(repo.join("src/util.rs"), "pub fn beta() -> i32 { 2 }\n").unwrap();
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["add", "-A"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["commit", "-m", "init"])
                .status()
                .unwrap()
                .success()
        );

        let mut cache = RepoIndexCache::new();
        let (idx1, stats1) = cache.get_or_refresh_with_stats(&repo).unwrap();
        assert_eq!(
            stats1,
            IndexRefreshStats {
                reused_files: 0,
                parsed_files: 2,
                removed_files: 0,
            }
        );
        let outline1 = idx1.repo_outline(Some(10));
        assert!(outline1.contains("pub fn alpha"));
        assert!(outline1.contains("pub fn beta"));

        let (idx2, stats2) = cache.get_or_refresh_with_stats(&repo).unwrap();
        assert_eq!(
            stats2,
            IndexRefreshStats {
                reused_files: 2,
                parsed_files: 0,
                removed_files: 0,
            }
        );
        assert_eq!(idx2.repo_outline(Some(10)), outline1);

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn cache_refreshes_only_modified_files_on_mtime_change() {
        let repo = init_temp_repo("modify");
        std::fs::write(
            repo.join("src/main.rs"),
            "use crate::util::helper;\npub fn entry() { helper(); }\n",
        )
        .unwrap();
        std::fs::write(
            repo.join("src/util.rs"),
            "pub fn helper() {}\n",
        )
        .unwrap();
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["add", "-A"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["commit", "-m", "init"])
                .status()
                .unwrap()
                .success()
        );

        let mut cache = RepoIndexCache::new();
        let (_, stats1) = cache.get_or_refresh_with_stats(&repo).unwrap();
        assert_eq!(stats1.parsed_files, 2);

        // Modify only src/main.rs (with bumped mtime); src/util.rs stays untouched.
        write_and_bump_mtime(
            &repo.join("src/main.rs"),
            "use crate::util::helper;\npub fn entry_v2() { helper(); }\n",
            5,
        );

        let (idx2, stats2) = cache.get_or_refresh_with_stats(&repo).unwrap();
        assert_eq!(
            stats2,
            IndexRefreshStats {
                reused_files: 1,
                parsed_files: 1,
                removed_files: 0,
            }
        );

        let outline = idx2.repo_outline(Some(10));
        assert!(!outline.contains("pub fn entry "));
        assert!(outline.contains("pub fn entry_v2"));
        assert!(outline.contains("pub fn helper"));

        let hood = idx2.symbol_neighborhood("helper", "callers").unwrap();
        assert!(hood.contains("entry_v2"));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn cache_evicts_deleted_files_and_indexes_added_files() {
        let repo = init_temp_repo("delete_add");
        std::fs::write(repo.join("src/keep.rs"), "pub fn keep_fn() {}\n").unwrap();
        std::fs::write(repo.join("src/tracked_drop.rs"), "pub fn dropped_fn() {}\n").unwrap();
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["add", "-A"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["commit", "-m", "init"])
                .status()
                .unwrap()
                .success()
        );

        let mut cache = RepoIndexCache::new();
        let (_, stats1) = cache.get_or_refresh_with_stats(&repo).unwrap();
        assert_eq!(stats1.parsed_files, 2);

        // Delete tracked file from working tree (without git rm) and add a new untracked file.
        std::fs::remove_file(repo.join("src/tracked_drop.rs")).unwrap();
        std::fs::write(repo.join("src/added.rs"), "pub fn added_fn() {}\n").unwrap();

        let (idx2, stats2) = cache.get_or_refresh_with_stats(&repo).unwrap();
        assert_eq!(
            stats2,
            IndexRefreshStats {
                reused_files: 1,
                parsed_files: 1,
                removed_files: 1,
            }
        );

        let outline = idx2.repo_outline(Some(10));
        assert!(outline.contains("pub fn keep_fn"));
        assert!(outline.contains("pub fn added_fn"));
        assert!(!outline.contains("dropped_fn"));
        assert!(idx2.files.iter().all(|f| f.path != "src/tracked_drop.rs"));
        assert!(idx2.find_symbol("dropped_fn", None, None).contains("No symbols found"));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn indexes_rust_2024_let_chains_without_parse_errors() {
        let src = r#"
pub fn check(opt: Option<i32>, flag: bool) -> bool {
    if let Some(v) = opt
        && v > 0
        && flag
    {
        return true;
    }
    false
}
"#;
        let parsed = crate::lang::parse_file("src/let_chain.rs", LanguageId::Rust, src).unwrap();
        assert!(!parsed.has_errors);
        assert!(parsed.symbols.iter().any(|s| s.name == "check"));
    }

    #[test]
    fn refresh_batch_warms_incrementally_and_enrich_cached_delta_matches_full() {
        let repo = init_temp_repo("batch_enrich");
        std::fs::write(repo.join("src/api.rs"), "pub fn compute(x: i32) -> i32 { x + 1 }\n")
            .unwrap();
        std::fs::write(
            repo.join("src/caller.rs"),
            "use crate::api::compute;\npub fn run() -> i32 { compute(1) }\n",
        )
        .unwrap();
        std::fs::write(repo.join("src/other.rs"), "pub fn noop() {}\n").unwrap();
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["add", "-A"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["commit", "-m", "init"])
                .status()
                .unwrap()
                .success()
        );

        // Modify src/api.rs in working tree
        std::fs::write(
            repo.join("src/api.rs"),
            "pub fn compute(x: i32, y: i32) -> i32 { x + y }\n",
        )
        .unwrap();

        let mut unriched = crate::compute_delta_unriched(&repo, "HEAD", None).unwrap();
        assert!(!unriched.nodes.iter().any(|n| n.role == NodeRole::Context));

        // Warm index in 1-file batches
        let mut cache = RepoIndexCache::new();
        let mut batches = 0;
        loop {
            let status = cache.refresh_batch(&repo, 1).unwrap();
            batches += 1;
            if !status.has_more {
                break;
            }
        }
        assert_eq!(batches, 3);
        assert!(cache.is_warm(&repo));

        let index = cache.get_or_refresh(&repo).unwrap();
        index.enrich_cached_delta(&mut unriched);

        let full = crate::compute_delta_with_index(&repo, "HEAD", None, index).unwrap();
        assert_eq!(unriched.nodes.len(), full.nodes.len());
        assert!(
            unriched
                .nodes
                .iter()
                .any(|n| n.role == NodeRole::Context && n.name == "run")
        );
        assert_eq!(
            unriched.clusters[0].stats.impacted_unchanged_callers,
            full.clusters[0].stats.impacted_unchanged_callers
        );

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn disk_cache_persists_across_restarts_and_incrementally_updates() {
        let repo = init_temp_repo("disk_persist");
        let db_path = repo.join(".test_index_cache.db");
        std::fs::write(repo.join("src/a.rs"), "pub fn alpha() -> i32 { 1 }\n").unwrap();
        std::fs::write(repo.join("src/b.rs"), "pub fn beta() -> i32 { 2 }\n").unwrap();
        std::fs::write(repo.join("src/broken.rs"), "pub fn broken( { \n").unwrap();
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["add", "-A"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["commit", "-m", "init"])
                .status()
                .unwrap()
                .success()
        );

        // Session 1: cold parse populates SQLite + postcard cache.
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            let (idx, stats) = cache.get_or_refresh_with_stats(&repo).unwrap();
            assert_eq!(stats.parsed_files, 3);
            assert_eq!(stats.reused_files, 0);
            assert!(idx.repo_outline(Some(10)).contains("pub fn alpha"));
        }

        // Session 2: cold process immediately hydrates warm cache with 0 re-parses (including broken file).
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            assert!(cache.hydrate_from_disk(&repo));
            assert!(cache.is_warm(&repo));
            let (idx, stats) = cache.get_or_refresh_with_stats(&repo).unwrap();
            assert_eq!(
                stats,
                IndexRefreshStats {
                    reused_files: 3,
                    parsed_files: 0,
                    removed_files: 0,
                }
            );
            assert!(idx.repo_outline(Some(10)).contains("pub fn alpha"));
            assert!(idx.repo_outline(Some(10)).contains("pub fn beta"));
        }

        // Modify src/a.rs and remove src/b.rs between restarts.
        write_and_bump_mtime(
            &repo.join("src/a.rs"),
            "pub fn alpha_v2() -> i32 { 10 }\n",
            5,
        );
        std::fs::remove_file(repo.join("src/b.rs")).unwrap();

        // Session 3: only the modified file is re-parsed and deleted file is evicted from disk.
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            let (idx, stats) = cache.get_or_refresh_with_stats(&repo).unwrap();
            assert_eq!(
                stats,
                IndexRefreshStats {
                    reused_files: 1, // broken.rs negative-cache stamp reused
                    parsed_files: 1, // a.rs re-parsed
                    removed_files: 1, // b.rs evicted
                }
            );
            let outline = idx.repo_outline(Some(10));
            assert!(outline.contains("pub fn alpha_v2"));
            assert!(!outline.contains("pub fn beta"));
        }

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn disk_cache_resumes_partial_warmup_across_restarts() {
        let repo = init_temp_repo("disk_partial");
        let db_path = repo.join(".test_partial_cache.db");
        std::fs::write(repo.join("src/one.rs"), "pub fn one() {}\n").unwrap();
        std::fs::write(repo.join("src/two.rs"), "pub fn two() {}\n").unwrap();
        std::fs::write(repo.join("src/three.rs"), "pub fn three() {}\n").unwrap();
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["add", "-A"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["commit", "-m", "init"])
                .status()
                .unwrap()
                .success()
        );

        // Session 1: parse only 1 of 3 files, then exit mid-warmup.
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            let step = cache.refresh_batch(&repo, 1).unwrap();
            assert!(step.has_more);
            assert_eq!(step.stats.parsed_files, 1);
            assert!(!cache.is_warm(&repo));
        }

        // Session 2: hydrate partial cache (not yet warm), resume and only parse remaining 2 files.
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            assert!(!cache.hydrate_from_disk(&repo));
            let step = cache.refresh_batch(&repo, 10).unwrap();
            assert!(!step.has_more);
            assert_eq!(step.stats.reused_files, 1);
            assert_eq!(step.stats.parsed_files, 2);
            assert!(cache.is_warm(&repo));
        }

        // Session 3: now fully warm on disk.
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            assert!(cache.hydrate_from_disk(&repo));
            let (_, stats) = cache.get_or_refresh_with_stats(&repo).unwrap();
            assert_eq!(stats.reused_files, 3);
            assert_eq!(stats.parsed_files, 0);
        }

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn disk_cache_lists_and_deletes_repos_by_key() {
        let repo = init_temp_repo("disk_list_delete");
        let db_path = repo.join(".test_list_cache.db");
        std::fs::write(repo.join("src/a.rs"), "pub fn a() {}\n").unwrap();
        std::fs::write(repo.join("src/b.rs"), "pub fn b() {}\n").unwrap();
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["add", "-A"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["commit", "-m", "init"])
                .status()
                .unwrap()
                .success()
        );

        let mut cache = RepoIndexCache::open(&db_path).unwrap();
        cache.get_or_refresh(&repo).unwrap();
        let listed = cache.list_disk_repos().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].file_count, 2);
        assert!(listed[0].complete);

        let key = listed[0].repo_key.clone();
        cache.delete_repo_by_key(&key).unwrap();
        assert!(cache.list_disk_repos().unwrap().is_empty());
        assert!(!cache.is_warm(&repo));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn restart_verifies_all_hashes_and_reuses_unchanged_extraction() {
        let repo = init_temp_repo("hash_verify");
        let db_path = repo.join(".test_manifest_hash.db");
        std::fs::write(repo.join("src/a.rs"), "pub fn alpha() -> i32 { 1 }\n").unwrap();
        std::fs::write(repo.join("src/b.rs"), "pub fn beta() -> i32 { 2 }\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let gen1;
        let hash_a_v1;
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            let (_, stats) = cache.get_or_refresh_with_stats(&repo).unwrap();
            assert_eq!(stats.parsed_files, 2);
            let manifest = cache.working_manifest(&repo).unwrap();
            assert!(manifest.complete);
            assert_eq!(manifest.entries.len(), 2);
            gen1 = manifest.generation;
            hash_a_v1 = manifest.entries["src/a.rs"];
            assert!(gen1 > 0);
        }

        // Restart with unchanged files: every supported file is re-hashed, but persisted
        // extraction is reused with zero re-parses.
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            let status = cache.verify_manifest(&repo).unwrap();
            assert!(!status.has_more);
            assert_eq!(status.stats.reused_files, 2);
            assert_eq!(status.stats.parsed_files, 0);
            let (_, stats) = cache.get_or_refresh_with_stats(&repo).unwrap();
            assert_eq!(stats.reused_files, 2);
            assert_eq!(stats.parsed_files, 0);
            let manifest = cache.working_manifest(&repo).unwrap();
            assert_eq!(manifest.generation, gen1);
            assert_eq!(manifest.entries["src/a.rs"], hash_a_v1);
        }

        // Same-size edit that preserves the old mtime must still be caught by restart hashing.
        let full_a = repo.join("src/a.rs");
        let old_mtime = std::fs::metadata(&full_a).unwrap().modified().unwrap();
        std::fs::write(&full_a, "pub fn alpha() -> i32 { 2 }\n").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&full_a)
            .unwrap()
            .set_modified(old_mtime)
            .unwrap();

        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            let status = cache.verify_manifest(&repo).unwrap();
            assert!(status.has_more);
            assert_eq!(status.stats.reused_files, 1); // b.rs hash matched
            assert_eq!(status.stats.parsed_files, 0);
            loop {
                let step = cache.refresh_batch(&repo, 10).unwrap();
                if !step.has_more {
                    break;
                }
            }
            let manifest = cache.working_manifest(&repo).unwrap();
            assert_ne!(manifest.entries["src/a.rs"], hash_a_v1);
            assert!(manifest.generation > gen1);
            let outline = cache.get_or_refresh(&repo).unwrap().repo_outline(Some(10));
            assert!(outline.contains("alpha"));
        }

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn invalid_utf8_is_supported_but_degrades_and_reuses_hash_outcome() {
        let repo = init_temp_repo("invalid_utf8");
        let db_path = repo.join(".test_invalid_utf8.db");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(repo.join("src/ok.rs"), "pub fn ok() {}\n").unwrap();
        std::fs::write(repo.join("src/bad.rs"), [0xff, 0xfe, 0x00, 0x01]).unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            let (idx, stats) = cache.get_or_refresh_with_stats(&repo).unwrap();
            assert_eq!(stats.parsed_files, 2);
            assert!(idx.files.iter().any(|f| f.path == "src/ok.rs"));
            assert!(!idx.files.iter().any(|f| f.path == "src/bad.rs"));
            assert!(cache.working_manifest(&repo).unwrap().entries.contains_key("src/bad.rs"));
        }
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            let (_, stats) = cache.get_or_refresh_with_stats(&repo).unwrap();
            assert_eq!(stats.reused_files, 2);
            assert_eq!(stats.parsed_files, 0);
        }

        // Working-tree delta degrades invalid UTF-8 to a file-level decode_error entry.
        std::fs::write(repo.join("src/new_bad.ts"), [0xff, 0xfe, 0x00]).unwrap();
        let delta = crate::compute_delta(&repo, "HEAD", None).unwrap();
        assert!(delta.nodes.is_empty());
        assert!(delta
            .unmapped_hunks
            .iter()
            .any(|u| u.file == "src/new_bad.ts" && u.reason == "decode_error"));
        assert!(delta.unmapped_hunks.iter().all(|u| u.unified_diff.is_empty()));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn manifest_completes_while_partial_context_warms() {
        let repo = init_temp_repo("partial_manifest");
        std::fs::write(repo.join("src/one.rs"), "pub fn one() {}\n").unwrap();
        std::fs::write(repo.join("src/two.rs"), "pub fn two() {}\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        let status = cache.verify_manifest(&repo).unwrap();
        assert!(status.has_more);
        assert!(cache.working_manifest(&repo).unwrap().complete);
        assert!(!cache.is_warm(&repo));
        assert!(cache.get_cached_index(&repo).is_none());

        let step = cache.refresh_batch(&repo, 1).unwrap();
        assert!(step.has_more);
        assert!(!cache.is_warm(&repo));
        let step = cache.refresh_batch(&repo, 1).unwrap();
        assert!(!step.has_more);
        assert!(cache.is_warm(&repo));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn snapshot_refresh_shares_after_parse_with_delta_and_reuses_before_parse() {
        let repo = init_temp_repo("shared_parse");
        std::fs::write(
            repo.join("src/a.ts"),
            "export function alpha(x: number) { return x + 1; }\n",
        )
        .unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();
        let parses_after_warm = cache.parsed_parse_count(&repo).unwrap();
        assert_eq!(parses_after_warm, 1);

        // Watcher/refresh path: after-side parsed once and shared with context + delta folding.
        std::fs::write(
            repo.join("src/a.ts"),
            "export function alpha(x: number) { return x + 2; }\nexport function beta() { return 3; }\n",
        )
        .unwrap();
        let stats = cache.sync_paths(&repo, &["src/a.ts".to_string()]).unwrap();
        assert_eq!(stats.parsed_files, 1);
        assert_eq!(cache.parsed_parse_count(&repo).unwrap(), parses_after_warm + 1);
        assert!(cache
            .get_cached_index(&repo)
            .unwrap()
            .files
            .iter()
            .any(|f| f.symbols.iter().any(|s| s.name == "beta")));

        let delta = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
        assert!(delta.nodes.iter().any(|n| n.name == "alpha"));
        assert!(delta.nodes.iter().any(|n| n.name == "beta"));
        // After-side hit the refresh cache; before-side hit the warm cache for HEAD's content.
        assert_eq!(cache.parsed_parse_count(&repo).unwrap(), parses_after_warm + 1);

        // A second edit still reuses HEAD's before-side content plus the new after-side parse.
        std::fs::write(
            repo.join("src/a.ts"),
            "export function alpha(x: number) { return x + 3; }\n",
        )
        .unwrap();
        cache.sync_paths(&repo, &["src/a.ts".to_string()]).unwrap();
        assert_eq!(cache.parsed_parse_count(&repo).unwrap(), parses_after_warm + 2);
        let delta2 = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
        assert!(delta2.nodes.iter().any(|n| n.name == "alpha"));
        assert_eq!(cache.parsed_parse_count(&repo).unwrap(), parses_after_warm + 2);

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn snapshot_delta_handles_mixed_supported_unsupported_decode_and_parse_errors() {
        let repo = init_temp_repo("mixed_delta");
        std::fs::write(repo.join("src/a.ts"), "export function alpha() { return 1; }\n").unwrap();
        std::fs::write(repo.join(".topoindexignore"), "src/ignored.ts\n").unwrap();
        std::fs::write(repo.join(".topoagentignore"), "src/hidden.ts\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();

        std::fs::write(repo.join("src/a.ts"), "export function alpha() { return 2; }\n").unwrap();
        std::fs::write(repo.join("package.json"), "{\"changed\": true}\n").unwrap();
        std::fs::write(repo.join("src/bad.ts"), [0xff, 0xfe, 0x00]).unwrap();
        std::fs::write(repo.join("src/broken.ts"), "export function broken( { {\n").unwrap();
        std::fs::write(repo.join("src/ignored.ts"), "export const ignored = 1;\n").unwrap();
        std::fs::write(repo.join("src/hidden.ts"), "export const hidden = 1;\n").unwrap();

        cache
            .sync_paths(
                &repo,
                &[
                    "src/a.ts".to_string(),
                    "package.json".to_string(),
                    "src/bad.ts".to_string(),
                    "src/broken.ts".to_string(),
                    "src/ignored.ts".to_string(),
                    "src/hidden.ts".to_string(),
                ],
            )
            .unwrap();

        let manifest = cache.working_manifest(&repo).unwrap();
        assert!(manifest.entries.contains_key("src/a.ts"));
        assert!(manifest.entries.contains_key("src/bad.ts"));
        assert!(manifest.entries.contains_key("src/broken.ts"));
        assert!(!manifest.entries.contains_key("package.json"));
        assert!(!manifest.entries.contains_key("src/ignored.ts"));
        assert!(!manifest.entries.contains_key("src/hidden.ts"));

        let delta = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
        assert!(delta.nodes.iter().any(|n| n.name == "alpha"));
        assert!(delta
            .unmapped_hunks
            .iter()
            .any(|u| u.file == "src/bad.ts" && u.reason == "decode_error"));
        assert!(delta
            .unmapped_hunks
            .iter()
            .any(|u| u.file == "src/broken.ts" && u.reason == "parse_error"));
        assert!(delta.unmapped_hunks.iter().all(|u| {
            u.file != "package.json" && u.file != "src/ignored.ts" && u.file != "src/hidden.ts"
        }));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn safety_net_rehashes_missed_same_size_same_mtime_edit() {
        let repo = init_temp_repo("safety_net");
        let file = repo.join("src/a.rs");
        std::fs::write(&file, "pub fn old_fn() {}\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();
        let old_hash = cache.working_manifest(&repo).unwrap().entries["src/a.rs"];
        let old_mtime = std::fs::metadata(&file).unwrap().modified().unwrap();

        // Simulate a missed watcher event with a same-size edit whose mtime stays unchanged.
        std::fs::write(&file, "pub fn new_fn() {}\n").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(old_mtime)
            .unwrap();

        let stats = cache.safety_net_reconcile(&repo).unwrap();
        assert_eq!(stats.parsed_files, 1);
        assert_ne!(cache.working_manifest(&repo).unwrap().entries["src/a.rs"], old_hash);
        let outline = cache.get_cached_index(&repo).unwrap().repo_outline(Some(10));
        assert!(outline.contains("new_fn"));
        assert!(!outline.contains("old_fn"));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn snapshot_delta_covers_modify_add_delete_untracked_and_rename() {
        let repo = init_temp_repo("worktree_cases");
        std::fs::write(repo.join("src/a.ts"), "export function alpha() { return 1; }\n").unwrap();
        std::fs::write(
            repo.join("src/del.ts"),
            "export function gone(input: string): string {\n  const first = input.trim();\n  const second = first.toUpperCase();\n  return `${second}!`;\n}\n",
        )
        .unwrap();
        std::fs::write(repo.join("src/old.ts"), "export function moved() { return 1; }\n").unwrap();
        std::fs::write(repo.join(".topoindexignore"), "src/ignored.ts\n").unwrap();
        std::fs::write(repo.join(".topoagentignore"), "src/hidden.ts\n").unwrap();
        std::fs::write(repo.join("package.json"), "{\"v\":1}\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();

        std::fs::write(
            repo.join("src/a.ts"),
            "export function alpha() { return 2; }\nexport function beta() { return 1; }\n",
        )
        .unwrap();
        std::fs::remove_file(repo.join("src/del.ts")).unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["mv", "src/old.ts", "src/new.ts"]).status().unwrap().success());
        std::fs::write(repo.join("src/untracked.ts"), "export function fresh() { return 1; }\n").unwrap();
        std::fs::write(repo.join("src/ignored.ts"), "export const ignored = 1;\n").unwrap();
        std::fs::write(repo.join("src/hidden.ts"), "export const hidden = 1;\n").unwrap();
        std::fs::write(repo.join("package.json"), "{\"v\":2}\n").unwrap();

        cache
            .sync_paths(
                &repo,
                &[
                    "src/a.ts".to_string(),
                    "src/del.ts".to_string(),
                    "src/old.ts".to_string(),
                    "src/new.ts".to_string(),
                    "src/untracked.ts".to_string(),
                    "src/ignored.ts".to_string(),
                    "src/hidden.ts".to_string(),
                    "package.json".to_string(),
                ],
            )
            .unwrap();

        let delta = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
        assert!(delta.nodes.iter().any(|n| {
            n.name == "alpha"
                && (n.ops.contains(&topos_protocol::EditOp::BodyEdited)
                    || n.ops.contains(&topos_protocol::EditOp::BodyRewritten))
        }));
        assert!(delta.nodes.iter().any(|n| n.name == "beta" && n.ops.contains(&topos_protocol::EditOp::Created)));
        assert!(delta.nodes.iter().any(|n| n.name == "gone" && n.ops.contains(&topos_protocol::EditOp::Deleted)));
        assert!(delta.nodes.iter().any(|n| n.name == "fresh"));
        assert!(delta.nodes.iter().any(|n| n.name == "moved"));
        assert!(delta.unmapped_hunks.iter().all(|u| {
            u.file != "package.json" && u.file != "src/ignored.ts" && u.file != "src/hidden.ts"
        }));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn batch_sync_applies_multi_file_watcher_batch_atomically() {
        let repo = init_temp_repo("batch_atomic");
        std::fs::write(repo.join("src/a.rs"), "pub fn a() {}\n").unwrap();
        std::fs::write(repo.join("src/b.rs"), "pub fn b() {}\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();
        let gen_before = cache.working_manifest(&repo).unwrap().generation;

        std::fs::write(repo.join("src/a.rs"), "pub fn a_v2() {}\n").unwrap();
        std::fs::write(repo.join("src/c.rs"), "pub fn c() {}\n").unwrap();
        std::fs::remove_file(repo.join("src/b.rs")).unwrap();

        let stats = cache
            .sync_paths(
                &repo,
                &["src/a.rs".to_string(), "src/b.rs".to_string(), "src/c.rs".to_string()],
            )
            .unwrap();
        assert_eq!(stats.parsed_files, 2);
        assert_eq!(stats.removed_files, 1);
        let manifest = cache.working_manifest(&repo).unwrap();
        assert_eq!(manifest.generation, gen_before + 1);
        assert!(manifest.entries.contains_key("src/a.rs"));
        assert!(manifest.entries.contains_key("src/c.rs"));
        assert!(!manifest.entries.contains_key("src/b.rs"));
        let index = cache.get_cached_index(&repo).unwrap();
        assert!(index.files.iter().any(|f| f.symbols.iter().any(|s| s.name == "a_v2")));
        assert!(index.files.iter().any(|f| f.symbols.iter().any(|s| s.name == "c")));
        assert!(!index.files.iter().any(|f| f.path == "src/b.rs"));

        let _ = std::fs::remove_dir_all(&repo);
    }

    fn sample_delta(base: &str, head: Option<&str>) -> SystemDelta {
        SystemDelta {
            version: "test".to_string(),
            base_ref: base.to_string(),
            head_ref: head.unwrap_or("working-tree").to_string(),
            fidelity: BTreeMap::new(),
            nodes: vec![
                NodeDelta {
                    handle: "n1".to_string(),
                    id: "sym:src/a.rs:alpha".to_string(),
                    kind: NodeKind::Function,
                    subkind: None,
                    name: "alpha".to_string(),
                    qualified_name: "alpha".to_string(),
                    visibility: topos_protocol::Visibility::Public,
                    role: NodeRole::Changed,
                    ops: vec![topos_protocol::EditOp::BodyEdited],
                    related_ids: BTreeMap::new(),
                    preservation_ratio: None,
                    fragmentation: None,
                    recommended_view: topos_protocol::RecommendedView::TextDiff,
                    before_span: None,
                    after_span: None,
                    structural_hunks: Vec::new(),
                    text_diff: None,
                },
            ],
            edges: Vec::new(),
            clusters: Vec::new(),
            unmapped_hunks: Vec::new(),
        }
    }

    #[test]
    fn delta_cache_persists_and_serves_enriched_across_restarts() {
        let repo = init_temp_repo("delta_disk");
        let db_path = repo.join(".test_delta_cache.db");
        std::fs::write(repo.join("src/a.rs"), "pub fn alpha() -> i32 { 1 }\n").unwrap();
        std::fs::write(repo.join("src/b.rs"), "pub fn beta() -> i32 { 2 }\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        // Warm the index so the disk store persists files, then store a delta.
        let sha = crate::git::resolve_sha(&repo, "HEAD").unwrap();
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            cache.get_or_refresh(&repo).unwrap();
            let delta = sample_delta("HEAD", None);
            cache.store_delta(&repo, &sha, None, "HEAD", None, &delta).unwrap();
        }

        // Reopen (fresh process): serve the persisted enriched delta directly.
        let mut cache = RepoIndexCache::open(&db_path).unwrap();
        let loaded = cache.get_cached_delta(&repo, &sha, None).unwrap().expect("delta cached");
        assert_eq!(loaded.nodes.len(), 1);
        assert_eq!(loaded.nodes[0].id, "sym:src/a.rs:alpha");

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn worktree_delta_invalidated_when_any_file_changes() {
        let repo = init_temp_repo("delta_worktree_inval");
        let db_path = repo.join(".test_delta_worktree.db");
        std::fs::write(repo.join("src/a.rs"), "pub fn alpha() -> i32 { 1 }\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let sha = crate::git::resolve_sha(&repo, "HEAD").unwrap();
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            cache.get_or_refresh(&repo).unwrap();
            cache.store_delta(&repo, &sha, None, "HEAD", None, &sample_delta("HEAD", None)).unwrap();
            assert!(cache.get_cached_delta(&repo, &sha, None).unwrap().is_some());
        }

        // Modify a working-tree file and bump mtime; the next refresh invalidates the worktree delta.
        write_and_bump_mtime(&repo.join("src/a.rs"), "pub fn alpha_v2() -> i32 { 10 }\n", 5);
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            cache.get_or_refresh(&repo).unwrap();
        }

        let mut cache = RepoIndexCache::open(&db_path).unwrap();
        assert!(cache.get_cached_delta(&repo, &sha, None).unwrap().is_none());

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn commit_range_delta_not_invalidated_by_worktree_change() {
        let repo = init_temp_repo("delta_commit_range");
        let db_path = repo.join(".test_delta_commit.db");
        std::fs::write(repo.join("src/a.rs"), "pub fn alpha() -> i32 { 1 }\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let (base_sha, head_sha) = crate::git::resolve_delta_key(&repo, "HEAD", Some("HEAD")).unwrap();
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            cache.get_or_refresh(&repo).unwrap();
            cache.store_delta(&repo, &base_sha, head_sha.as_deref(), "HEAD", Some("HEAD"), &sample_delta("HEAD", Some("HEAD"))).unwrap();
        }

        // A worktree edit invalidates *worktree* deltas only; the commit-range delta survives.
        write_and_bump_mtime(&repo.join("src/a.rs"), "pub fn alpha_v2() -> i32 { 10 }\n", 5);
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            cache.get_or_refresh(&repo).unwrap();
        }

        let mut cache = RepoIndexCache::open(&db_path).unwrap();
        assert!(cache.get_cached_delta(&repo, &base_sha, head_sha.as_deref()).unwrap().is_some());

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn sync_paths_updates_target_and_incremental_lookup_matches_full_refresh() {
        let repo = init_temp_repo("sync_lookup");
        std::fs::write(
            repo.join("src/api.rs"),
            "pub fn compute(x: i32) -> i32 { x + 1 }\n",
        )
        .unwrap();
        std::fs::write(
            repo.join("src/caller.rs"),
            "use crate::api::compute;\npub fn run() -> i32 { compute(1) }\n",
        )
        .unwrap();
        std::fs::write(repo.join("src/other.rs"), "pub fn other() {}\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();

        let changed = |path: &str, before: &str, after: &str| {
            crate::compute_delta_from_files(
                "main",
                "working-tree",
                &[crate::ChangedFile {
                    path: path.to_string(),
                    before_path: None,
                    status: crate::FileStatus::Modified,
                    before_content: Some(before.to_string()),
                    after_content: Some(after.to_string()),
                }],
            )
            .unwrap()
        };
        let api_before = "pub fn compute(x: i32) -> i32 { x + 1 }\n";
        let api_after = "pub fn compute(x: i32) -> i32 { x + 2 }\n";
        let other_before = "pub fn other() {}\n";
        let other_after = "pub fn other(x: i32) {}\n";

        // Initialize the inverted lookup against the original index.
        let mut old_compute_delta = changed("src/api.rs", api_before, api_after);
        cache
            .get_cached_index(&repo)
            .unwrap()
            .enrich_delta(&mut old_compute_delta);
        assert!(
            old_compute_delta
                .nodes
                .iter()
                .any(|n| n.role == NodeRole::Context && n.name == "run"),
            "expected initial lookup to find caller::run"
        );

        // Change caller.rs to call `other` instead of `compute`.
        std::fs::write(
            repo.join("src/caller.rs"),
            "use crate::other::other;\nuse crate::api::compute;\npub fn run() -> i32 { let _ = compute; other(); 0 }\n",
        )
        .unwrap();
        let stats = cache.sync_paths(&repo, &["src/caller.rs".to_string()]).unwrap();
        assert_eq!(
            stats,
            IndexRefreshStats {
                reused_files: 0,
                parsed_files: 1,
                removed_files: 0,
            }
        );

        // Lookup postings were updated incrementally: `compute` lost caller::run, `other` gained it.
        let mut compute_delta = changed("src/api.rs", api_before, api_after);
        cache
            .get_cached_index(&repo)
            .unwrap()
            .enrich_cached_delta(&mut compute_delta);
        assert!(
            !compute_delta
                .nodes
                .iter()
                .any(|n| n.role == NodeRole::Context && n.name == "run")
        );

        let mut other_delta = changed("src/other.rs", other_before, other_after);
        cache
            .get_cached_index(&repo)
            .unwrap()
            .enrich_cached_delta(&mut other_delta);
        assert!(
            other_delta
                .nodes
                .iter()
                .any(|n| n.role == NodeRole::Context && n.name == "run")
        );

        // Incremental result matches a fresh from-scratch index build.
        let mut fresh = RepoIndexCache::new();
        fresh.get_or_refresh(&repo).unwrap();
        let mut fresh_other = changed("src/other.rs", other_before, other_after);
        fresh
            .get_cached_index(&repo)
            .unwrap()
            .enrich_cached_delta(&mut fresh_other);
        assert_eq!(
            serde_json::to_value(&other_delta).unwrap(),
            serde_json::to_value(&fresh_other).unwrap()
        );

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn sync_paths_handles_add_delete_and_structural_refresh() {
        let repo = init_temp_repo("sync_add_delete");
        std::fs::write(repo.join("src/a.rs"), "pub fn a() {}\n").unwrap();
        std::fs::write(repo.join("src/b.rs"), "pub fn b() {}\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();

        std::fs::write(repo.join("src/new.rs"), "pub fn new_fn() {}\n").unwrap();
        let stats = cache.sync_paths(&repo, &["src/new.rs".to_string()]).unwrap();
        assert_eq!(stats.parsed_files, 1);
        assert!(cache.get_cached_index(&repo).unwrap().files.iter().any(|f| f.path == "src/new.rs"));

        std::fs::remove_file(repo.join("src/a.rs")).unwrap();
        let stats = cache.sync_paths(&repo, &["src/a.rs".to_string()]).unwrap();
        assert_eq!(stats.removed_files, 1);
        assert!(!cache.get_cached_index(&repo).unwrap().files.iter().any(|f| f.path == "src/a.rs"));

        // Editing .topoindexignore is structural and falls back to a full reconcile.
        std::fs::write(repo.join(".topoindexignore"), "src/new.rs\n").unwrap();
        let stats = cache
            .sync_paths(&repo, &[".topoindexignore".to_string()])
            .unwrap();
        assert_eq!(stats.removed_files, 1);
        assert!(!cache.get_cached_index(&repo).unwrap().files.iter().any(|f| f.path == "src/new.rs"));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn topoindexignore_and_size_guard_filter_indexed_files() {
        let repo = init_temp_repo("topoindexignore_and_size");
        std::fs::create_dir_all(repo.join("vendor/keep")).unwrap();
        std::fs::write(repo.join(".topoindexignore"), "vendor/\n!vendor/keep/\n").unwrap();
        // `.topoignore` is no longer recognized.
        std::fs::write(repo.join(".topoignore"), "src/main.rs\n").unwrap();
        std::fs::write(repo.join("src/main.rs"), "pub fn main() {}\n").unwrap();
        std::fs::write(repo.join("vendor/skip.rs"), "pub fn skipped() {}\n").unwrap();
        std::fs::write(repo.join("vendor/keep/ok.rs"), "pub fn kept() {}\n").unwrap();

        let big_body = format!("pub fn huge() {{ /* {} */ }}\n", "x".repeat(1024 * 1024 + 64));
        std::fs::write(repo.join("src/huge.rs"), big_body).unwrap();

        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["add", "-A"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["commit", "-m", "init"])
                .status()
                .unwrap()
                .success()
        );

        let mut cache = RepoIndexCache::new();
        let index = cache.get_or_refresh(&repo).unwrap();
        let paths: Vec<&str> = index.files.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.contains(&"src/main.rs"));
        assert!(paths.contains(&"vendor/keep/ok.rs"));
        assert!(!paths.contains(&"vendor/skip.rs"));
        assert!(!paths.contains(&"src/huge.rs"));

        let _ = std::fs::remove_dir_all(&repo);
    }
}
