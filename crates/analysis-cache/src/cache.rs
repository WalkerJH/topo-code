use crate::delta_cache::RepoDeltaCache;
use crate::index_store::{IndexDiskStore, default_index_cache_path};
use anyhow::Result;
use change_model::{NodeDelta, SystemDelta};
use code_analysis::boundary::{ContentHash, WorkingManifest};
use code_analysis::index::IndexedFile;
use code_analysis::scip::{MappedScipSnapshot, ScipFileSymbols};
use code_analysis::snapshot::{FileStamp, SnapshotState};
use code_analysis::{IndexBatchStatus, IndexRefreshStats, RepoIndex};
use repo_git::HeadIdentity;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Default)]
struct CachedRepo {
    snapshot: SnapshotState,
    delta: RepoDeltaCache,
    /// Lazy cached mapped SCIP snapshot for the working index.
    /// `None` = not yet loaded, `Some(None)` = checked and absent, `Some(Some(_))` = ready.
    mapped_scip: Option<Option<Arc<MappedScipSnapshot>>>,
}

impl CachedRepo {
    fn mark_delta_paths(&mut self, paths: impl IntoIterator<Item = String>) {
        self.delta.mark_paths(paths);
        self.mapped_scip = None;
    }

    fn invalidate_delta_full(&mut self) {
        self.delta.invalidate_full();
        self.mapped_scip = None;
    }
}

/// Result of [`RepoIndexCache::sync_stale_hit_paths`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HitSyncOutcome {
    /// The repository cache is not warm; callers should use their raw fallback.
    NotReady,
    /// The cache is warm. Any `stale_paths` were not refreshed (over the per-call cap) and
    /// should be returned without symbol enrichment.
    Ready { stale_paths: Vec<String> },
}

impl HitSyncOutcome {
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }

    pub fn stale_paths(&self) -> &[String] {
        match self {
            Self::NotReady => &[],
            Self::Ready { stale_paths } => stale_paths,
        }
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
                    "topo-code: failed to open disk index cache at {}: {err:#}; falling back to in-memory cache",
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
            return entry.snapshot.is_warm();
        }
        let Some(store) = self.disk.as_mut() else {
            return false;
        };
        let key_str = key.to_string_lossy().to_string();
        match store.load_repo(&key_str) {
            Ok(Some(loaded)) => {
                let complete = loaded.complete;
                let snapshot = SnapshotState::from_loaded(
                    repo,
                    loaded.files,
                    loaded.stamps,
                    loaded.hashes,
                    loaded.manifest,
                    loaded.complete,
                );
                self.repos.insert(
                    key,
                    CachedRepo {
                        snapshot,
                        delta: RepoDeltaCache::default(),
                        mapped_scip: None,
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
            entry.snapshot.require_hash_verification();
            entry.invalidate_delta_full();
        }
    }

    /// Loads the persisted HEAD identity for `repo`, if present.
    pub fn load_head_identity(&self, repo: &Path) -> Option<HeadIdentity> {
        let store = self.disk.as_ref()?;
        let key = cache_key(repo).to_string_lossy().to_string();
        store.load_head_identity(&key).ok().flatten()
    }

    /// Persists the current HEAD identity for `repo`.
    pub fn store_head_identity(&mut self, repo: &Path, identity: &HeadIdentity) -> Result<()> {
        let Some(store) = self.disk.as_mut() else {
            return Ok(());
        };
        let key = cache_key(repo).to_string_lossy().to_string();
        store.save_head_identity(&key, identity)
    }

    /// Returns the working manifest for `repo` if its state has been loaded into memory.
    pub fn working_manifest(&self, repo: &Path) -> Option<&WorkingManifest> {
        let key = cache_key(repo);
        self.repos.get(&key).map(|entry| entry.snapshot.manifest())
    }

    /// Returns the current working-snapshot generation for `repo`.
    pub fn working_generation(&self, repo: &Path) -> Option<u64> {
        self.working_manifest(repo).map(|m| m.generation)
    }

    /// Returns content hashes for the cached working snapshot, if loaded.
    pub fn get_cached_hashes(
        &self,
        repo: &Path,
    ) -> Option<HashMap<String, ContentHash>> {
        let key = cache_key(repo);
        let entry = self.repos.get(&key)?;
        Some(entry.snapshot.hashes().clone())
    }

    /// Returns `true` if any configured SCIP snapshot exists for `repo`.
    pub fn has_semantic_snapshot(&self, repo: &Path, snapshot_key: &str) -> bool {
        self.load_scip_snapshot(repo, snapshot_key)
            .ok()
            .flatten()
            .is_some()
    }

    /// Verifies every supported working-tree file by content hash and queues only changed/new
    /// files for parsing. Does not parse files; use [`Self::refresh_batch`] afterwards.
    pub fn verify_manifest(&mut self, repo: &Path) -> Result<IndexBatchStatus> {
        self.hydrate_from_disk(repo);
        let key = cache_key(repo);
        let key_str = key.to_string_lossy().to_string();
        let disk = &mut self.disk;
        let entry = self.repos.entry(key).or_default();
        let mut persist = |manifest: &WorkingManifest,
                           upserts: &[(String, FileStamp, ContentHash, Option<IndexedFile>)],
                           deletes: &[String],
                           complete: bool| {
            match disk.as_mut() {
                Some(store) => store.apply_state(&key_str, manifest, upserts, deletes, complete),
                None => Ok(()),
            }
        };
        let result = entry.snapshot.verify_manifest(repo, &mut persist);
        if result.as_ref().is_ok_and(|status| status.stats.parsed_files > 0 || status.stats.removed_files > 0 || status.has_more) {
            entry.invalidate_delta_full();
        }
        result
    }

    /// Returns an already-loaded complete [`RepoIndex`] for `repo` without scanning disk.
    pub fn get_cached_index(&self, repo: &Path) -> Option<&RepoIndex> {
        let key = cache_key(repo);
        self.repos
            .get(&key)
            .filter(|entry| entry.snapshot.is_warm())
            .map(|entry| entry.snapshot.index())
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
        let stats = {
            let disk = &mut self.disk;
            let entry = self.repos.entry(key.clone()).or_default();
            let mut persist = |manifest: &WorkingManifest,
                               upserts: &[(String, FileStamp, ContentHash, Option<IndexedFile>)],
                               deletes: &[String],
                               complete: bool| {
                match disk.as_mut() {
                    Some(store) => store.apply_state(&key_str, manifest, upserts, deletes, complete),
                    None => Ok(()),
                }
            };
            let stats = entry.snapshot.refresh(repo, &mut persist)?;
            if stats.parsed_files > 0 || stats.removed_files > 0 {
                entry.invalidate_delta_full();
            }
            stats
        };
        let index = self
            .repos
            .get(&key)
            .expect("cached repo inserted")
            .snapshot
            .index();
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
        let is_complete = self
            .repos
            .get(&key)
            .is_some_and(|entry| entry.snapshot.index_complete());
        if !is_complete {
            let (_, stats) = self.get_or_refresh_with_stats(repo)?;
            return Ok(stats);
        }
        let key_str = key.to_string_lossy().to_string();
        let disk = &mut self.disk;
        let entry = self.repos.get_mut(&key).expect("checked warm repo exists");
        let structural = paths.iter().any(|path| code_analysis::is_structural_path(path));
        let generation_before = entry.snapshot.manifest().generation;
        let mut persist = |manifest: &WorkingManifest,
                           upserts: &[(String, FileStamp, ContentHash, Option<IndexedFile>)],
                           deletes: &[String],
                           complete: bool| {
            match disk.as_mut() {
                Some(store) => store.apply_state(&key_str, manifest, upserts, deletes, complete),
                None => Ok(()),
            }
        };
        let stats = entry.snapshot.sync_paths(repo, paths, &mut persist)?;
        let generation_changed = entry.snapshot.manifest().generation != generation_before;
        if structural {
            entry.invalidate_delta_full();
        } else if generation_changed || stats.parsed_files > 0 || stats.removed_files > 0 {
            entry.mark_delta_paths(paths.iter().cloned());
        }
        Ok(stats)
    }

    /// Synchronizes only hit files whose bytes differ from the cached manifest.
    ///
    /// Never warms a cold cache. When warm, pending agent-touched paths are reconciled first,
    /// then only indexed hit paths with mismatched content hashes are refreshed (up to
    /// `max_stale` files). Stale files above the cap are returned to the caller to be left
    /// unenriched instead of parsing a large batch under the lock.
    pub fn sync_stale_hit_paths(
        &mut self,
        repo: &Path,
        hits: &[(String, ContentHash)],
        max_stale: usize,
    ) -> Result<HitSyncOutcome> {
        if !self.is_warm(repo) {
            return Ok(HitSyncOutcome::NotReady);
        }
        self.reconcile_touched_paths(repo)?;

        let key = cache_key(repo);
        let Some(entry) = self.repos.get(&key) else {
            return Ok(HitSyncOutcome::NotReady);
        };
        if !entry.snapshot.is_warm() {
            return Ok(HitSyncOutcome::NotReady);
        }
        let manifest = entry.snapshot.manifest();
        let mut stale: BTreeSet<String> = BTreeSet::new();
        for (path, hash) in hits {
            let Some(cached) = manifest.get(path) else {
                // Not indexed (docs, config, ignored, structural, oversized): leave it
                // unenriched.
                continue;
            };
            if *cached != *hash {
                stale.insert(path.clone());
            }
        }
        if stale.is_empty() {
            return Ok(HitSyncOutcome::Ready {
                stale_paths: Vec::new(),
            });
        }
        let stale_paths: Vec<String> = stale.into_iter().collect();
        if stale_paths.len() > max_stale {
            return Ok(HitSyncOutcome::Ready { stale_paths });
        }
        self.sync_paths(repo, &stale_paths)?;
        Ok(HitSyncOutcome::Ready {
            stale_paths: Vec::new(),
        })
    }

    /// Computes the authoritative working snapshot delta using the shared parsed-state cache
    /// and enriches it with the complete after-state repo index excluding changed paths.
    /// Fails rather than returning an unenriched fallback when the snapshot is not ready.
    pub fn compute_snapshot_delta(
        &mut self,
        repo: &Path,
        base_ref: &str,
        head_ref: Option<&str>,
    ) -> Result<SystemDelta> {
        let (base_scip, head_scip) = self.load_semantic_snapshots(repo, base_ref, head_ref);
        let key = cache_key(repo);
        let entry = self.repos.entry(key).or_default();
        entry.delta.compute_snapshot_delta(
            &mut entry.snapshot,
            repo,
            base_ref,
            head_ref,
            base_scip.as_ref(),
            head_scip.as_ref(),
        )
    }

    fn load_semantic_snapshots(
        &self,
        repo: &Path,
        base_ref: &str,
        head_ref: Option<&str>,
    ) -> (
        Option<code_analysis::scip::ScipSnapshot>,
        Option<code_analysis::scip::ScipSnapshot>,
    ) {
        let load_for_ref = |reference: &str| -> Option<code_analysis::scip::ScipSnapshot> {
            if let Ok(Some(snapshot)) = self.load_scip_snapshot(repo, reference) {
                return Some(snapshot);
            }
            if let Ok(Some(snapshot)) =
                self.load_scip_snapshot(repo, &format!("ref:{reference}"))
            {
                return Some(snapshot);
            }
            if let Ok(Some(snapshot)) =
                self.load_scip_snapshot(repo, &format!("commit:{reference}"))
            {
                return Some(snapshot);
            }
            if reference == "HEAD"
                && let Ok(identity) = repo_git::read_head_identity(repo)
                && let Some(oid) = identity.head_oid
                && let Ok(Some(snapshot)) =
                    self.load_scip_snapshot(repo, &format!("commit:{oid}"))
            {
                return Some(snapshot);
            }
            None
        };
        let base = load_for_ref(base_ref);
        let head = match head_ref {
            Some(reference) => load_for_ref(reference),
            None => self
                .load_scip_snapshot(repo, "worktree")
                .ok()
                .flatten()
                .or_else(|| load_for_ref("HEAD")),
        };
        (base, head)
    }

    /// Materializes lazy structural/text diff projections for all changed nodes in `delta`,
    /// using content-hash-keyed parsed state and projection caches.
    pub fn materialize_delta_projections(
        &mut self,
        repo: &Path,
        delta: &mut SystemDelta,
    ) -> Result<()> {
        let key = cache_key(repo);
        let entry = self.repos.entry(key).or_default();
        entry
            .delta
            .materialize_delta_projections(&entry.snapshot, delta)
    }

    /// Materializes the projection for one node in place.
    pub fn materialize_node_projection(
        &mut self,
        repo: &Path,
        node: &mut NodeDelta,
    ) -> Result<()> {
        let key = cache_key(repo);
        let entry = self.repos.entry(key).or_default();
        entry
            .delta
            .materialize_node_projection(&entry.snapshot, node)
    }

    /// Incremental-update instrumentation from the last snapshot delta computation.
    pub fn last_delta_stats(&self, repo: &Path) -> Option<change_analysis::IncrementalDeltaStats> {
        let key = cache_key(repo);
        self.repos
            .get(&key)
            .and_then(|entry| entry.delta.last_stats())
    }

    /// Number of actual parses performed by the shared parsed-state cache for `repo`.
    pub fn parsed_parse_count(&self, repo: &Path) -> Option<usize> {
        let key = cache_key(repo);
        self.repos
            .get(&key)
            .map(|e| e.snapshot.parsed_parse_count())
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
        if !self.repos.contains_key(&key) {
            return Ok(IndexRefreshStats::default());
        }
        let key_str = key.to_string_lossy().to_string();
        let disk = &mut self.disk;
        let entry = self.repos.get_mut(&key).expect("checked repo exists");
        let mut persist = |manifest: &WorkingManifest,
                           upserts: &[(String, FileStamp, ContentHash, Option<IndexedFile>)],
                           deletes: &[String],
                           complete: bool| {
            match disk.as_mut() {
                Some(store) => store.apply_state(&key_str, manifest, upserts, deletes, complete),
                None => Ok(()),
            }
        };
        let stats = entry.snapshot.safety_net_reconcile(repo, &mut persist)?;
        if stats.parsed_files > 0 || stats.removed_files > 0 {
            entry.invalidate_delta_full();
        }
        Ok(stats)
    }

    /// Targeted reconcile of agent-touched paths: re-hashes and updates manifest/index/delta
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
            .is_some_and(|entry| entry.snapshot.is_warm())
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
        let disk = &mut self.disk;
        let entry = self.repos.entry(key).or_default();
        let mut persist = |manifest: &WorkingManifest,
                           upserts: &[(String, FileStamp, ContentHash, Option<IndexedFile>)],
                           deletes: &[String],
                           complete: bool| {
            match disk.as_mut() {
                Some(store) => store.apply_state(&key_str, manifest, upserts, deletes, complete),
                None => Ok(()),
            }
        };
        let status = entry.snapshot.refresh_batch(repo, batch_size, &mut persist);
        if status.as_ref().is_ok_and(|batch| batch.done_files > 0) {
            entry.invalidate_delta_full();
        }
        status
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

    /// Returns a lazily cached [`MappedScipSnapshot`] for the current working index, if a SCIP
    /// snapshot (`worktree` or `HEAD`) is stored for `repo` and the working index is warm.
    pub fn mapped_scip_snapshot(&mut self, repo: &Path) -> Option<Arc<MappedScipSnapshot>> {
        let key = cache_key(repo);
        {
            let entry = self.repos.get(&key)?;
            if !entry.snapshot.is_warm() {
                return None;
            }
            if let Some(cached) = &entry.mapped_scip {
                return cached.clone();
            }
        }

        let (_, raw_scip) = self.load_semantic_snapshots(repo, "HEAD", None);
        let mapped = raw_scip.map(|snapshot| {
            let entry = self.repos.get(&key).expect("warm repo checked above");
            let index = entry.snapshot.index();
            let hashes = entry.snapshot.hashes();
            let mut files: HashMap<String, ScipFileSymbols> =
                HashMap::with_capacity(index.files.len());
            for file in &index.files {
                files.insert(
                    file.path.clone(),
                    ScipFileSymbols {
                        symbols: file.symbols.clone(),
                        content_hash: hashes.get(&file.path).copied(),
                    },
                );
            }
            Arc::new(MappedScipSnapshot::map(&snapshot, &files))
        });

        if let Some(entry) = self.repos.get_mut(&key) {
            entry.mapped_scip = Some(mapped.clone());
        }
        mapped
    }

    /// Persists a SCIP snapshot for `repo` keyed by snapshot/commit.
    pub fn store_scip_snapshot(
        &mut self,
        repo: &Path,
        snapshot_key: &str,
        snapshot: &code_analysis::scip::ScipSnapshot,
    ) -> Result<()> {
        let key_path = cache_key(repo);
        if let Some(entry) = self.repos.get_mut(&key_path) {
            entry.mapped_scip = None;
        }
        let Some(store) = self.disk.as_mut() else {
            return Ok(());
        };
        let key = key_path.to_string_lossy().to_string();
        store.save_scip_snapshot(&key, snapshot_key, snapshot)
    }

    /// Loads a persisted SCIP snapshot for `repo`.
    pub fn load_scip_snapshot(
        &self,
        repo: &Path,
        snapshot_key: &str,
    ) -> Result<Option<code_analysis::scip::ScipSnapshot>> {
        let Some(store) = self.disk.as_ref() else {
            return Ok(None);
        };
        let key = cache_key(repo).to_string_lossy().to_string();
        store.load_scip_snapshot(&key, snapshot_key)
    }

    pub fn list_scip_snapshot_keys(&self, repo: &Path) -> Result<Vec<String>> {
        let Some(store) = self.disk.as_ref() else {
            return Ok(Vec::new());
        };
        let key = cache_key(repo).to_string_lossy().to_string();
        store.list_scip_snapshot_keys(&key)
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
