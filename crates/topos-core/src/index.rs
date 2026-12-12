use crate::lang::{
    ExtractedCall, ExtractedImport, ExtractedSymbol, ExtractedTypeRef, LanguageId, ParseOptions,
    parse_file_with_options,
};
use crate::workspace::discover_package_roots;
use anyhow::{Context, Result};
use rayon::prelude::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;
use topos_protocol::{
    EdgeChange, EdgeDelta, EdgeKind, NodeDelta, NodeKind, NodeRole, RecommendedView, Resolution,
    SystemDelta,
};

#[derive(Debug, Clone)]
pub struct IndexedFile {
    pub path: String,
    pub lang: LanguageId,
    pub symbols: Vec<ExtractedSymbol>,
    pub imports: Vec<ExtractedImport>,
    pub calls: Vec<ExtractedCall>,
    pub type_refs: Vec<ExtractedTypeRef>,
}

/// Repo-wide index of unchanged files.
#[derive(Debug, Default)]
pub struct RepoIndex {
    pub files: Vec<IndexedFile>,
    pub package_roots: Vec<String>,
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
        let paths = list_repo_files(repo)?;
        let target_files: Vec<(String, LanguageId)> = paths
            .into_iter()
            .filter(|p| !exclude_paths.contains(p))
            .filter_map(|p| LanguageId::from_path(&p).map(|lang| (p, lang)))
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
        })
    }

    /// Enriches a `SystemDelta` with unchanged `Context` callers and `UnchangedImpacted` edges.
    pub fn enrich_delta(&self, delta: &mut SystemDelta) {
        self.enrich_delta_excluding(delta, &HashSet::new());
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

        let mut context_nodes: Vec<NodeDelta> = Vec::new();
        let mut new_edges: Vec<EdgeDelta> = Vec::new();
        let mut callers_per_changed: HashMap<String, HashSet<String>> = HashMap::new();

        for file in &self.files {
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
                    let same_file = target_file == &file.path;
                    let imported = !same_file
                        && file.lang.adapter().import_matches_file(
                            target_file,
                            &call.callee,
                            &import_strings,
                            &self.package_roots,
                        );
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
                    let same_file = target_file == &file.path;
                    let imported = !same_file
                        && file.lang.adapter().import_matches_file(
                            target_file,
                            &tref.type_name,
                            &import_strings,
                            &self.package_roots,
                        );
                    if !same_file && !imported {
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

fn parse_indexed_file_from_source(
    rel_path: &str,
    lang: LanguageId,
    source: &str,
    parse_opts: ParseOptions,
) -> Option<IndexedFile> {
    let pf = parse_file_with_options(rel_path, lang, source, parse_opts).ok()?;
    if pf.has_errors {
        return None;
    }
    Some(IndexedFile {
        path: rel_path.to_string(),
        lang,
        symbols: pf.symbols,
        imports: pf.imports,
        calls: pf.calls,
        type_refs: pf.type_refs,
    })
}

/// Summary of an incremental [`RepoIndexCache`] refresh.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IndexRefreshStats {
    pub reused_files: usize,
    pub parsed_files: usize,
    pub removed_files: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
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

#[derive(Debug, Default)]
struct CachedRepo {
    index: RepoIndex,
    stamps: HashMap<String, FileStamp>,
}

impl CachedRepo {
    fn refresh(&mut self, repo: &Path) -> Result<IndexRefreshStats> {
        let paths = list_repo_files(repo)?;
        let target_files: Vec<(String, LanguageId)> = paths
            .into_iter()
            .filter_map(|p| LanguageId::from_path(&p).map(|lang| (p, lang)))
            .collect();

        let mut present_paths: HashSet<String> = HashSet::with_capacity(target_files.len());
        let mut to_parse: Vec<(String, LanguageId, FileStamp)> = Vec::new();
        let mut reused_files = 0usize;

        for (rel_path, lang) in target_files {
            let full_path = repo.join(&rel_path);
            let Ok(meta) = std::fs::metadata(&full_path) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let stamp = FileStamp::from_metadata(&meta);
            let is_unchanged = self
                .stamps
                .get(&rel_path)
                .is_some_and(|prev| prev.matches(&stamp));
            present_paths.insert(rel_path.clone());
            if is_unchanged {
                reused_files += 1;
            } else {
                to_parse.push((rel_path, lang, stamp));
            }
        }

        let removed_files = self
            .stamps
            .keys()
            .filter(|p| !present_paths.contains(p.as_str()))
            .count();

        if to_parse.is_empty() && removed_files == 0 {
            return Ok(IndexRefreshStats {
                reused_files,
                parsed_files: 0,
                removed_files: 0,
            });
        }

        let parse_opts = ParseOptions {
            compute_diff_fingerprints: false,
        };

        let parsed_results: Vec<(String, FileStamp, Option<IndexedFile>)> = to_parse
            .par_iter()
            .filter_map(|(rel_path, lang, stamp)| {
                let full_path = repo.join(rel_path);
                let source = std::fs::read_to_string(&full_path).ok()?;
                let indexed = parse_indexed_file_from_source(rel_path, *lang, &source, parse_opts);
                Some((rel_path.clone(), *stamp, indexed))
            })
            .collect();

        let reparsed_paths: HashSet<&str> = to_parse.iter().map(|(p, _, _)| p.as_str()).collect();
        let parsed_files = parsed_results.len();

        self.index
            .files
            .retain(|f| present_paths.contains(&f.path) && !reparsed_paths.contains(f.path.as_str()));
        self.stamps
            .retain(|p, _| present_paths.contains(p.as_str()) && !reparsed_paths.contains(p.as_str()));

        for (path, stamp, indexed) in parsed_results {
            self.stamps.insert(path, stamp);
            if let Some(file) = indexed {
                self.index.files.push(file);
            }
        }

        self.index.files.sort_by(|a, b| a.path.cmp(&b.path));
        self.index.package_roots =
            discover_package_roots(repo, self.index.files.iter().map(|f| f.path.as_str()));

        Ok(IndexRefreshStats {
            reused_files,
            parsed_files,
            removed_files,
        })
    }
}

/// Persistent in-memory [`RepoIndex`] cache with incremental mtime-based refresh per repository.
#[derive(Debug, Default)]
pub struct RepoIndexCache {
    repos: HashMap<PathBuf, CachedRepo>,
}

impl RepoIndexCache {
    pub fn new() -> Self {
        Self::default()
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
        let key = cache_key(repo);
        let stats = if let Some(entry) = self.repos.get_mut(&key) {
            entry.refresh(repo)?
        } else {
            let mut entry = CachedRepo::default();
            let stats = entry.refresh(repo)?;
            self.repos.insert(key.clone(), entry);
            stats
        };
        let index = &self.repos.get(&key).expect("cached repo inserted").index;
        Ok((index, stats))
    }

    /// Drops cached index state for `repo`.
    pub fn invalidate(&mut self, repo: &Path) {
        let key = cache_key(repo);
        self.repos.remove(&key);
    }

    /// Clears all cached repositories.
    pub fn clear(&mut self) {
        self.repos.clear();
    }
}

fn cache_key(repo: &Path) -> PathBuf {
    std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
