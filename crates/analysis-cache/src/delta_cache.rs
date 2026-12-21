use anyhow::Result;
use change_analysis::{
    IncrementalDelta, IncrementalDeltaStats, ProjectionCache, ProjectionKeys, enrich_cached_delta,
    filter_changed_files, materialize_delta_projections_with_cache, materialize_symbol_in_place,
    read_changed_files,
};
use change_model::{SymbolDelta, SystemDelta};
use code_analysis::boundary::ContentHash;
use code_analysis::snapshot::SnapshotState;
use code_analysis::workspace::discover_package_roots;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::path::Path;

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

/// Per-repository incremental `SystemDelta` session and lazy projection cache.
///
/// Consumes [`SnapshotState`] (the shared repo index and parsed-state cache) rather than
/// owning any indexing state of its own.
#[derive(Debug, Default)]
pub(crate) struct RepoDeltaCache {
    projection_keys: ProjectionKeys,
    projection_cache: ProjectionCache,
    session: Option<DeltaSessionState>,
}

impl RepoDeltaCache {
    fn set_projection_keys(&mut self, keys: ProjectionKeys) {
        self.projection_cache.retain_live_keys(&keys);
        self.projection_keys = keys;
    }

    pub(crate) fn mark_paths(&mut self, paths: impl IntoIterator<Item = String>) {
        if let Some(state) = self.session.as_mut() {
            state.pending_paths.extend(paths);
        }
    }

    pub(crate) fn invalidate_full(&mut self) {
        if let Some(state) = self.session.as_mut() {
            state.invalidate_full = true;
        }
    }

    pub(crate) fn last_stats(&self) -> Option<IncrementalDeltaStats> {
        self.session.as_ref().map(|state| state.session.stats())
    }

    pub(crate) fn projection_cache_len(&self) -> usize {
        self.projection_cache.len()
    }

    /// Parsed-file cache entries still needed by the incremental session or lazy projections.
    pub(crate) fn live_parsed_hashes(&self) -> HashMap<String, HashSet<ContentHash>> {
        let mut live = self
            .session
            .as_ref()
            .map(|state| state.session.live_parsed_hashes())
            .unwrap_or_default();
        for (path, hashes) in self.projection_keys.live_parsed_hashes() {
            live.entry(path.clone())
                .or_default()
                .extend(hashes.iter().copied());
        }
        live
    }

    fn live_parsed_paths(&self) -> HashSet<String> {
        let mut paths: HashSet<String> = self.live_parsed_hashes().into_keys().collect();
        if let Some(state) = &self.session {
            for file in state.session.changed_files() {
                paths.insert(file.path.clone());
                if let Some(before) = &file.before_path {
                    paths.insert(before.clone());
                }
            }
        }
        paths
    }

    fn prune_parsed_paths(&self, snapshot: &mut SnapshotState, paths: &HashSet<String>) {
        let live = self.live_parsed_hashes();
        snapshot.prune_parsed_cache_paths(paths.iter().cloned(), &live);
    }

    pub(crate) fn compute_snapshot_delta(
        &mut self,
        snapshot: &mut SnapshotState,
        repo: &Path,
        base_ref: &str,
        head_ref: Option<&str>,
    ) -> Result<SystemDelta> {
        if !snapshot.is_warm() {
            anyhow::bail!(
                "working snapshot is not ready (manifest complete: {}, index complete: {})",
                snapshot.manifest_complete(),
                snapshot.index_complete()
            );
        }

        let mut affected_paths = self.live_parsed_paths();

        // Incremental sessions currently target working-tree deltas against HEAD only.
        if head_ref.is_some() || base_ref != "HEAD" {
            let delta = self.compute_legacy_snapshot_delta(snapshot, repo, base_ref, head_ref)?;
            affected_paths.extend(self.live_parsed_paths());
            self.prune_parsed_paths(snapshot, &affected_paths);
            return Ok(delta);
        }
        let identity = repo_git::read_head_identity(repo)?;
        if identity.head_oid.is_none() {
            let delta = self.compute_legacy_snapshot_delta(snapshot, repo, base_ref, head_ref)?;
            affected_paths.extend(self.live_parsed_paths());
            self.prune_parsed_paths(snapshot, &affected_paths);
            return Ok(delta);
        }

        let mut force_full = match self.session.as_ref() {
            None => true,
            Some(state) => state.invalidate_full || state.head_fingerprint != identity.fingerprint,
        };
        let pending_paths: Vec<String> = if force_full {
            Vec::new()
        } else {
            self.session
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
                let state = self.session.as_ref().expect("delta session exists");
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
                let state = self.session.as_mut().expect("delta session exists");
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
            let session = rebuild_delta_session(repo, base_ref, snapshot)?;
            self.session = Some(DeltaSessionState {
                session,
                head_fingerprint: identity.fingerprint,
                pending_paths: BTreeSet::new(),
                invalidate_full: false,
            });
        }

        let state = self.session.as_mut().expect("delta session initialized");
        let (delta, keys) = state
            .session
            .compute_delta_with_index_and_semantic(snapshot.index(), None);
        self.set_projection_keys(keys);
        affected_paths.extend(self.live_parsed_paths());
        self.prune_parsed_paths(snapshot, &affected_paths);
        Ok(delta)
    }

    pub(crate) fn materialize_delta_projections(
        &mut self,
        snapshot: &SnapshotState,
        delta: &mut SystemDelta,
    ) -> Result<()> {
        materialize_delta_projections_with_cache(
            delta,
            &self.projection_keys,
            snapshot.parsed_cache(),
            &mut self.projection_cache,
        )
    }

    pub(crate) fn materialize_symbol_projection(
        &mut self,
        snapshot: &SnapshotState,
        symbol: &mut SymbolDelta,
    ) -> Result<()> {
        materialize_symbol_in_place(
            symbol,
            &self.projection_keys,
            snapshot.parsed_cache(),
            &mut self.projection_cache,
        )
    }

    fn compute_legacy_snapshot_delta(
        &mut self,
        snapshot: &mut SnapshotState,
        repo: &Path,
        base_ref: &str,
        head_ref: Option<&str>,
    ) -> Result<SystemDelta> {
        let (mut delta, projection_keys) =
            change_analysis::compute_delta_unified_with_cache_with_keys(
                repo,
                base_ref,
                head_ref,
                snapshot.parsed_cache_mut(),
            )?;
        self.set_projection_keys(projection_keys);
        if delta
            .symbols
            .iter()
            .any(|node| node.role == change_model::SymbolRole::Changed)
        {
            enrich_cached_delta(snapshot.index(), &mut delta);
        }
        Ok(delta)
    }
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
