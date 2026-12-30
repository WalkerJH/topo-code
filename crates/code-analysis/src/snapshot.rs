use crate::boundary::{
    ContentHash, FileClassifier, MAX_INDEX_FILE_BYTES, WorkingManifest, is_structural_path,
};
use crate::index::{IndexedFile, RepoIndex, indexed_file_from_outcome};
use crate::lang::{LanguageId, ParseOptions};
use crate::parsed::{ParsedOutcome, ParsedStateCache, parse_outcome_uncached};
use crate::workspace::discover_package_roots;
use anyhow::Result;
use rayon::prelude::*;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, SystemTime};

/// Incremental manifest and file-row changes to persist for one snapshot update.
pub struct ManifestPatch<'a> {
    pub complete: bool,
    pub manifest_complete: bool,
    pub generation: u64,
    pub upserts: &'a [(String, ContentHash)],
    pub deletes: &'a [String],
}

/// Persists a snapshot state update for one repository. Implemented by analysis-cache.
pub type PersistFn<'a> = dyn FnMut(
        &ManifestPatch<'_>,
        &[(String, FileStamp, ContentHash, Option<IndexedFile>)],
    ) -> Result<()>
    + 'a;

/// Summary of an incremental [`RepoIndexCache`] refresh.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IndexRefreshStats {
    pub reused_files: usize,
    pub parsed_files: usize,
    pub removed_files: usize,
}

/// Normalizes one repo-relative sync path. Returns `None` for empty paths and parent traversal.
pub fn normalize_sync_path(raw: &str) -> Option<String> {
    let norm = raw.replace('\\', "/");
    let norm = norm.trim_start_matches("./").trim_start_matches('/');
    if !norm.is_empty() && !norm.split('/').any(|c| matches!(c, "." | "..")) {
        Some(norm.to_string())
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    pub modified: Option<SystemTime>,
    pub len: u64,
}

impl FileStamp {
    pub(crate) fn from_metadata(meta: &std::fs::Metadata) -> Self {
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

/// In-memory working snapshot state for one repository: manifest, file stamps, parsed-state
/// cache, and the static repository index. Owned and orchestrated by analysis-cache.
#[derive(Debug)]
pub struct SnapshotState {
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

impl Default for SnapshotState {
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

impl SnapshotState {
    /// Hydrates snapshot state from persisted disk cache rows.
    pub fn from_loaded(
        repo: &Path,
        files: Vec<IndexedFile>,
        stamps: HashMap<String, FileStamp>,
        hashes: HashMap<String, ContentHash>,
        manifest: WorkingManifest,
        complete: bool,
    ) -> Self {
        let mut files = files;
        let package_roots = if complete {
            files.sort_by(|a, b| a.path.cmp(&b.path));
            discover_package_roots(repo, files.iter().map(|f| f.path.as_str()))
        } else {
            Vec::new()
        };
        Self {
            index: RepoIndex {
                files,
                package_roots,
                lookup: std::sync::OnceLock::new(),
            },
            stamps,
            analyzed_hashes: hashes,
            manifest,
            parsed_cache: ParsedStateCache::default(),
            last_scan_wall: None,
            complete,
            full_hash_verify: true,
            pending_to_parse: Vec::new(),
            pending_total: 0,
            pending_done: 0,
        }
    }

    pub fn index(&self) -> &RepoIndex {
        &self.index
    }

    pub fn manifest(&self) -> &WorkingManifest {
        &self.manifest
    }

    /// Content hashes for all indexed files in the current working snapshot.
    pub fn hashes(&self) -> &HashMap<String, ContentHash> {
        &self.analyzed_hashes
    }

    pub fn parsed_cache(&self) -> &ParsedStateCache {
        &self.parsed_cache
    }

    pub fn parsed_cache_mut(&mut self) -> &mut ParsedStateCache {
        &mut self.parsed_cache
    }

    /// Retains parsed-cache entries for the current snapshot plus `extra_live` for `paths`.
    pub fn prune_parsed_cache_paths(
        &mut self,
        paths: impl IntoIterator<Item = String>,
        extra_live: &HashMap<String, HashSet<ContentHash>>,
    ) {
        for path in paths {
            let mut live = HashSet::new();
            if let Some(hash) = self.analyzed_hashes.get(&path) {
                live.insert(*hash);
            }
            if let Some(hash) = self.manifest.entries.get(&path) {
                live.insert(*hash);
            }
            if let Some(extra) = extra_live.get(&path) {
                live.extend(extra.iter().copied());
            }
            self.parsed_cache.retain_path_hashes(&path, &live);
        }
    }

    /// Retains parsed-cache entries for the current snapshot plus `extra_live` across all paths.
    pub fn prune_parsed_cache_all(&mut self, extra_live: &HashMap<String, HashSet<ContentHash>>) {
        let mut live: HashMap<String, HashSet<ContentHash>> = HashMap::new();
        for (path, hash) in &self.analyzed_hashes {
            live.entry(path.clone()).or_default().insert(*hash);
        }
        for (path, hash) in &self.manifest.entries {
            live.entry(path.clone()).or_default().insert(*hash);
        }
        for (path, hashes) in extra_live {
            live.entry(path.clone())
                .or_default()
                .extend(hashes.iter().copied());
        }
        self.parsed_cache.retain_live(&live);
    }

    pub fn parsed_parse_count(&self) -> usize {
        self.parsed_cache.parse_count()
    }

    pub fn is_warm(&self) -> bool {
        self.complete && self.manifest.complete
    }

    pub fn index_complete(&self) -> bool {
        self.complete
    }

    pub fn manifest_complete(&self) -> bool {
        self.manifest.complete
    }

    pub fn require_hash_verification(&mut self) {
        self.full_hash_verify = true;
    }

    pub fn refresh(
        &mut self,
        repo: &Path,
        persist: &mut PersistFn<'_>,
    ) -> Result<IndexRefreshStats> {
        let status = self.refresh_inner(repo, None, persist)?;
        Ok(status.stats)
    }

    /// Verifies the working manifest (hashing every supported file on cold start/restart) and
    /// queues only changed/new files for parsing. Does not parse any file.
    pub fn verify_manifest(
        &mut self,
        repo: &Path,
        persist: &mut PersistFn<'_>,
    ) -> Result<IndexBatchStatus> {
        if self.pending_to_parse.is_empty() {
            let stats = self.scan_and_prepare(repo, persist)?;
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
    pub fn refresh_batch(
        &mut self,
        repo: &Path,
        batch_size: usize,
        persist: &mut PersistFn<'_>,
    ) -> Result<IndexBatchStatus> {
        self.refresh_inner(repo, Some(batch_size.max(1)), persist)
    }

    /// Scans supported files, verifies content hashes, reuses unchanged persisted extraction,
    /// and queues changed/new files for parsing.
    fn scan_and_prepare(
        &mut self,
        repo: &Path,
        persist: &mut PersistFn<'_>,
    ) -> Result<IndexRefreshStats> {
        let classifier = FileClassifier::new(repo);
        let supported = classifier.list_supported_files()?;
        let verify_all = self.full_hash_verify;
        let manifest_was_complete = self.manifest.complete;

        let mut present: HashSet<String> = HashSet::with_capacity(supported.len());
        let mut reused_files = 0usize;
        let mut to_parse: Vec<PendingFile> = Vec::new();
        let mut manifest_upserts: Vec<(String, ContentHash)> = Vec::new();

        for (rel, lang) in supported {
            let full = repo.join(&rel);
            let meta = match std::fs::metadata(&full) {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    return Err(anyhow::anyhow!("failed to stat supported file {rel}: {e}"));
                }
            };
            if !meta.is_file() || meta.len() > MAX_INDEX_FILE_BYTES {
                continue;
            }
            let stamp = FileStamp::from_metadata(&meta);
            let prev_hash = self.manifest.entries.get(&rel).copied();
            let stamp_matches = self
                .stamps
                .get(&rel)
                .is_some_and(|prev| prev.matches(&stamp));
            let analyzed_matches_prev =
                prev_hash.is_some() && self.analyzed_hashes.get(&rel).copied() == prev_hash;

            if !verify_all && stamp_matches && analyzed_matches_prev {
                present.insert(rel);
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
            if prev_hash != Some(hash) {
                manifest_upserts.push((rel.clone(), hash));
            }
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
        let manifest_removed = removed_paths
            .iter()
            .any(|path| self.manifest.entries.contains_key(path));

        if !removed_paths.is_empty() {
            self.index.lookup.take();
            self.index.files.retain(|f| present.contains(&f.path));
            for path in &removed_paths {
                self.stamps.remove(path);
                self.analyzed_hashes.remove(path);
            }
        }

        let manifest_changed =
            !manifest_upserts.is_empty() || manifest_removed || !manifest_was_complete;
        let generation = self.manifest.generation + u64::from(manifest_changed);
        for (path, hash) in &manifest_upserts {
            self.manifest.entries.insert(path.clone(), *hash);
        }
        for path in &removed_paths {
            self.manifest.entries.remove(path);
        }
        self.manifest.generation = generation;
        self.manifest.complete = true;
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

        let patch = ManifestPatch {
            complete: self.complete,
            manifest_complete: self.manifest.complete,
            generation,
            upserts: &manifest_upserts,
            deletes: &removed_paths,
        };
        persist(&patch, &[])?;

        self.last_scan_wall = Some(SystemTime::now());
        Ok(IndexRefreshStats {
            reused_files,
            parsed_files: 0,
            removed_files,
        })
    }

    /// Applies known working-tree touches without listing or stat-ing the rest of the
    /// repository. Explicit path sync always re-hashes the touched files.
    pub fn sync_paths(
        &mut self,
        repo: &Path,
        raw_paths: &[String],
        persist: &mut PersistFn<'_>,
    ) -> Result<IndexRefreshStats> {
        let mut paths: BTreeSet<String> = BTreeSet::new();
        for raw in raw_paths {
            if let Some(norm) = normalize_sync_path(raw) {
                paths.insert(norm);
            }
        }
        if paths.is_empty() {
            return Ok(IndexRefreshStats::default());
        }
        if paths.iter().any(|p| is_structural_path(p)) {
            return self.refresh(repo, persist);
        }

        let classifier = FileClassifier::new(repo);
        let parse_opts = ParseOptions {
            compute_diff_fingerprints: false,
        };
        let mut stats = IndexRefreshStats::default();
        let mut manifest_changed = false;
        let mut manifest_upserts: Vec<(String, ContentHash)> = Vec::new();
        let mut package_roots_dirty = false;
        let mut to_upsert: Vec<(String, FileStamp, ContentHash, Option<IndexedFile>)> = Vec::new();
        let mut to_delete: Vec<String> = Vec::new();

        for rel in paths {
            let full_path = repo.join(&rel);
            let supported = classifier.is_supported(&rel);
            if !supported {
                let had_manifest = self.manifest.entries.contains_key(&rel);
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
                    manifest_changed |= had_manifest;
                    to_delete.push(rel);
                }
                continue;
            }

            let lang = LanguageId::from_path(&rel).expect("supported path has language");
            let meta = match std::fs::metadata(&full_path) {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    let had_manifest = self.manifest.entries.contains_key(&rel);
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
                        manifest_changed |= had_manifest;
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
            if self.manifest.entries.get(&rel).copied() != Some(hash) {
                manifest_changed = true;
                manifest_upserts.push((rel.clone(), hash));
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

        let was_complete = self.manifest.complete;
        let generation = self.manifest.generation + u64::from(manifest_changed || !was_complete);
        if manifest_changed || !to_upsert.is_empty() || !to_delete.is_empty() || !was_complete {
            for (path, hash) in &manifest_upserts {
                self.manifest.entries.insert(path.clone(), *hash);
            }
            for path in &to_delete {
                self.manifest.entries.remove(path);
            }
            self.manifest.complete = true;
            self.manifest.generation = generation;
            if package_roots_dirty {
                self.index.files.sort_by(|a, b| a.path.cmp(&b.path));
                if self.complete {
                    self.index.package_roots = discover_package_roots(
                        repo,
                        self.index.files.iter().map(|f| f.path.as_str()),
                    );
                }
            }
            let patch = ManifestPatch {
                complete: self.complete,
                manifest_complete: self.manifest.complete,
                generation,
                upserts: &manifest_upserts,
                deletes: &to_delete,
            };
            persist(&patch, &to_upsert)?;
        }
        self.last_scan_wall = Some(SystemTime::now());
        Ok(stats)
    }

    fn refresh_inner(
        &mut self,
        repo: &Path,
        batch_limit: Option<usize>,
        persist: &mut PersistFn<'_>,
    ) -> Result<IndexBatchStatus> {
        let mut reused_files = 0usize;
        let mut removed_files = 0usize;

        if self.pending_to_parse.is_empty() {
            let scan_stats = self.scan_and_prepare(repo, persist)?;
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

        let parsed_outcomes: Vec<(String, LanguageId, FileStamp, ContentHash, ParsedOutcome)> =
            batch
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
                self.parsed_cache
                    .insert_counted(path.clone(), hash, outcome.clone());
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

        let manifest_upserts: Vec<(String, ContentHash)> = parsed_results
            .iter()
            .map(|(path, _, hash, _)| (path.clone(), *hash))
            .collect();
        let patch = ManifestPatch {
            complete: self.complete,
            manifest_complete: self.manifest.complete,
            generation: self.manifest.generation,
            upserts: &manifest_upserts,
            deletes: &[],
        };
        persist(&patch, &parsed_results)?;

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

    /// Missed-event safety net: scans supported file metadata and re-hashes changed or
    /// ambiguous (recent/same-tick) candidate paths instead of trusting mtime/length alone.
    pub fn safety_net_reconcile(
        &mut self,
        repo: &Path,
        persist: &mut PersistFn<'_>,
    ) -> Result<IndexRefreshStats> {
        let classifier = FileClassifier::new(repo);
        let supported = classifier.list_supported_files()?;
        let reference = self.last_scan_wall.unwrap_or_else(SystemTime::now);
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
            let changed = !self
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
        if !self.complete {
            return self.refresh(repo, persist);
        }
        self.sync_paths(repo, &candidates, persist)
    }
}
