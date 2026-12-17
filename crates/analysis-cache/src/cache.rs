use crate::index_store::{IndexDiskStore, default_index_cache_path};
use anyhow::Result;
use change_analysis::{
    IncrementalDelta, ProjectionCache, ProjectionKeys, enrich_cached_delta,
    filter_changed_files, materialize_delta_projections_with_cache, read_changed_files,
};
use change_model::{NodeDelta, SystemDelta};
use code_analysis::boundary::{ContentHash, WorkingManifest};
use code_analysis::snapshot::{FileStamp, SnapshotState};
use code_analysis::index::IndexedFile;
use code_analysis::workspace::discover_package_roots;
use code_analysis::{IndexBatchStatus, IndexRefreshStats, RepoIndex};
use repo_git::HeadIdentity;
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};

struct DeltaSessionState {
    session: IncrementalDelta,
    head_fingerprint: String,
    pending_paths: BTreeSet<String>,
    invalidate_full: bool,
}

impl fmt::Debug for DeltaSessionState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeltaSessionState")
            .field("head_fingerprint", &self.head_fingerprint)
            .field("pending_paths", &self.pending_paths)
            .field("invalidate_full", &self.invalidate_full)
            .finish()
    }
}

#[derive(Debug, Default)]
struct CachedRepo {
    snapshot: SnapshotState,
    projection_keys: ProjectionKeys,
    projection_cache: ProjectionCache,
    delta_state: Option<DeltaSessionState>,
}

impl CachedRepo {
    fn mark_delta_paths(&mut self, paths: impl IntoIterator<Item = String>) {
        if let Some(state) = self.delta_state.as_mut() {
            state.pending_paths.extend(paths);
        }
    }

    fn invalidate_delta_full(&mut self) {
        if let Some(state) = self.delta_state.as_mut() {
            state.invalidate_full = true;
        }
    }
}

/// Result of [`RepoIndexCache::sync_stale_hit_paths`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HitSyncOutcome {
    /// The repository cache is not warm; callers should use their raw fallback.
    NotReady,
    /// The cache is warm. Any `stale_paths` were not refreshed (over the per-call cap) and
    /// should be rendered as raw/unindexed lines.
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
                        projection_keys: ProjectionKeys::default(),
                        projection_cache: ProjectionCache::new(),
                        delta_state: None,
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
            .is_some_and(|entry| entry.snapshot.context_complete());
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
    /// `max_stale` files). Stale files above the cap are returned to the caller for per-file
    /// raw fallback instead of parsing a large batch under the lock.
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
                // Not indexed (docs, config, ignored, structural, oversized): leave it to the
                // annotator, which will classify it as unindexed.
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
        if !entry.snapshot.is_warm() {
            anyhow::bail!(
                "working snapshot is not ready (manifest complete: {}, context complete: {})",
                entry.snapshot.manifest_complete(),
                entry.snapshot.context_complete()
            );
        }

        // Incremental sessions currently target working-tree deltas against HEAD only.
        if head_ref.is_some() || base_ref != "HEAD" {
            return compute_legacy_snapshot_delta(entry, repo, base_ref, head_ref);
        }
        let identity = repo_git::read_head_identity(repo)?;
        if identity.head_oid.is_none() {
            return compute_legacy_snapshot_delta(entry, repo, base_ref, head_ref);
        }

        let mut force_full = match entry.delta_state.as_ref() {
            None => true,
            Some(state) => state.invalidate_full || state.head_fingerprint != identity.fingerprint,
        };
        let pending_paths: Vec<String> = if force_full {
            Vec::new()
        } else {
            entry
                .delta_state
                .as_ref()
                .map(|state| state.pending_paths.iter().cloned().collect())
                .unwrap_or_default()
        };

        if !force_full && !pending_paths.is_empty() {
            let raw = repo_git::read_working_tree_paths(repo, base_ref, &pending_paths)?;
            let has_added = raw
                .iter()
                .any(|file| file.status == repo_git::FileStatus::Added);
            let has_deleted = raw
                .iter()
                .any(|file| file.status == repo_git::FileStatus::Deleted);
            let touches_renamed = {
                let state = entry.delta_state.as_ref().expect("delta session exists");
                pending_paths.iter().any(|path| {
                    state
                        .session
                        .changed_files()
                        .any(|file| file.path == *path && file.before_path.is_some())
                })
            };
            // Staged/per-path rename detection requires a full git rename scan; fall back
            // whenever a batch could contain a rename instead of silently splitting it.
            if touches_renamed || (has_added && has_deleted) {
                force_full = true;
            } else {
                let filtered = filter_changed_files(repo, raw);
                let by_path: HashMap<String, repo_git::ChangedFile> = filtered
                    .into_iter()
                    .map(|file| (file.path.clone(), file))
                    .collect();
                let CachedRepo {
                    snapshot,
                    delta_state,
                    ..
                } = entry;
                let state = delta_state.as_mut().expect("delta session exists");
                state.pending_paths.clear();
                let parsed_cache = snapshot.parsed_cache_mut();
                let mut clean_paths = Vec::new();
                for path in &pending_paths {
                    if let Some(changed) = by_path.get(path) {
                        state.session.upsert_file(changed.clone(), parsed_cache);
                    } else if state.session.contains_file(path) {
                        state.session.remove_file(path);
                        clean_paths.push(path.clone());
                    }
                }
                if !clean_paths.is_empty() {
                    state.session.invalidate_enrichment_paths(&clean_paths);
                }
                let roots = {
                    let paths: Vec<&str> = state
                        .session
                        .changed_files()
                        .map(|file| file.path.as_str())
                        .collect();
                    discover_package_roots(repo, paths)
                };
                state.session.set_package_roots(roots);
            }
        }

        if force_full {
            let session = rebuild_delta_session(repo, base_ref, &mut entry.snapshot)?;
            entry.delta_state = Some(DeltaSessionState {
                session,
                head_fingerprint: identity.fingerprint,
                pending_paths: BTreeSet::new(),
                invalidate_full: false,
            });
        }

        let CachedRepo {
            snapshot,
            projection_keys,
            delta_state,
            ..
        } = entry;
        let state = delta_state.as_mut().expect("delta session initialized");
        let (delta, keys) = state.session.compute_delta_with_index(snapshot.index());
        *projection_keys = keys;
        Ok(delta)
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
        let CachedRepo {
            snapshot,
            projection_keys,
            projection_cache,
            ..
        } = entry;
        materialize_delta_projections_with_cache(
            delta,
            projection_keys,
            snapshot.parsed_cache(),
            projection_cache,
        )
    }

    /// Materializes the projection for one node in place.
    pub fn materialize_node_projection(
        &mut self,
        repo: &Path,
        node: &mut NodeDelta,
    ) -> Result<()> {
        let key = cache_key(repo);
        let entry = self.repos.entry(key).or_default();
        let CachedRepo {
            snapshot,
            projection_keys,
            projection_cache,
            ..
        } = entry;
        change_analysis::materialize_node_in_place(
            node,
            projection_keys,
            snapshot.parsed_cache(),
            projection_cache,
        )
    }

    /// Incremental-update instrumentation from the last snapshot delta computation.
    pub fn last_delta_stats(&self, repo: &Path) -> Option<change_analysis::IncrementalDeltaStats> {
        let key = cache_key(repo);
        self.repos
            .get(&key)
            .and_then(|entry| entry.delta_state.as_ref())
            .map(|state| state.session.stats())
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

fn rebuild_delta_session(
    repo: &Path,
    base_ref: &str,
    snapshot: &mut SnapshotState,
) -> Result<IncrementalDelta> {
    let changed_files = read_changed_files(repo, base_ref, None)?;
    let package_roots = discover_package_roots(
        repo,
        changed_files.iter().map(|file| file.path.as_str()),
    );
    let mut session = IncrementalDelta::new(base_ref, "working-tree", package_roots);
    let parsed_cache = snapshot.parsed_cache_mut();
    for changed in changed_files {
        session.upsert_file(changed, parsed_cache);
    }
    Ok(session)
}

fn compute_legacy_snapshot_delta(
    entry: &mut CachedRepo,
    repo: &Path,
    base_ref: &str,
    head_ref: Option<&str>,
) -> Result<SystemDelta> {
    let (mut delta, projection_keys) =
        change_analysis::compute_delta_unified_with_cache_with_keys(
            repo,
            base_ref,
            head_ref,
            entry.snapshot.parsed_cache_mut(),
        )?;
    entry.projection_keys = projection_keys;
    if delta
        .nodes
        .iter()
        .any(|node| node.role == change_model::NodeRole::Changed)
    {
        enrich_cached_delta(entry.snapshot.index(), &mut delta);
    }
    Ok(delta)
}
